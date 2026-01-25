//! RW007 WiFi command definitions and encoding
//!
//! Based on RT-Thread RW007 driver protocol.

use crate::types::{ApInfo, Band, Security, Ssid};

/// RW007 command IDs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Command {
    /// Initialize the module
    Init = 0x00,
    /// Set WiFi mode (STA/AP/STA+AP)
    SetMode = 0x01,
    /// Get MAC address (STA)
    MacGet = 0x02,
    /// Set MAC address (STA)
    MacSet = 0x03,
    /// Get serial number
    GetSn = 0x04,
    /// Get firmware version
    GetVersion = 0x05,
    /// Start WiFi scan
    Scan = 0x06,
    /// Join/connect to AP
    Join = 0x07,
    /// Start SoftAP
    SoftAp = 0x08,
    /// Disconnect from AP
    Disconnect = 0x09,
    /// Stop SoftAP
    ApStop = 0x0A,
    /// Deauth a client from SoftAP
    ApDeauth = 0x0B,
    /// Stop scanning
    ScanStop = 0x0C,
    /// Get RSSI (signal strength)
    GetRssi = 0x0D,
    /// Set power save mode
    SetPowerSave = 0x0E,
    /// Get power save mode
    GetPowerSave = 0x0F,
    /// Configure promiscuous mode
    CfgPromisc = 0x10,
    /// Configure filter
    CfgFilter = 0x11,
    /// Set channel
    SetChannel = 0x12,
    /// Get channel
    GetChannel = 0x13,
    /// Set country code
    SetCountry = 0x14,
    /// Get country code
    GetCountry = 0x15,
    /// Get AP MAC address
    ApMacGet = 0x16,
    /// Set AP MAC address
    ApMacSet = 0x17,
    /// Configure OTA
    CfgOta = 0x18,
    /// BLE WiFi config
    BleCfgWifi = 0x19,
}

/// WiFi event types (for callbacks)
/// Values from RT-Thread rt_wlan_dev_event_t enum
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u32)]
pub enum WifiEvent {
    /// Init done
    InitDone = 0,
    /// Connected to AP
    StaConnected = 1,
    /// Connection failed
    StaConnectFail = 2,
    /// Disconnected from AP
    StaDisconnected = 3,
    /// SoftAP started
    ApStart = 4,
    /// SoftAP stopped
    ApStop = 5,
    /// Client associated to SoftAP
    ApAssociated = 6,
    /// Client disassociated from SoftAP
    ApDisassociated = 7,
    /// AP associate failed
    ApAssociateFailed = 8,
    /// Scan report (single AP info)
    ScanReport = 9,
    /// Scan complete
    ScanDone = 10,
}

impl TryFrom<u32> for WifiEvent {
    type Error = u32;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(WifiEvent::InitDone),
            1 => Ok(WifiEvent::StaConnected),
            2 => Ok(WifiEvent::StaConnectFail),
            3 => Ok(WifiEvent::StaDisconnected),
            4 => Ok(WifiEvent::ApStart),
            5 => Ok(WifiEvent::ApStop),
            6 => Ok(WifiEvent::ApAssociated),
            7 => Ok(WifiEvent::ApDisassociated),
            8 => Ok(WifiEvent::ApAssociateFailed),
            9 => Ok(WifiEvent::ScanReport),
            10 => Ok(WifiEvent::ScanDone),
            _ => Err(value),
        }
    }
}

/// Command packet header (8 bytes)
#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct CommandHeader {
    /// Command ID
    pub cmd: u32,
    /// Parameter length
    pub len: u32,
}

impl CommandHeader {
    pub const SIZE: usize = 8;

    pub fn new(cmd: Command, len: u32) -> Self {
        Self {
            cmd: cmd as u32,
            len,
        }
    }

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut buf = [0u8; Self::SIZE];
        buf[0..4].copy_from_slice(&self.cmd.to_le_bytes());
        buf[4..8].copy_from_slice(&self.len.to_le_bytes());
        buf
    }
}

/// Response packet header (12 bytes)
#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct ResponseHeader {
    /// Command ID (echo)
    pub cmd: u32,
    /// Response data length
    pub len: u32,
    /// Result code (0 = success)
    pub result: i32,
}

impl ResponseHeader {
    pub const SIZE: usize = 12;

    pub fn from_bytes(buf: &[u8]) -> Option<Self> {
        if buf.len() < Self::SIZE {
            return None;
        }
        Some(Self {
            cmd: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            len: u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
            result: i32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
        })
    }

    pub fn is_success(&self) -> bool {
        self.result == 0
    }
}

/// AP info structure for Join command (matches RT-Thread rw007_ap_info_value)
/// Total size: 92 bytes (rt_wlan_info 60 bytes + passwd 32 bytes)
#[derive(Debug, Clone)]
pub struct JoinParams {
    /// AP security type
    pub security: Security,
    /// Frequency band
    pub band: Band,
    /// Channel
    pub channel: u8,
    /// BSSID
    pub bssid: [u8; 6],
    /// SSID
    pub ssid: Ssid,
    /// Password (max 32 bytes per RT_WLAN_PASSWORD_MAX_LENGTH)
    pub password: [u8; 32],
    /// Password length
    pub password_len: u8,
}

/// Minimum buffer size for JoinParams::to_bytes()
/// rt_wlan_info (60 bytes) + passwd (32 bytes) = 92 bytes
pub const JOIN_PARAMS_MIN_SIZE: usize = 92;

impl JoinParams {
    /// Encode join parameters to bytes
    /// Layout based on RT-Thread rw007_ap_info_value structure:
    ///   struct rw007_ap_info_value {
    ///       struct rt_wlan_info info;
    ///       char passwd[32];
    ///   };
    ///
    /// struct rt_wlan_info layout (60 bytes with padding):
    ///   security: u32      (4 bytes, offset 0)
    ///   band: u32          (4 bytes, offset 4)
    ///   datarate: u32      (4 bytes, offset 8)
    ///   channel: i16       (2 bytes, offset 12)
    ///   rssi: i16          (2 bytes, offset 14)
    ///   ssid.len: u8       (1 byte, offset 16)
    ///   ssid.val: [u8; 33] (33 bytes, offset 17)
    ///   bssid: [u8; 6]     (6 bytes, offset 50)
    ///   hidden: u8         (1 byte, offset 56)
    ///   padding: 3 bytes   (offset 57-59)
    pub fn to_bytes(&self, buf: &mut [u8]) -> usize {
        if buf.len() < JOIN_PARAMS_MIN_SIZE {
            return 0;
        }

        // Clear buffer first
        buf[..JOIN_PARAMS_MIN_SIZE].fill(0);

        let mut offset = 0;

        // Security (4 bytes)
        buf[offset..offset + 4].copy_from_slice(&(self.security as u32).to_le_bytes());
        offset += 4;

        // Band (4 bytes)
        buf[offset..offset + 4].copy_from_slice(&(self.band as u32).to_le_bytes());
        offset += 4;

        // Datarate (4 bytes) - not used
        offset += 4;

        // Channel (2 bytes)
        buf[offset..offset + 2].copy_from_slice(&(self.channel as i16).to_le_bytes());
        offset += 2;

        // RSSI (2 bytes) - not used for join
        offset += 2;

        // SSID: len (1 byte) + val (33 bytes)
        buf[offset] = self.ssid.len;
        offset += 1;
        let ssid_copy_len = (self.ssid.len as usize).min(32);
        buf[offset..offset + ssid_copy_len].copy_from_slice(&self.ssid.data[..ssid_copy_len]);
        offset += 33; // ssid.val is 33 bytes

        // BSSID (6 bytes)
        buf[offset..offset + 6].copy_from_slice(&self.bssid);
        offset += 6;

        // Hidden (1 byte)
        offset += 1;

        // Padding (3 bytes) to align to 60 bytes
        offset += 3;

        // Password (32 bytes)
        let pwd_copy_len = (self.password_len as usize).min(32);
        buf[offset..offset + pwd_copy_len].copy_from_slice(&self.password[..pwd_copy_len]);
        offset += 32;

        offset // Should be 92
    }

    /// Create join params from SSID and password
    pub fn new(ssid: &str, password: &str, security: Security) -> Self {
        let mut params = Self {
            security,
            band: Band::Band2_4GHz,
            channel: 0,
            bssid: [0xFF; 6], // Broadcast BSSID = any
            ssid: Ssid::from_string(ssid),
            password: [0u8; 32],
            password_len: 0,
        };

        let pwd_bytes = password.as_bytes();
        let pwd_len = pwd_bytes.len().min(32);
        params.password[..pwd_len].copy_from_slice(&pwd_bytes[..pwd_len]);
        params.password_len = pwd_len as u8;

        params
    }
}

/// Parse AP info from scan report callback
///
/// Callback format: cmd(4) + len(4) + result(4) + rt_wlan_info
/// rt_wlan_info layout:
///   security: 4 bytes (u32)
///   band: 4 bytes (u32)
///   datarate: 4 bytes (u32)
///   channel: 2 bytes (i16)
///   rssi: 2 bytes (i16)
///   ssid.len: 1 byte
///   ssid.val: 33 bytes
///   bssid: 6 bytes
///   hidden: 1 byte
pub fn parse_ap_info(buf: &[u8]) -> Option<ApInfo> {
    // Need at least header (12) + security(4) + band(4) + datarate(4) + channel(2) + rssi(2) + ssid(34)
    if buf.len() < 12 + 4 + 4 + 4 + 2 + 2 + 34 {
        return None;
    }

    let base = 12; // Skip callback header (cmd + len + result)

    // Parse security (4 bytes)
    let security = Security::from(u32::from_le_bytes([
        buf[base],
        buf[base + 1],
        buf[base + 2],
        buf[base + 3],
    ]));

    // Parse band (4 bytes) - offset 16
    let band_val = u32::from_le_bytes([buf[base + 4], buf[base + 5], buf[base + 6], buf[base + 7]]);
    let band = Band::from(band_val);

    // Skip datarate (4 bytes) - offset 20

    // Parse channel (2 bytes) - offset 24
    let channel = i16::from_le_bytes([buf[base + 12], buf[base + 13]]);

    // Parse rssi (2 bytes) - offset 26
    let rssi = i16::from_le_bytes([buf[base + 14], buf[base + 15]]);

    // Parse SSID - offset 28
    let ssid_len = buf[base + 16] as usize;
    let ssid_len = ssid_len.min(32);
    let mut ssid = Ssid::new();
    ssid.len = ssid_len as u8;
    if buf.len() >= base + 17 + ssid_len {
        ssid.data[..ssid_len].copy_from_slice(&buf[base + 17..base + 17 + ssid_len]);
    }

    // Parse BSSID (6 bytes) - offset 62 (28 + 34)
    let bssid_offset = base + 16 + 34; // 12 + 16 + 34 = 62
    let mut bssid = [0u8; 6];
    if buf.len() >= bssid_offset + 6 {
        bssid.copy_from_slice(&buf[bssid_offset..bssid_offset + 6]);
    }

    // Parse hidden (1 byte) - offset 68
    let hidden_offset = bssid_offset + 6;
    let hidden = if buf.len() > hidden_offset {
        buf[hidden_offset] != 0
    } else {
        false
    };

    Some(ApInfo {
        ssid,
        bssid,
        security,
        band,
        channel: channel as u8,
        rssi,
        hidden,
    })
}

/// Parse MAC address from response
pub fn parse_mac_response(buf: &[u8]) -> Option<[u8; 6]> {
    // Response format: cmd(4) + len(4) + result(4) + mac(6)
    if buf.len() < 12 + 6 {
        return None;
    }

    let header = ResponseHeader::from_bytes(buf)?;
    if !header.is_success() {
        return None;
    }

    let mut mac = [0u8; 6];
    mac.copy_from_slice(&buf[12..18]);
    Some(mac)
}

/// Parse RSSI from response
pub fn parse_rssi_response(buf: &[u8]) -> Option<i8> {
    // Response format: cmd(4) + len(4) + result(4) + rssi(4)
    if buf.len() < 12 + 4 {
        return None;
    }

    let header = ResponseHeader::from_bytes(buf)?;
    if !header.is_success() {
        return None;
    }

    let rssi = i32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
    Some(rssi as i8)
}

/// Parse version string from response
pub fn parse_version_response(buf: &[u8]) -> Option<&[u8]> {
    // Response format: cmd(4) + len(4) + result(4) + version_string
    if buf.len() < 12 {
        return None;
    }

    let header = ResponseHeader::from_bytes(buf)?;
    if !header.is_success() {
        return None;
    }

    let str_len = (header.len as usize).saturating_sub(4); // Subtract result size
    let end = (12 + str_len).min(buf.len());
    if end > 12 {
        Some(&buf[12..end])
    } else {
        None
    }
}
