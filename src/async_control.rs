//! Async Control API for RW007 WiFi module
//!
//! This module provides the user-facing API for controlling the WiFi module.

use embassy_net_driver_channel as ch;
use embassy_net_driver_channel::driver::HardwareAddress;

use crate::async_ioctl::Shared;
use crate::commands::{
    parse_mac_response, parse_rssi_response, Command, CommandHeader, JoinParams, ResponseHeader,
};
use crate::types::Security;

/// Control errors
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// Command failed with error code
    CommandFailed,
    /// Operation timed out
    Timeout,
    /// Invalid response from module
    InvalidResponse,
    /// Buffer too small
    BufferTooSmall,
}

/// Handle for controlling the RW007 WiFi module
///
/// This struct provides async methods for WiFi operations like
/// connecting, disconnecting, scanning, etc.
pub struct Control<'a> {
    state_ch: ch::StateRunner<'a>,
    shared: &'a Shared,
}

impl<'a> Control<'a> {
    /// Create a new Control handle
    pub(crate) fn new(state_ch: ch::StateRunner<'a>, shared: &'a Shared) -> Self {
        Self { state_ch, shared }
    }

    /// Initialize the WiFi module
    ///
    /// This must be called before any other operations.
    /// It waits for the module to be ready and retrieves the MAC address.
    pub async fn init(&mut self) -> Result<(), Error> {
        #[cfg(feature = "defmt")]
        defmt::debug!("Control: waiting for init...");

        // Wait for Runner to complete initialization
        self.shared.init_wait().await;

        #[cfg(feature = "defmt")]
        defmt::debug!("Control: init complete, getting MAC...");

        // Send init command
        let _ = self.send_command(Command::Init, &[]).await;

        // Get MAC address and set it
        match self.get_mac().await {
            Ok(mac) => {
                #[cfg(feature = "defmt")]
                defmt::info!(
                    "MAC: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    mac[0],
                    mac[1],
                    mac[2],
                    mac[3],
                    mac[4],
                    mac[5]
                );
                self.state_ch
                    .set_hardware_address(HardwareAddress::Ethernet(mac));
            }
            Err(_e) => {
                #[cfg(feature = "defmt")]
                defmt::warn!("Failed to get MAC: {:?}", _e);
            }
        }

        Ok(())
    }

    /// Connect to a WiFi network
    ///
    /// # Arguments
    /// * `ssid` - Network name
    /// * `password` - Network password (empty for open networks)
    /// * `security` - Security type (use `Security::Wpa2Psk` for most networks)
    pub async fn connect(
        &mut self,
        ssid: &str,
        password: &str,
        security: Security,
    ) -> Result<(), Error> {
        #[cfg(feature = "defmt")]
        defmt::info!("Connecting to '{}'...", ssid);

        // Build join parameters
        let params = JoinParams::new(ssid, password, security);
        let mut param_buf = [0u8; 128];
        let param_len = params.to_bytes(&mut param_buf);

        // Send join command
        let resp = self
            .send_command(Command::Join, &param_buf[..param_len])
            .await?;

        // Check response
        if resp.len() >= ResponseHeader::SIZE {
            if let Some(header) = ResponseHeader::from_bytes(&resp) {
                if header.is_success() {
                    #[cfg(feature = "defmt")]
                    defmt::info!("Join command accepted");
                    // Note: actual connection status comes via callback events
                    // which are handled by Runner and update link_state
                    return Ok(());
                }
            }
        }

        Err(Error::CommandFailed)
    }

    /// Disconnect from the current WiFi network
    pub async fn disconnect(&mut self) -> Result<(), Error> {
        #[cfg(feature = "defmt")]
        defmt::info!("Disconnecting...");

        let resp = self.send_command(Command::Disconnect, &[]).await?;

        // Check response
        if resp.len() >= ResponseHeader::SIZE {
            if let Some(header) = ResponseHeader::from_bytes(&resp) {
                if header.is_success() {
                    #[cfg(feature = "defmt")]
                    defmt::info!("Disconnected");
                    return Ok(());
                }
            }
        }

        // Even without confirmation, consider it done
        Ok(())
    }

    /// Get the MAC address of the WiFi station interface
    pub async fn get_mac(&mut self) -> Result<[u8; 6], Error> {
        let resp = self.send_command(Command::MacGet, &[]).await?;

        if resp.len() >= ResponseHeader::SIZE + 6 {
            parse_mac_response(&resp).ok_or(Error::InvalidResponse)
        } else {
            Err(Error::InvalidResponse)
        }
    }

    /// Get the current RSSI (signal strength) in dBm
    ///
    /// Returns negative value in dBm (e.g., -50 means -50 dBm).
    /// Only valid when connected to an AP.
    pub async fn get_rssi(&mut self) -> Result<i8, Error> {
        let resp = self.send_command(Command::GetRssi, &[]).await?;

        if resp.len() >= ResponseHeader::SIZE + 4 {
            parse_rssi_response(&resp).ok_or(Error::InvalidResponse)
        } else {
            Err(Error::InvalidResponse)
        }
    }

    /// Get firmware version
    pub async fn get_version(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        let resp = self.send_command(Command::GetVersion, &[]).await?;

        if resp.len() >= ResponseHeader::SIZE {
            if let Some(header) = ResponseHeader::from_bytes(&resp) {
                if header.is_success() {
                    // Version string follows the header
                    let str_len = (resp.len() - ResponseHeader::SIZE).min(buf.len());
                    buf[..str_len].copy_from_slice(&resp[ResponseHeader::SIZE..][..str_len]);
                    return Ok(str_len);
                }
            }
        }

        Err(Error::InvalidResponse)
    }

    /// Send a command and wait for response
    ///
    /// Returns the response length. Response data is in the internal buffer.
    /// Uses IoctlGuard to ensure proper cleanup on cancellation.
    async fn send_command_raw(
        &self,
        cmd: Command,
        params: &[u8],
        buf: &mut [u8],
    ) -> Result<usize, Error> {
        // Build command packet
        let header = CommandHeader::new(cmd, params.len() as u32);
        let header_bytes = header.to_bytes();

        let total_len = CommandHeader::SIZE + params.len();

        if total_len > buf.len() {
            return Err(Error::BufferTooSmall);
        }

        buf[..CommandHeader::SIZE].copy_from_slice(&header_bytes);
        if !params.is_empty() {
            buf[CommandHeader::SIZE..total_len].copy_from_slice(params);
        }

        // Create guard for cancellation safety
        let mut guard = IoctlGuard::new(self.shared);

        // Send via ioctl and wait for response
        let resp_len = self.shared.ioctl(buf, total_len).await;

        // Defuse guard - operation completed normally
        guard.defuse();

        if resp_len == 0 {
            return Err(Error::Timeout);
        }

        Ok(resp_len)
    }

    /// Send a command and wait for response (convenience wrapper)
    async fn send_command(&self, cmd: Command, params: &[u8]) -> Result<ResponseBuf, Error> {
        let mut buf = ResponseBuf::new();
        let len = self.send_command_raw(cmd, params, &mut buf.data).await?;
        buf.len = len;
        Ok(buf)
    }
}

/// Response buffer with length
pub struct ResponseBuf {
    data: [u8; 256],
    len: usize,
}

impl ResponseBuf {
    fn new() -> Self {
        Self {
            data: [0u8; 256],
            len: 0,
        }
    }

    fn len(&self) -> usize {
        self.len
    }

    fn as_slice(&self) -> &[u8] {
        &self.data[..self.len]
    }
}

impl core::ops::Deref for ResponseBuf {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

/// Guard that cancels ioctl on drop
pub struct IoctlGuard<'a> {
    shared: &'a Shared,
    defused: bool,
}

impl<'a> IoctlGuard<'a> {
    pub fn new(shared: &'a Shared) -> Self {
        Self {
            shared,
            defused: false,
        }
    }

    pub fn defuse(&mut self) {
        self.defused = true;
    }
}

impl Drop for IoctlGuard<'_> {
    fn drop(&mut self) {
        if !self.defused {
            self.shared.ioctl_cancel();
        }
    }
}
