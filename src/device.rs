//! RW007 device driver implementation

use embedded_hal::digital::{InputPin, OutputPin};
use embedded_hal::spi::SpiBus;

use crate::commands::{
    parse_ap_info, parse_mac_response, parse_rssi_response, Command, CommandHeader, JoinParams,
    ResponseHeader, WifiEvent,
};
use crate::error::Error;
use crate::protocol::*;
use crate::types::{ScanResults, Security};

/// Transfer result
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum TransferResult {
    /// Transfer completed successfully
    Success,
    /// Transfer completed, slave has more data
    Continue,
    /// Transfer failed
    Error,
}

/// RW007 device driver
pub struct Rw007<SPI, CS, RST, INT> {
    spi: SPI,
    cs: CS,
    rst: RST,
    int: INT,
    seq: u16,
}

impl<SPI, CS, RST, INT, SpiError, PinError> Rw007<SPI, CS, RST, INT>
where
    SPI: SpiBus<u8, Error = SpiError>,
    CS: OutputPin<Error = PinError>,
    RST: OutputPin<Error = PinError>,
    INT: InputPin<Error = PinError>,
{
    /// Create a new RW007 driver instance
    pub fn new(spi: SPI, cs: CS, rst: RST, int: INT) -> Self {
        Self {
            spi,
            cs,
            rst,
            int,
            seq: 0,
        }
    }

    /// Release the driver and return the peripherals
    pub fn release(self) -> (SPI, CS, RST, INT) {
        (self.spi, self.cs, self.rst, self.int)
    }

    /// Reset the RW007 module
    ///
    /// This performs a hardware reset by toggling the RST pin.
    /// After reset, waits for INT to go high indicating module is ready.
    pub fn reset<D: embedded_hal::delay::DelayNs>(
        &mut self,
        delay: &mut D,
    ) -> Result<(), Error<SpiError>> {
        // Assert reset (low)
        self.rst.set_low().ok();
        delay.delay_ms(100);

        // Release reset (high)
        self.rst.set_high().ok();
        delay.delay_ms(100);

        // Wait for module to be ready (INT goes high)
        // Timeout after ~1 second
        for _ in 0..100 {
            if self.int.is_high().unwrap_or(false) {
                delay.delay_ms(100);
                return Ok(());
            }
            delay.delay_ms(10);
        }

        Err(Error::Timeout)
    }

    /// Check if the module is busy (INT low)
    pub fn is_busy(&mut self) -> bool {
        self.int.is_low().unwrap_or(true)
    }

    /// Check if the module has data ready (INT low after idle)
    pub fn has_data(&mut self) -> bool {
        self.int.is_low().unwrap_or(false)
    }

    /// Get the next sequence number
    fn next_seq(&mut self) -> u16 {
        self.seq = self.seq.wrapping_add(1);
        // Avoid seq=0 and wrap before overflow
        if self.seq == 0 || self.seq >= 65534 {
            self.seq = 1;
        }
        self.seq
    }

    /// Wait for INT to go low (with timeout)
    fn wait_for_int<D: embedded_hal::delay::DelayNs>(
        &mut self,
        delay: &mut D,
        timeout_ms: u32,
    ) -> Result<(), Error<SpiError>> {
        for _ in 0..timeout_ms {
            if self.int.is_low().unwrap_or(false) {
                return Ok(());
            }
            delay.delay_ms(1);
        }
        Err(Error::Timeout)
    }

    /// Perform a two-phase SPI transfer
    ///
    /// This implements the RW007 SPI protocol:
    /// 1. Stage 1: Send master command, receive slave response
    /// 2. Wait for slave INT
    /// 3. Stage 2: Exchange data packets
    ///
    /// # Arguments
    /// * `tx_data` - Optional data to send (max SPI_MAX_DATA_LEN bytes)
    /// * `tx_type` - Data type for TX packet
    /// * `rx_buf` - Buffer for received data (must be at least MAX_SPI_PACKET_SIZE)
    /// * `delay` - Delay provider
    ///
    /// # Returns
    /// * `Ok((rx_len, TransferResult))` - Received data length and result
    /// * `Err(Error)` - On failure
    pub fn transfer<D: embedded_hal::delay::DelayNs>(
        &mut self,
        tx_data: Option<(&[u8], DataType)>,
        rx_buf: &mut [u8],
        delay: &mut D,
    ) -> Result<(usize, TransferResult), Error<SpiError>> {
        if rx_buf.len() < MAX_SPI_PACKET_SIZE {
            return Err(Error::BufferTooSmall);
        }

        let seq = self.next_seq();

        // Calculate M2S length
        let m2s_len = if let Some((data, _)) = tx_data {
            if data.len() > SPI_MAX_DATA_LEN {
                return Err(Error::DataTooLarge);
            }
            (DataPacketHeader::SIZE + data.len()) as u16
        } else {
            0
        };

        // Master is ready to receive if rx_buf is provided
        let master_ready = true;

        // ========== Stage 1: Command Phase ==========
        let cmd = MasterRequest::new_cmd(seq, m2s_len, master_ready);
        let mut resp = SlaveResponse::default();

        // CS low
        self.cs.set_low().ok();
        delay.delay_ms(1); // Delay after CS assertion for slave ready

        // Transfer command/response
        self.spi.transfer(resp.as_bytes_mut(), cmd.as_bytes())?;

        // CS high
        self.cs.set_high().ok();

        // Validate Stage 1 response
        if !resp.is_valid() {
            #[cfg(feature = "defmt")]
            {
                let magic1 = resp.get_magic1();
                let magic2 = resp.get_magic2();
                defmt::error!("Stage 1: Invalid magic: {:08x} {:08x}", magic1, magic2);
            }
            return Err(Error::InvalidMagic);
        }

        if !resp.is_cmd_phase() {
            #[cfg(feature = "defmt")]
            defmt::error!("Stage 1: Invalid phase type: {}", resp.phase_type());
            return Err(Error::InvalidPhase);
        }

        // Wait for slave interrupt
        let _ = self.wait_for_int(delay, SLAVE_INT_TIMEOUT_MS);

        // ========== Stage 2: Data Phase ==========
        let cmd = MasterRequest::new_data(seq, m2s_len, master_ready);
        let mut resp2 = SlaveResponse::default();

        // CS low
        self.cs.set_low().ok();
        delay.delay_ms(1); // Delay after CS assertion for slave ready

        // Transfer command/response for data phase
        self.spi.transfer(resp2.as_bytes_mut(), cmd.as_bytes())?;

        // Validate Stage 2 response
        let resp2_seq = resp2.get_seq();
        if !resp2.is_valid() || resp2_seq != seq || !resp2.is_data_phase() {
            // Release CS
            self.cs.set_high().ok();
            #[cfg(feature = "defmt")]
            {
                let magic1 = resp2.get_magic1();
                let magic2 = resp2.get_magic2();
                let phase = resp2.phase_type();
                defmt::error!(
                    "Stage 2: Invalid response: magic={:08x}/{:08x} seq={}/{} phase={}",
                    magic1,
                    magic2,
                    resp2_seq,
                    seq,
                    phase
                );
            }
            return Err(Error::InvalidPhase);
        }

        // Determine transfer length
        let s2m_len = resp2.get_s2m_len() as usize;
        let max_len = core::cmp::max(m2s_len as usize, s2m_len);

        // Prepare TX buffer
        let mut tx_buf = [0u8; MAX_SPI_PACKET_SIZE];
        if let Some((data, data_type)) = tx_data {
            let header = DataPacketHeader::new(data_type, data.len());
            tx_buf[..DataPacketHeader::SIZE].copy_from_slice(header.as_bytes());
            tx_buf[DataPacketHeader::SIZE..DataPacketHeader::SIZE + data.len()]
                .copy_from_slice(data);
        }

        // Transfer data (aligned to 4 bytes)
        let transfer_len = (max_len + 3) & !3;
        if transfer_len > 0 {
            self.spi
                .transfer(&mut rx_buf[..transfer_len], &tx_buf[..transfer_len])?;
        }

        // CS high
        self.cs.set_high().ok();

        // Wait for transfer complete
        let _ = self.wait_for_int(delay, SLAVE_INT_TIMEOUT_MS);

        // Determine result
        let result = if resp2.slave_tx_buf() > 0 {
            TransferResult::Continue
        } else {
            TransferResult::Success
        };

        Ok((s2m_len, result))
    }

    /// Send data to RW007 (convenience method)
    pub fn send<D: embedded_hal::delay::DelayNs>(
        &mut self,
        data: &[u8],
        data_type: DataType,
        delay: &mut D,
    ) -> Result<TransferResult, Error<SpiError>> {
        let mut rx_buf = [0u8; MAX_SPI_PACKET_SIZE];
        let (_, result) = self.transfer(Some((data, data_type)), &mut rx_buf, delay)?;
        Ok(result)
    }

    /// Receive data from RW007 (convenience method)
    pub fn receive<D: embedded_hal::delay::DelayNs>(
        &mut self,
        rx_buf: &mut [u8],
        delay: &mut D,
    ) -> Result<(usize, DataType, TransferResult), Error<SpiError>> {
        let mut buf = [0u8; MAX_SPI_PACKET_SIZE];
        let (len, result) = self.transfer(None, &mut buf, delay)?;

        if len >= DataPacketHeader::SIZE {
            // Parse header
            let data_len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            let data_type_raw = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
            let data_type = DataType::try_from(data_type_raw).unwrap_or(DataType::StaEthData);

            let copy_len = core::cmp::min(data_len, rx_buf.len());
            let copy_len = core::cmp::min(copy_len, len - DataPacketHeader::SIZE);
            rx_buf[..copy_len]
                .copy_from_slice(&buf[DataPacketHeader::SIZE..DataPacketHeader::SIZE + copy_len]);

            Ok((copy_len, data_type, result))
        } else {
            Ok((0, DataType::StaEthData, result))
        }
    }

    /// Poll for incoming data
    ///
    /// If INT is low, performs a receive operation.
    /// Otherwise returns immediately with None.
    pub fn poll<D: embedded_hal::delay::DelayNs>(
        &mut self,
        rx_buf: &mut [u8],
        delay: &mut D,
    ) -> Result<Option<(usize, DataType)>, Error<SpiError>> {
        if self.has_data() {
            let (len, data_type, _) = self.receive(rx_buf, delay)?;
            if len > 0 {
                return Ok(Some((len, data_type)));
            }
        }
        Ok(None)
    }

    /// Get firmware version from RW007
    pub fn get_version<D: embedded_hal::delay::DelayNs>(
        &mut self,
        version_buf: &mut [u8],
        delay: &mut D,
    ) -> Result<usize, Error<SpiError>> {
        // Send GET_VSR command
        let cmd = [
            0x05, 0x00, 0x00, 0x00, // cmd = RW00x_CMD_GET_VSR (5)
            0x00, 0x00, 0x00, 0x00, // len = 0
        ];
        self.send(&cmd, DataType::Cmd, delay)?;

        // Wait for response
        delay.delay_ms(100);

        // Receive response
        let mut rx_buf = [0u8; 64];
        let (len, data_type, _) = self.receive(&mut rx_buf, delay)?;

        if data_type == DataType::Resp && len > 12 {
            // Response format: cmd(4) + len(4) + result(4) + string
            let str_len = core::cmp::min(len - 12, version_buf.len());
            version_buf[..str_len].copy_from_slice(&rx_buf[12..12 + str_len]);
            Ok(str_len)
        } else {
            Ok(0)
        }
    }

    // ==================== WiFi Operations ====================

    /// Send a command to RW007 and wait for response
    fn send_command<D: embedded_hal::delay::DelayNs>(
        &mut self,
        cmd: Command,
        params: &[u8],
        delay: &mut D,
    ) -> Result<(), Error<SpiError>> {
        // Build command packet: header + params
        let header = CommandHeader::new(cmd, params.len() as u32);
        let header_bytes = header.to_bytes();

        let mut cmd_buf = [0u8; 256];
        let max_params_len = cmd_buf.len() - CommandHeader::SIZE;

        // Check parameter size
        if params.len() > max_params_len {
            return Err(Error::DataTooLarge);
        }

        cmd_buf[..CommandHeader::SIZE].copy_from_slice(&header_bytes);
        if !params.is_empty() {
            cmd_buf[CommandHeader::SIZE..CommandHeader::SIZE + params.len()]
                .copy_from_slice(params);
        }

        let total_len = CommandHeader::SIZE + params.len();
        self.send(&cmd_buf[..total_len], DataType::Cmd, delay)?;

        Ok(())
    }

    /// Wait for a specific response type with timeout
    #[allow(dead_code)]
    fn wait_response<D: embedded_hal::delay::DelayNs>(
        &mut self,
        expected_cmd: Command,
        rx_buf: &mut [u8],
        delay: &mut D,
        timeout_ms: u32,
    ) -> Result<usize, Error<SpiError>> {
        let iterations = timeout_ms / 10;
        #[cfg(feature = "defmt")]
        let mut has_data_hits = 0u32;
        for _ in 0..iterations {
            if self.has_data() {
                #[cfg(feature = "defmt")]
                {
                    has_data_hits += 1;
                }
                let (len, data_type, _) = self.receive(rx_buf, delay)?;
                if data_type == DataType::Resp && len >= ResponseHeader::SIZE {
                    if let Some(header) = ResponseHeader::from_bytes(rx_buf) {
                        if header.cmd == expected_cmd as u32 {
                            if header.is_success() {
                                return Ok(len);
                            } else {
                                return Err(Error::CommandFailed);
                            }
                        }
                    }
                }
            }
            delay.delay_ms(10);
        }
        #[cfg(feature = "defmt")]
        defmt::warn!(
            "wait_response timeout, INT triggered {} times",
            has_data_hits
        );
        Err(Error::Timeout)
    }

    /// Scan for WiFi networks
    ///
    /// Returns a list of discovered access points.
    /// The scan takes several seconds to complete.
    pub fn scan<D: embedded_hal::delay::DelayNs>(
        &mut self,
        delay: &mut D,
    ) -> Result<ScanResults, Error<SpiError>> {
        #[cfg(feature = "defmt")]
        defmt::info!("Starting WiFi scan...");

        // Send scan command
        self.send_command(Command::Scan, &[], delay)?;

        // Collect scan results (callbacks come as DATA_TYPE_CB)
        let mut results = ScanResults::new();
        let mut rx_buf = [0u8; MAX_SPI_PACKET_SIZE];

        // Poll for scan results with timeout (10 seconds)
        // Use polling receive instead of INT detection
        let scan_timeout_ms = 10000;
        let iterations = scan_timeout_ms / 100;

        #[cfg(feature = "defmt")]
        let mut receive_count = 0u32;

        for _ in 0..iterations {
            // Try to receive data (poll-based, not INT-based)
            let (len, data_type, _) = self.receive(&mut rx_buf, delay)?;

            if len > 0 {
                #[cfg(feature = "defmt")]
                {
                    receive_count += 1;
                    defmt::debug!("Scan: Received {} bytes, type {:?}", len, data_type);
                }

                match data_type {
                    DataType::Callback => {
                        // Parse callback event
                        if len >= 12 {
                            let event_cmd =
                                u32::from_le_bytes([rx_buf[0], rx_buf[1], rx_buf[2], rx_buf[3]]);

                            if let Ok(event) = WifiEvent::try_from(event_cmd) {
                                match event {
                                    WifiEvent::ScanReport => {
                                        // Parse and add AP info
                                        if let Some(ap_info) = parse_ap_info(&rx_buf[..len]) {
                                            #[cfg(feature = "defmt")]
                                            defmt::debug!(
                                                "Found AP: {} ({}dBm)",
                                                ap_info.ssid.as_str().unwrap_or("?"),
                                                ap_info.rssi
                                            );
                                            results.push(ap_info);
                                        }
                                    }
                                    WifiEvent::ScanDone => {
                                        #[cfg(feature = "defmt")]
                                        defmt::info!("Scan complete, found {} APs", results.count);
                                        return Ok(results);
                                    }
                                    _ => {
                                        #[cfg(feature = "defmt")]
                                        defmt::debug!("Scan: Ignoring event {}", event_cmd);
                                    }
                                }
                            }
                        }
                    }
                    DataType::Resp => {
                        // Response to scan command
                        if let Some(header) = ResponseHeader::from_bytes(&rx_buf) {
                            #[cfg(feature = "defmt")]
                            defmt::debug!(
                                "Scan: Response cmd={}, result={}",
                                header.cmd,
                                header.result
                            );
                            if header.cmd == Command::Scan as u32 && !header.is_success() {
                                return Err(Error::CommandFailed);
                            }
                        }
                    }
                    _ => {
                        #[cfg(feature = "defmt")]
                        defmt::debug!("Scan: Ignoring data type {}", data_type as u32);
                    }
                }
            }
            delay.delay_ms(100);
        }

        // Return whatever we collected even if scan didn't complete properly
        #[cfg(feature = "defmt")]
        defmt::warn!(
            "Scan timeout, received data {} times, returning {} partial results",
            receive_count,
            results.count
        );
        Ok(results)
    }

    /// Connect to a WiFi network
    ///
    /// # Arguments
    /// * `ssid` - Network name
    /// * `password` - Network password (empty for open networks)
    /// * `security` - Security type (use Security::Wpa2Psk for most networks)
    pub fn join<D: embedded_hal::delay::DelayNs>(
        &mut self,
        ssid: &str,
        password: &str,
        security: Security,
        delay: &mut D,
    ) -> Result<(), Error<SpiError>> {
        #[cfg(feature = "defmt")]
        defmt::info!("Joining network: {}", ssid);

        // Build join parameters
        let params = JoinParams::new(ssid, password, security);
        let mut param_buf = [0u8; 256];
        let param_len = params.to_bytes(&mut param_buf);

        // Send join command
        self.send_command(Command::Join, &param_buf[..param_len], delay)?;

        // Wait for connection events (poll-based, not INT-based)
        let mut rx_buf = [0u8; MAX_SPI_PACKET_SIZE];
        let connect_timeout_ms = 15000; // 15 seconds for connection
        let iterations = connect_timeout_ms / 100;

        for _ in 0..iterations {
            // Poll receive directly (INT detection doesn't work reliably)
            let (len, data_type, _) = self.receive(&mut rx_buf, delay)?;

            if len > 0 {
                #[cfg(feature = "defmt")]
                defmt::debug!("join: received {} bytes, type {:?}", len, data_type);

                match data_type {
                    DataType::Callback => {
                        if len >= 4 {
                            let event_cmd =
                                u32::from_le_bytes([rx_buf[0], rx_buf[1], rx_buf[2], rx_buf[3]]);

                            #[cfg(feature = "defmt")]
                            defmt::debug!("join: event_cmd={}", event_cmd);

                            if let Ok(event) = WifiEvent::try_from(event_cmd) {
                                match event {
                                    WifiEvent::StaConnected => {
                                        #[cfg(feature = "defmt")]
                                        defmt::info!("Connected to {}", ssid);
                                        return Ok(());
                                    }
                                    WifiEvent::StaConnectFail => {
                                        #[cfg(feature = "defmt")]
                                        defmt::error!("Connection failed (StaConnectFail)");
                                        return Err(Error::ConnectionFailed);
                                    }
                                    WifiEvent::StaDisconnected => {
                                        #[cfg(feature = "defmt")]
                                        defmt::error!("Disconnected during connect");
                                        return Err(Error::ConnectionFailed);
                                    }
                                    _ => {
                                        #[cfg(feature = "defmt")]
                                        defmt::debug!("join: ignoring event {:?}", event);
                                    }
                                }
                            }
                        }
                    }
                    DataType::Resp => {
                        if let Some(header) = ResponseHeader::from_bytes(&rx_buf) {
                            #[cfg(feature = "defmt")]
                            defmt::debug!(
                                "join: resp cmd={}, result={}",
                                header.cmd,
                                header.result
                            );

                            if header.cmd == Command::Join as u32 && !header.is_success() {
                                return Err(Error::CommandFailed);
                            }
                        }
                    }
                    _ => {}
                }
            }
            delay.delay_ms(100);
        }

        Err(Error::Timeout)
    }

    /// Disconnect from the current WiFi network
    pub fn disconnect<D: embedded_hal::delay::DelayNs>(
        &mut self,
        delay: &mut D,
    ) -> Result<(), Error<SpiError>> {
        #[cfg(feature = "defmt")]
        defmt::info!("Disconnecting from WiFi");

        self.send_command(Command::Disconnect, &[], delay)?;

        // Wait for disconnect confirmation (poll-based)
        let mut rx_buf = [0u8; MAX_SPI_PACKET_SIZE];
        let timeout_ms = 5000;
        let iterations = timeout_ms / 100;

        for _ in 0..iterations {
            let (len, data_type, _) = self.receive(&mut rx_buf, delay)?;

            if len > 0 && data_type == DataType::Callback && len >= 4 {
                let event_cmd = u32::from_le_bytes([rx_buf[0], rx_buf[1], rx_buf[2], rx_buf[3]]);

                if let Ok(WifiEvent::StaDisconnected) = WifiEvent::try_from(event_cmd) {
                    #[cfg(feature = "defmt")]
                    defmt::info!("Disconnected");
                    return Ok(());
                }
            }
            delay.delay_ms(100);
        }

        // Even if we don't get confirmation, consider it successful
        Ok(())
    }

    /// Drain any pending data (network packets, callbacks, etc.)
    ///
    /// Call this periodically when connected to prevent buffer overflow.
    /// Returns the number of packets drained.
    pub fn drain_pending_data<D: embedded_hal::delay::DelayNs>(
        &mut self,
        delay: &mut D,
    ) -> Result<usize, Error<SpiError>> {
        let mut rx_buf = [0u8; MAX_SPI_PACKET_SIZE];
        let mut drained = 0;

        // Try to receive up to 10 pending packets
        for _ in 0..10 {
            let (len, data_type, _) = self.receive(&mut rx_buf, delay)?;

            if len == 0 {
                break;
            }

            drained += 1;

            #[cfg(feature = "defmt")]
            defmt::trace!("drain: {} bytes, type {:?}", len, data_type);

            // Check for disconnect event
            if data_type == DataType::Callback && len >= 4 {
                let event_cmd = u32::from_le_bytes([rx_buf[0], rx_buf[1], rx_buf[2], rx_buf[3]]);
                if let Ok(WifiEvent::StaDisconnected) = WifiEvent::try_from(event_cmd) {
                    #[cfg(feature = "defmt")]
                    defmt::warn!("drain: detected disconnect event");
                }
            }

            delay.delay_ms(10);
        }

        Ok(drained)
    }

    /// Get the MAC address of the WiFi station interface
    pub fn get_mac<D: embedded_hal::delay::DelayNs>(
        &mut self,
        delay: &mut D,
    ) -> Result<[u8; 6], Error<SpiError>> {
        self.send_command(Command::MacGet, &[], delay)?;

        // Wait for response (similar to get_version)
        delay.delay_ms(100);

        let mut rx_buf = [0u8; 64];
        let (len, data_type, _) = self.receive(&mut rx_buf, delay)?;

        #[cfg(feature = "defmt")]
        defmt::debug!("get_mac: received {} bytes, type {:?}", len, data_type);

        if data_type == DataType::Resp && len >= ResponseHeader::SIZE {
            if let Some(header) = ResponseHeader::from_bytes(&rx_buf) {
                #[cfg(feature = "defmt")]
                defmt::debug!("get_mac: cmd={}, result={}", header.cmd, header.result);
                if header.cmd == Command::MacGet as u32 && header.is_success() {
                    return parse_mac_response(&rx_buf[..len]).ok_or(Error::InvalidResponse);
                }
            }
        }

        Err(Error::InvalidResponse)
    }

    /// Get the current RSSI (signal strength) in dBm
    ///
    /// Returns negative value in dBm (e.g., -50 means -50 dBm)
    /// Only valid when connected to an AP.
    pub fn get_rssi<D: embedded_hal::delay::DelayNs>(
        &mut self,
        delay: &mut D,
    ) -> Result<i8, Error<SpiError>> {
        self.send_command(Command::GetRssi, &[], delay)?;

        // Wait for response (poll-based)
        // May need multiple attempts as ETH data packets may arrive
        let mut rx_buf = [0u8; MAX_SPI_PACKET_SIZE];

        for _ in 0..20 {
            delay.delay_ms(50);
            let (len, data_type, _) = self.receive(&mut rx_buf, delay)?;

            if len == 0 {
                continue;
            }

            #[cfg(feature = "defmt")]
            defmt::debug!("get_rssi: received {} bytes, type {:?}", len, data_type);

            match data_type {
                DataType::Resp => {
                    if len >= 16 {
                        return parse_rssi_response(&rx_buf[..len]).ok_or(Error::InvalidResponse);
                    }
                }
                DataType::StaEthData | DataType::ApEthData => {
                    // Network data packet - discard and continue waiting for response
                    #[cfg(feature = "defmt")]
                    defmt::debug!("get_rssi: discarding {} bytes of ETH data", len);
                }
                _ => {}
            }
        }

        Err(Error::Timeout)
    }

    /// Initialize the RW007 module
    ///
    /// This should be called after reset to initialize the module.
    pub fn init<D: embedded_hal::delay::DelayNs>(
        &mut self,
        delay: &mut D,
    ) -> Result<(), Error<SpiError>> {
        #[cfg(feature = "defmt")]
        defmt::info!("Initializing RW007");

        self.send_command(Command::Init, &[], delay)?;

        // Wait a bit for initialization
        delay.delay_ms(500);

        // Drain any pending data
        let mut rx_buf = [0u8; MAX_SPI_PACKET_SIZE];
        for _ in 0..10 {
            if self.has_data() {
                let _ = self.receive(&mut rx_buf, delay);
            } else {
                break;
            }
            delay.delay_ms(50);
        }

        Ok(())
    }
}
