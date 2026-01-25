//! Async Runner for RW007 WiFi module
//!
//! The Runner handles all SPI communication with the RW007 module in a background task.
//! It manages:
//! - Sending ioctl commands from Control
//! - Transmitting network packets from the stack
//! - Receiving data and dispatching to appropriate handlers
//!
//! ## SPI Protocol
//!
//! RW007 uses a two-phase SPI protocol:
//! - **Stage 1 (CMD)**: 16-byte command/response exchange
//! - **Stage 2 (DATA)**: 16-byte header + variable length data
//!
//! Stage 2 requires two SPI transfers in the SAME CS cycle:
//! 1. Transfer header (16 bytes) to get s2m_len
//! 2. Transfer data (s2m_len bytes) based on the response
//!
//! This is why we use `SpiBus` + manual CS control instead of `SpiDevice`.

use embassy_futures::select::{select, Either};
use embassy_net_driver_channel as ch;
use embassy_net_driver_channel::driver::LinkState;
use embassy_time::{with_timeout, Duration, Timer};
use embedded_hal::digital::{InputPin, OutputPin};
use embedded_hal_async::spi::SpiBus;

use crate::async_ioctl::{PendingIoctl, Shared};
use crate::commands::WifiEvent;
use crate::protocol::*;

/// MTU for network packets
pub const MTU: usize = 1514;

/// Cache-line aligned buffer for DMA transfers (64-byte alignment for HPM6750)
///
/// This prevents cache invalidation from corrupting adjacent variables
/// in async futures where local variables are stored in the future's state machine.
#[repr(C, align(64))]
struct AlignedBuffer<const N: usize>([u8; N]);

impl<const N: usize> AlignedBuffer<N> {
    const fn new() -> Self {
        Self([0; N])
    }
}

impl<const N: usize> core::ops::Deref for AlignedBuffer<N> {
    type Target = [u8; N];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<const N: usize> core::ops::DerefMut for AlignedBuffer<N> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Runner for the RW007 WiFi module
///
/// This struct handles all async communication with the module.
/// It should be spawned as a separate task using `runner.run()`.
///
/// ## Type Parameters
/// - `SPI`: SPI bus (implements `SpiBus`)
/// - `CS`: Chip select pin (implements `OutputPin`)
/// - `RST`: Reset pin (implements `OutputPin`)
/// - `INT`: Interrupt/busy pin (implements `InputPin`)
pub struct Runner<'a, SPI, CS, RST, INT> {
    ch: ch::Runner<'a, MTU>,
    state_ch: ch::StateRunner<'a>,
    shared: &'a Shared,
    spi: SPI,
    cs: CS,
    rst: RST,
    int: INT,
    seq: u16,
    // DMA buffers are cache-line aligned to prevent cache invalidation
    // from corrupting adjacent variables in the async future state machine
    tx_buf: AlignedBuffer<MAX_SPI_PACKET_SIZE>,
    rx_buf: AlignedBuffer<MAX_SPI_PACKET_SIZE>,
}

impl<'a, SPI, CS, RST, INT> Runner<'a, SPI, CS, RST, INT>
where
    SPI: SpiBus,
    CS: OutputPin,
    RST: OutputPin,
    INT: InputPin,
{
    /// Create a new Runner
    pub(crate) fn new(
        ch: ch::Runner<'a, MTU>,
        state_ch: ch::StateRunner<'a>,
        shared: &'a Shared,
        spi: SPI,
        cs: CS,
        rst: RST,
        int: INT,
    ) -> Self {
        Self {
            ch,
            state_ch,
            shared,
            spi,
            cs,
            rst,
            int,
            seq: 0,
            tx_buf: AlignedBuffer::new(),
            rx_buf: AlignedBuffer::new(),
        }
    }

    /// Assert CS (pull low) with delay for RW007
    async fn cs_low(&mut self) {
        let _ = self.cs.set_low();
        // RW007 needs ~1ms delay after CS assertion
        Timer::after(Duration::from_millis(1)).await;
    }

    /// Deassert CS (pull high)
    fn cs_high(&mut self) {
        let _ = self.cs.set_high();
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
            Ok((_resp_len, _)) => {
                #[cfg(feature = "defmt")]
                defmt::info!("ioctl: cmd sent, resp_len={}", _resp_len);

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
    ///
    /// This implements the RT-Thread style two-phase protocol:
    /// - Stage 1: CMD phase (16 bytes) - separate CS cycle
    /// - Stage 2: DATA phase - header (16 bytes) + data in SAME CS cycle
    ///   - Step 1: Transfer header, get s2m_len (CS stays low)
    ///   - Step 2: Transfer data based on s2m_len (then release CS)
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

        // ========== Stage 1: Command Phase (separate CS cycle) ==========
        // NOTE: We use self.rx_buf instead of local variable to avoid DMA cache
        // invalidation corrupting nearby stack variables (like `seq`).
        let cmd = MasterRequest::new_cmd(seq, m2s_len, true);

        #[cfg(feature = "defmt")]
        defmt::trace!("transfer: stage1 start");

        // CS low -> transfer -> CS high
        self.rx_buf[..SlaveResponse::SIZE].fill(0);
        self.cs_low().await;
        let result = self
            .spi
            .transfer(&mut self.rx_buf[..SlaveResponse::SIZE], cmd.as_bytes())
            .await;
        self.cs_high();
        result.map_err(|_| SpiError::Transfer)?;

        // Parse Stage 1 response from rx_buf
        let stage1_magic1 = u32::from_le_bytes([
            self.rx_buf[8],
            self.rx_buf[9],
            self.rx_buf[10],
            self.rx_buf[11],
        ]);
        let stage1_magic2 = u32::from_le_bytes([
            self.rx_buf[12],
            self.rx_buf[13],
            self.rx_buf[14],
            self.rx_buf[15],
        ]);
        let stage1_phase = (self.rx_buf[1] >> 4) & 0x0F;

        let stage1_valid = stage1_magic1 == SLAVE_MAGIC1 && stage1_magic2 == SLAVE_MAGIC2;
        let stage1_is_cmd = stage1_phase == SLAVE_CMD_PHASE;

        #[cfg(feature = "defmt")]
        defmt::trace!("transfer: stage1 done, magic={:08x}", stage1_magic1);

        // Validate Stage 1 response
        if !stage1_valid {
            #[cfg(feature = "defmt")]
            defmt::error!("Stage 1: invalid magic");
            return Err(SpiError::InvalidMagic);
        }

        if !stage1_is_cmd {
            #[cfg(feature = "defmt")]
            defmt::error!("Stage 1: invalid phase");
            return Err(SpiError::InvalidPhase);
        }

        // Wait for INT (slave ready for Stage 2)
        // RT-Thread driver waits for RW007_SLAVE_INT event here
        if !self.wait_ready_timeout(100).await {
            #[cfg(feature = "defmt")]
            defmt::trace!("transfer: INT timeout before stage2");
        }

        // ========== Stage 2: Data Phase (header + data in SAME CS cycle) ==========
        // This is the KEY difference from our previous implementation!
        // We must:
        // 1. Transfer header (16 bytes), get s2m_len (CS stays LOW)
        // 2. Transfer data based on s2m_len (then release CS)
        //
        // NOTE: We use self.rx_buf instead of a local variable to avoid DMA cache
        // invalidation corrupting nearby stack variables (like `seq`).

        let cmd2 = MasterRequest::new_data(seq, m2s_len, true);

        // Prepare TX buffer with data payload
        self.tx_buf.fill(0);
        if let Some((data, data_type)) = tx_data {
            let header = DataPacketHeader::new(data_type, data.len());
            self.tx_buf[..DataPacketHeader::SIZE].copy_from_slice(header.as_bytes());
            self.tx_buf[DataPacketHeader::SIZE..DataPacketHeader::SIZE + data.len()]
                .copy_from_slice(data);
        }

        // Stage 2 Step 1: Transfer header into self.rx_buf (CS stays low!)
        // Using self.rx_buf[0..16] for the header response avoids stack corruption
        self.rx_buf[..SlaveResponse::SIZE].fill(0);
        self.cs_low().await;
        let result = self
            .spi
            .transfer(&mut self.rx_buf[..SlaveResponse::SIZE], cmd2.as_bytes())
            .await;
        if result.is_err() {
            self.cs_high();
            return Err(SpiError::Transfer);
        }

        // Parse response from rx_buf - extract ALL needed values before reusing rx_buf
        let resp_magic1 = u32::from_le_bytes([
            self.rx_buf[8],
            self.rx_buf[9],
            self.rx_buf[10],
            self.rx_buf[11],
        ]);
        let resp_magic2 = u32::from_le_bytes([
            self.rx_buf[12],
            self.rx_buf[13],
            self.rx_buf[14],
            self.rx_buf[15],
        ]);
        let resp_phase = (self.rx_buf[1] >> 4) & 0x0F;
        let resp_flag = self.rx_buf[1] & 0x0F;
        let resp_seq = u16::from_le_bytes([self.rx_buf[4], self.rx_buf[5]]);
        let s2m_len_raw = u16::from_le_bytes([self.rx_buf[6], self.rx_buf[7]]) as usize;
        let slave_tx_buf = self.rx_buf[2] & 0x0F;

        let is_valid = resp_magic1 == SLAVE_MAGIC1 && resp_magic2 == SLAVE_MAGIC2;
        let is_data_phase = resp_phase == SLAVE_DATA_PHASE;

        #[cfg(feature = "defmt")]
        defmt::trace!(
            "Stage 2 header: resp={:02x}",
            &self.rx_buf[..SlaveResponse::SIZE]
        );

        // Validate Stage 2 response
        if !is_valid || resp_seq != seq || !is_data_phase {
            self.cs_high();
            #[cfg(feature = "defmt")]
            defmt::error!(
                "Stage 2: invalid response: valid={} seq={}/{} data_phase={}",
                is_valid,
                resp_seq,
                seq,
                is_data_phase
            );
            return Err(SpiError::InvalidPhase);
        }

        // Calculate actual transfer length: max(m2s_len, s2m_len), aligned to 4 bytes
        let mut max_data_len = m2s_len as usize;

        // Check slave data ready flag
        if resp_flag & SLAVE_FLAG_SRDY != 0 {
            max_data_len = m2s_len as usize;
        }

        // Validate s2m_len
        let s2m_len = if s2m_len_raw > MAX_SPI_PACKET_SIZE {
            #[cfg(feature = "defmt")]
            defmt::warn!("Stage 2: s2m_len={} > MAX, dropping", s2m_len_raw);
            0
        } else {
            s2m_len_raw
        };

        // Use larger of m2s_len and s2m_len
        if s2m_len > max_data_len {
            max_data_len = s2m_len;
        }

        // Stage 2 Step 2: Transfer data (then release CS)
        // Align to 4 bytes as RT-Thread does
        let transfer_len = (max_data_len + 3) & !3;

        #[cfg(feature = "defmt")]
        defmt::trace!(
            "Stage 2 data: s2m_len={} m2s_len={} transfer_len={}",
            s2m_len,
            m2s_len,
            transfer_len
        );

        if transfer_len > 0 {
            self.rx_buf[..transfer_len].fill(0);
            let result = self
                .spi
                .transfer(
                    &mut self.rx_buf[..transfer_len],
                    &self.tx_buf[..transfer_len],
                )
                .await;
            self.cs_high();
            result.map_err(|_| SpiError::Transfer)?;
        } else {
            self.cs_high();
        }

        // Wait for RW007 to process
        Timer::after(Duration::from_micros(100)).await;

        // Determine result
        let result = if slave_tx_buf > 0 {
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
            self.rx_buf.copy_within(
                DataPacketHeader::SIZE..DataPacketHeader::SIZE + actual_len,
                0,
            );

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
