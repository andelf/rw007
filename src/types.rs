//! WiFi types and structures for RW007 driver

/// WiFi security type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u32)]
pub enum Security {
    /// Open network (no security)
    #[default]
    Open = 0,
    /// WEP security
    Wep = 1,
    /// WPA PSK (TKIP)
    WpaPsk = 2,
    /// WPA2 PSK (AES)
    Wpa2Psk = 3,
    /// WPA/WPA2 mixed mode
    WpaWpa2Psk = 4,
    /// WPA2 Enterprise
    Wpa2Enterprise = 5,
    /// WPA3 SAE
    Wpa3Sae = 6,
    /// Unknown security type
    Unknown = 0xFF,
}

// RT-Thread security bitmask constants
const WEP_ENABLED: u32 = 0x0001;
const TKIP_ENABLED: u32 = 0x0002;
const AES_ENABLED: u32 = 0x0004;
const WPA_SECURITY: u32 = 0x00200000;
const WPA2_SECURITY: u32 = 0x00400000;

impl From<u32> for Security {
    fn from(value: u32) -> Self {
        // RT-Thread uses bitmask-based security values
        let is_wpa = (value & WPA_SECURITY) != 0;
        let is_wpa2 = (value & WPA2_SECURITY) != 0;
        let is_wep = (value & WEP_ENABLED) != 0;
        let is_tkip = (value & TKIP_ENABLED) != 0;
        let is_aes = (value & AES_ENABLED) != 0;

        if value == 0 {
            Security::Open
        } else if is_wep {
            Security::Wep
        } else if is_wpa2 && is_wpa {
            // Both WPA and WPA2 bits set
            Security::WpaWpa2Psk
        } else if is_wpa2 {
            if is_tkip && is_aes {
                Security::WpaWpa2Psk // WPA2 mixed mode
            } else {
                Security::Wpa2Psk
            }
        } else if is_wpa {
            Security::WpaPsk
        } else {
            Security::Unknown
        }
    }
}

/// WiFi frequency band
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u32)]
pub enum Band {
    /// 2.4 GHz band
    #[default]
    Band2_4GHz = 0,
    /// 5 GHz band
    Band5GHz = 1,
}

impl From<u32> for Band {
    fn from(value: u32) -> Self {
        match value {
            1 => Band::Band5GHz,
            _ => Band::Band2_4GHz,
        }
    }
}

/// SSID (Service Set Identifier)
#[derive(Clone)]
pub struct Ssid {
    /// SSID bytes
    pub data: [u8; 32],
    /// SSID length
    pub len: u8,
}

impl Ssid {
    /// Create an empty SSID
    pub const fn new() -> Self {
        Self {
            data: [0u8; 32],
            len: 0,
        }
    }

    /// Create SSID from string slice
    pub fn from_string(s: &str) -> Self {
        let mut ssid = Self::new();
        let bytes = s.as_bytes();
        let copy_len = bytes.len().min(32);
        ssid.data[..copy_len].copy_from_slice(&bytes[..copy_len]);
        ssid.len = copy_len as u8;
        ssid
    }

    /// Get SSID as string slice
    pub fn as_str(&self) -> Option<&str> {
        core::str::from_utf8(&self.data[..self.len as usize]).ok()
    }

    /// Get SSID length
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// Check if SSID is empty
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Default for Ssid {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for Ssid {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if let Some(s) = self.as_str() {
            write!(f, "Ssid(\"{}\")", s)
        } else {
            write!(f, "Ssid({:02x?})", &self.data[..self.len as usize])
        }
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for Ssid {
    fn format(&self, f: defmt::Formatter) {
        if let Some(s) = self.as_str() {
            defmt::write!(f, "Ssid(\"{}\")", s)
        } else {
            defmt::write!(f, "Ssid({:02x})", &self.data[..self.len as usize])
        }
    }
}

/// WiFi access point information
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ApInfo {
    /// SSID
    pub ssid: Ssid,
    /// BSSID (MAC address of AP)
    pub bssid: [u8; 6],
    /// Security type
    pub security: Security,
    /// Frequency band
    pub band: Band,
    /// Channel number
    pub channel: u8,
    /// Signal strength (RSSI) in dBm
    pub rssi: i16,
    /// Whether SSID is hidden
    pub hidden: bool,
}

/// Scan result entry
pub type ScanResult = ApInfo;

/// WiFi connection status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ConnectionStatus {
    /// Disconnected from any network
    #[default]
    Disconnected,
    /// Currently connecting
    Connecting,
    /// Connected to an AP
    Connected,
    /// Connection failed
    Failed,
}

/// WiFi station configuration for joining an AP
#[derive(Debug, Clone)]
pub struct StaConfig<'a> {
    /// SSID of the target AP
    pub ssid: &'a str,
    /// Password (empty for open networks)
    pub password: &'a str,
    /// Security type (auto-detected if None)
    pub security: Option<Security>,
    /// Specific BSSID to connect to (optional)
    pub bssid: Option<[u8; 6]>,
    /// Specific channel (optional)
    pub channel: Option<u8>,
}

impl<'a> StaConfig<'a> {
    /// Create a new station config with SSID and password
    pub fn new(ssid: &'a str, password: &'a str) -> Self {
        Self {
            ssid,
            password,
            security: None,
            bssid: None,
            channel: None,
        }
    }

    /// Create config for open network
    pub fn open(ssid: &'a str) -> Self {
        Self {
            ssid,
            password: "",
            security: Some(Security::Open),
            bssid: None,
            channel: None,
        }
    }
}

/// SoftAP configuration
#[derive(Debug, Clone)]
pub struct ApConfig<'a> {
    /// SSID for the AP
    pub ssid: &'a str,
    /// Password (empty for open network)
    pub password: &'a str,
    /// Security type
    pub security: Security,
    /// Channel number (1-13 for 2.4GHz)
    pub channel: u8,
    /// Whether to hide SSID
    pub hidden: bool,
}

impl<'a> ApConfig<'a> {
    /// Create a new AP config
    pub fn new(ssid: &'a str, password: &'a str) -> Self {
        Self {
            ssid,
            password,
            security: if password.is_empty() {
                Security::Open
            } else {
                Security::Wpa2Psk
            },
            channel: 6,
            hidden: false,
        }
    }
}

/// Maximum number of scan results
pub const MAX_SCAN_RESULTS: usize = 32;

/// Scan results container
pub struct ScanResults {
    /// Array of scan results
    pub results: [ScanResult; MAX_SCAN_RESULTS],
    /// Number of valid results
    pub count: usize,
}

impl ScanResults {
    /// Create empty scan results
    pub const fn new() -> Self {
        Self {
            results: [const {
                ScanResult {
                    ssid: Ssid::new(),
                    bssid: [0u8; 6],
                    security: Security::Open,
                    band: Band::Band2_4GHz,
                    channel: 0,
                    rssi: 0,
                    hidden: false,
                }
            }; MAX_SCAN_RESULTS],
            count: 0,
        }
    }

    /// Get valid results as slice
    pub fn as_slice(&self) -> &[ScanResult] {
        &self.results[..self.count]
    }

    /// Check if results are empty
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Get number of results
    pub fn len(&self) -> usize {
        self.count
    }

    /// Add a scan result
    pub fn push(&mut self, result: ScanResult) -> bool {
        if self.count < MAX_SCAN_RESULTS {
            self.results[self.count] = result;
            self.count += 1;
            true
        } else {
            false
        }
    }

    /// Clear all results
    pub fn clear(&mut self) {
        self.count = 0;
    }
}

impl Default for ScanResults {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for ScanResults {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ScanResults")
            .field("count", &self.count)
            .field("results", &self.as_slice())
            .finish()
    }
}
