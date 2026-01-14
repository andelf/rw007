//! Async Runner for RW007 WiFi module
//!
//! The Runner handles all SPI communication with the RW007 module in a background task.
//! It manages:
//! - Sending ioctl commands from Control
//! - Transmitting network packets from the stack
//! - Receiving data and dispatching to appropriate handlers

use embassy_futures::select::{select, Either};
use embassy_net_driver_channel as ch;
use embassy_net_driver_channel::driver::LinkState;
use embassy_time::{Duration, Timer, with_timeout};
use embedded_hal::digital::{InputPin, OutputPin};
use embedded_hal::spi::Operation;
use embedded_hal_async::spi::SpiDevice;

use crate::async_ioctl::{PendingIoctl, Shared};
use crate::commands::WifiEvent;
use crate::protocol::*;

/// MTU for network packets
pub const MTU: usize = 1514;

/// Runner for the RW007 WiFi module
///
/// This struct handles all async communication with the module.
/// It should be spawned as a separate task using `runner.run()`.
pub struct Runner<'a, SPI, RST, INT> {
    ch: ch::Runner<'a, MTU>,
    state_ch: ch::StateRunner<'a>,
    shared: &'a Shared,
    spi: SPI,
    rst: RST,
    int: INT,
    seq: u16,
    tx_buf: [u8; MAX_SPI_PACKET_SIZE],
    rx_buf: [u8; MAX_SPI_PACKET_SIZE],
}

impl<'a, SPI, RST, INT> Runner<'a, SPI, RST, INT>
where
    SPI: SpiDevice,
    RST: OutputPin,
    INT: InputPin,
{
    /// Create a new Runner
    pub(crate) fn new(
        ch: ch::Runner<'a, MTU>,
        state_ch: ch::StateRunner<'a>,
        shared: &'a Shared,
        spi: SPI,
        rst: RST,
        int: INT,
    ) -> Self {
        Self {
            ch,
            state_ch,
            shared,
            spi,
            rst,
            int,
            seq: 0,
            tx_buf: [0u8; MAX_SPI_PACKET_SIZE],
            rx_buf: [0u8; MAX_SPI_PACKET_SIZE],
        }
    }

    /// Check if RW007 is ready (INT pin high = ready, low = busy)
    fn is_ready(&mut self) -> bool {
        self.int.is_high().unwrap_or(false)
    }

    /// Wait for RW007 to be ready (INT pin goes high)
    async fn wait_ready(&mut self) {
        // Poll INT pin until it goes high, with small delays
        while !self.is_ready() {
            Timer::after(Duration::from_micros(100)).await;
        }
    }

    /// Wait for RW007 to be ready with timeout
    async fn wait_ready_timeout(&mut self, timeout_ms: u64) -> bool {
        match with_timeout(Duration::from_millis(timeout_ms), self.wait_ready()).await {
            Ok(()) => true,
            Err(_) => false,
        }
    }

    /// Run the packet processing loop
    ///
    /// This method never returns and should be spawned as a task.
    pub async fn run(mut self) -> ! {
        #[cfg(feature = "defmt")]
        defmt::debug!("RW007 Runner: starting...");

        // Perform hardware reset
        self.reset().await;

        // Wait a bit for module to be ready
        Timer::after(Duration::from_millis(500)).await;

        // Signal init done
        self.shared.init_done();

        #[cfg(feature = "defmt")]
        defmt::info!("RW007 Runner: initialized");

        // Main event loop using select for responsive ioctl handling
        loop {
            // Use select to wait for either ioctl request or poll timer
            // This ensures ioctl requests are handled promptly
            let ioctl_fut = self.shared.ioctl_wait_pending();
            let timer_fut = Timer::after(Duration::from_millis(10));

            match select(ioctl_fut, timer_fut).await {
                Either::First(pending) => {
                    // Handle ioctl request immediately
                    #[cfg(feature = "defmt")]
                    defmt::trace!("runner: handling ioctl");
                    self.handle_ioctl(pending).await;
                }
                Either::Second(()) => {
                    // Timer fired - check for TX packets and poll for incoming data

                    // Check for TX packet
                    if let Some(buf) = self.ch.try_tx_buf() {
                        // Copy packet to local buffer before sending
                        let len = buf.len();
                        #[cfg(feature = "defmt")]
                        defmt::info!("eth tx: {} bytes", len);
                        let mut packet = [0u8; MTU];
                        packet[..len].copy_from_slice(buf);
                        self.ch.tx_done();
                        self.send_eth_data(&packet[..len]).await;
                        continue;
                    }

                    // Poll for incoming data
                    self.poll_receive().await;
                }
            }
        }
    }

    /// Perform hardware reset
    async fn reset(&mut self) {
        #[cfg(feature = "defmt")]
        defmt::debug!("RW007: resetting...");

        // Assert reset (low)
        let _ = self.rst.set_low();
        Timer::after(Duration::from_millis(100)).await;

        // Release reset (high)
        let _ = self.rst.set_high();

        // Wait for RW007 to be ready (INT goes high)
        // This is critical - RT-Thread driver does the same
        #[cfg(feature = "defmt")]
        defmt::debug!("RW007: waiting for INT ready...");
        
        if !self.wait_ready_timeout(2000).await {
            #[cfg(feature = "defmt")]
            defmt::warn!("RW007: INT ready timeout, continuing anyway");
        }

        // Additional delay after INT ready
        Timer::after(Duration::from_millis(100)).await;

        #[cfg(feature = "defmt")]
        defmt::debug!("RW007: reset complete");
    }

    /// Get the next sequence number
    fn next_seq(&mut self) -> u16 {
        self.seq = self.seq.wrapping_add(1);
        if self.seq == 0 || self.seq >= 65534 {
            self.seq = 1;
        }
        self.seq
    }

    /// Handle an ioctl request from Control
    async fn handle_ioctl(&mut self, pending: PendingIoctl) {
        // Get request data
        let req_data = unsafe { &*pending.buf };
        let req_len = pending.req_len;

        #[cfg(feature = "defmt")]
        defmt::info!("ioctl: sending {} bytes", req_len);

        // Send command
        let result = self
            .transfer(Some((&req_data[..req_len], DataType::Cmd)))
            .await;

        #[cfg(feature = "defmt")]
        defmt::info!("ioctl: transfer result={:?}", result.is_ok());

        match result {
            Ok((resp_len, _)) => {
                #[cfg(feature = "defmt")]
                defmt::info!("ioctl: cmd sent, resp_len={}", resp_len);

                // Wait for response with timeout
                let mut attempts = 0;
                while attempts < 50 {
                    // 500ms timeout
                    Timer::after(Duration::from_millis(10)).await;

                    if let Ok((len, data_type, _)) = self.receive().await {
                        #[cfg(feature = "defmt")]
                        if len > 0 {
                            defmt::info!("ioctl: rx len={} type={:?}", len, data_type);
                        }

                        if len > 0 && data_type == DataType::Resp {
                            // Got response, copy to buffer and signal completion
                            #[cfg(feature = "defmt")]
                            defmt::info!("ioctl: got Resp, done");
                            self.shared.ioctl_done(&self.rx_buf[..len]);
                            return;
                        } else if len > 0 {
                            // Got other data, handle it
                            self.handle_rx_data(len, data_type);
                        }
                    }
                    attempts += 1;
                }

                // Timeout - signal with empty response
                #[cfg(feature = "defmt")]
                defmt::warn!("ioctl: timeout waiting for response");
                self.shared.ioctl_done(&[]);
            }
            Err(_e) => {
                #[cfg(feature = "defmt")]
                defmt::error!("ioctl: transfer failed");
                self.shared.ioctl_done(&[]);
            }
        }
    }

    /// Send Ethernet data packet
    async fn send_eth_data(&mut self, packet: &[u8]) {
        #[cfg(feature = "defmt")]
        defmt::trace!("tx: {} bytes", packet.len());

        let _ = self.transfer(Some((packet, DataType::StaEthData))).await;
    }

    /// Poll for incoming data
    async fn poll_receive(&mut self) {
        // Try multiple receives to drain any pending data
        for _ in 0..3 {
            match self.receive().await {
                Ok((len, data_type, _)) if len > 0 => {
                    self.handle_rx_data(len, data_type);
                }
                _ => break,
            }
        }
    }

    /// Handle received data based on type
    fn handle_rx_data(&mut self, len: usize, data_type: DataType) {
        match data_type {
            DataType::StaEthData | DataType::ApEthData => {
                // Network packet - push to channel
                if let Some(buf) = self.ch.try_rx_buf() {
                    let copy_len = len.min(buf.len());
                    buf[..copy_len].copy_from_slice(&self.rx_buf[..copy_len]);
                    self.ch.rx_done(copy_len);
                    #[cfg(feature = "defmt")]
                    defmt::trace!("rx: {} bytes to stack", copy_len);
                } else {
                    #[cfg(feature = "defmt")]
                    defmt::warn!("rx: channel full, dropping {} bytes", len);
                }
            }
            DataType::Callback => {
                // Event callback - copy to temp buffer to avoid borrow issue
                let mut callback_data = [0u8; 64];
                let copy_len = len.min(callback_data.len());
                callback_data[..copy_len].copy_from_slice(&self.rx_buf[..copy_len]);
                self.handle_callback(&callback_data[..copy_len]);
            }
            DataType::Resp => {
                // Response - should be handled by ioctl, but check anyway
                #[cfg(feature = "defmt")]
                defmt::trace!("rx: unexpected response {} bytes", len);
            }
            _ => {
                #[cfg(feature = "defmt")]
                defmt::trace!("rx: unknown type {:?}, {} bytes", data_type, len);
            }
        }
    }

    /// Handle callback event from module
    fn handle_callback(&mut self, data: &[u8]) {
        if data.len() < 4 {
            return;
        }

        let event_cmd = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);

        #[cfg(feature = "defmt")]
        defmt::debug!("callback: event={}", event_cmd);

        if let Ok(event) = WifiEvent::try_from(event_cmd) {
            match event {
                WifiEvent::StaConnected => {
                    #[cfg(feature = "defmt")]
                    defmt::info!("WiFi: connected");
                    self.state_ch.set_link_state(LinkState::Up);
                }
                WifiEvent::StaDisconnected => {
                    #[cfg(feature = "defmt")]
                    defmt::info!("WiFi: disconnected");
                    self.state_ch.set_link_state(LinkState::Down);
                }
                WifiEvent::StaConnectFail => {
                    #[cfg(feature = "defmt")]
                    defmt::warn!("WiFi: connection failed");
                    self.state_ch.set_link_state(LinkState::Down);
                }
                WifiEvent::InitDone => {
                    #[cfg(feature = "defmt")]
                    defmt::debug!("WiFi: init done event");
                }
                _ => {
                    #[cfg(feature = "defmt")]
                    defmt::trace!("callback: unhandled event {:?}", event);
                }
            }
        }
    }

    /// Perform a two-phase SPI transfer (async version)
    async fn transfer(
        &mut self,
        tx_data: Option<(&[u8], DataType)>,
    ) -> Result<(usize, TransferResult), SpiError> {
        let seq = self.next_seq();

        // Calculate M2S length
        let m2s_len = if let Some((data, _)) = tx_data {
            if data.len() > SPI_MAX_DATA_LEN {
                return Err(SpiError::DataTooLarge);
            }
            (DataPacketHeader::SIZE + data.len()) as u16
        } else {
            0
        };

        #[cfg(feature = "defmt")]
        defmt::trace!("transfer: seq={} m2s_len={}", seq, m2s_len);

        // Wait for RW007 to be ready before starting transfer
        // INT high = ready, INT low = busy
        if !self.wait_ready_timeout(50).await {
            #[cfg(feature = "defmt")]
            defmt::trace!("transfer: INT not ready, continuing");
        }

        // ========== Stage 1: Command Phase ==========
        let cmd = MasterRequest::new_cmd(seq, m2s_len, true);
        let mut resp = SlaveResponse::default();

        #[cfg(feature = "defmt")]
        {
            defmt::trace!("transfer: stage1 start");
            defmt::debug!("TX cmd: {:02x}", cmd.as_bytes());
        }

        self.spi
            .transfer(resp.as_bytes_mut(), cmd.as_bytes())
            .await
            .map_err(|_| SpiError::Transfer)?;

        #[cfg(feature = "defmt")]
        {
            defmt::debug!("RX resp: {:02x}", resp.as_bytes_mut());
            defmt::trace!("transfer: stage1 done, magic={:08x}", resp.get_magic1());
        }

        // Validate Stage 1 response
        if !resp.is_valid() {
            #[cfg(feature = "defmt")]
            defmt::error!("Stage 1: invalid magic");
            return Err(SpiError::InvalidMagic);
        }

        if !resp.is_cmd_phase() {
            #[cfg(feature = "defmt")]
            defmt::error!("Stage 1: invalid phase");
            return Err(SpiError::InvalidPhase);
        }

        // Short delay for slave to prepare
        Timer::after(Duration::from_micros(100)).await;

        // ========== Stage 2: Data Phase ==========
        // CRITICAL: Stage 2 header + data MUST be in the SAME CS cycle!
        // Use SpiDevice::transaction with multiple Operations.

        let cmd = MasterRequest::new_data(seq, m2s_len, true);
        let mut resp2 = SlaveResponse::default();

        // Prepare TX buffer with data payload
        self.tx_buf.fill(0);
        if let Some((data, data_type)) = tx_data {
            let header = DataPacketHeader::new(data_type, data.len());
            self.tx_buf[..DataPacketHeader::SIZE].copy_from_slice(header.as_bytes());
            self.tx_buf[DataPacketHeader::SIZE..DataPacketHeader::SIZE + data.len()]
                .copy_from_slice(data);
        }

        // Perform Stage 2 header + data in a SINGLE transaction (same CS cycle)
        // This is critical for RW007 protocol!
        let mut cmd_bytes = [0u8; MasterRequest::SIZE];
        cmd_bytes.copy_from_slice(cmd.as_bytes());

        // Calculate initial transfer length based on m2s_len
        // Note: Using large minimum causes timing issues - RW007 needs time to process
        // Use actual m2s_len aligned to 4 bytes, minimum 64 for small responses
        let initial_transfer_len = core::cmp::max((m2s_len as usize + 3) & !3, 64);

        // Perform header + data in a single transaction
        let mut ops: [Operation<'_, u8>; 2] = [
            Operation::Transfer(resp2.as_bytes_mut(), &cmd_bytes),
            Operation::Transfer(
                &mut self.rx_buf[..initial_transfer_len],
                &self.tx_buf[..initial_transfer_len],
            ),
        ];
        self.spi
            .transaction(&mut ops)
            .await
            .map_err(|_| SpiError::Transfer)?;

        #[cfg(feature = "defmt")]
        defmt::trace!("Stage 2: resp={:02x}", resp2.as_bytes());

        // Validate Stage 2 response
        if !resp2.is_valid() || resp2.get_seq() != seq || !resp2.is_data_phase() {
            #[cfg(feature = "defmt")]
            defmt::error!("Stage 2: invalid response seq={} expect={}", resp2.get_seq(), seq);
            return Err(SpiError::InvalidPhase);
        }

        // Get actual s2m_len for return value
        let s2m_len = resp2.get_s2m_len() as usize;

        // If slave has more data than initial_transfer_len, we truncated
        #[cfg(feature = "defmt")]
        if s2m_len > initial_transfer_len {
            defmt::warn!(
                "Stage 2: s2m_len={} > transfer_len={}, data truncated",
                s2m_len,
                initial_transfer_len
            );
        }

        // Wait for RW007 to process the transfer
        // Longer wait for larger transfers to avoid timing issues
        let wait_us = 100 + (initial_transfer_len / 10) as u64;
        Timer::after(Duration::from_micros(wait_us)).await;

        // Determine result
        let result = if resp2.slave_tx_buf() > 0 {
            TransferResult::Continue
        } else {
            TransferResult::Success
        };

        Ok((s2m_len, result))
    }

    /// Receive data from module (async version)
    async fn receive(&mut self) -> Result<(usize, DataType, TransferResult), SpiError> {
        let (len, result) = self.transfer(None).await?;

        if len >= DataPacketHeader::SIZE {
            // Parse header
            let data_len = u32::from_le_bytes([
                self.rx_buf[0],
                self.rx_buf[1],
                self.rx_buf[2],
                self.rx_buf[3],
            ]) as usize;
            let data_type_raw = u32::from_le_bytes([
                self.rx_buf[4],
                self.rx_buf[5],
                self.rx_buf[6],
                self.rx_buf[7],
            ]);
            let data_type = DataType::try_from(data_type_raw).unwrap_or(DataType::StaEthData);

            // Shift data to beginning of buffer (remove header)
            let actual_len = data_len.min(len - DataPacketHeader::SIZE);
            self.rx_buf
                .copy_within(DataPacketHeader::SIZE..DataPacketHeader::SIZE + actual_len, 0);

            Ok((actual_len, data_type, result))
        } else {
            Ok((0, DataType::StaEthData, result))
        }
    }
}

/// Transfer result
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferResult {
    /// Transfer completed successfully
    Success,
    /// Transfer completed, slave has more data
    Continue,
}

/// SPI error types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpiError {
    /// SPI transfer error
    Transfer,
    /// Invalid magic number
    InvalidMagic,
    /// Invalid phase
    InvalidPhase,
    /// Data too large
    DataTooLarge,
}
