//! RW007 SPI WiFi Module Driver
//!
//! This crate provides a driver for the RW007 SPI WiFi module.
//!
//! ## Features
//!
//! - Blocking SPI communication
//! - Two-phase transfer protocol (command + data)
//! - Hardware reset support
//! - Interrupt-based data ready detection
//! - WiFi operations: scan, join, disconnect
//!
//! ## Example
//!
//! ```ignore
//! use rw007::{Rw007, Security};
//!
//! // Create driver with SPI, CS, RST, INT pins
//! let mut wifi = Rw007::new(spi, cs_pin, rst_pin, int_pin);
//!
//! // Reset the module
//! wifi.reset(&mut delay)?;
//!
//! // Scan for WiFi networks
//! let results = wifi.scan(&mut delay)?;
//! for ap in results.as_slice() {
//!     println!("Found: {} ({}dBm)", ap.ssid.as_str().unwrap_or("?"), ap.rssi);
//! }
//!
//! // Connect to WiFi
//! wifi.join("MyNetwork", "password123", Security::Wpa2Psk, &mut delay)?;
//! ```

#![no_std]

pub mod commands;
pub mod device;
pub mod error;
pub mod protocol;
pub mod types;

pub use commands::{Command, WifiEvent};
pub use device::{Rw007, TransferResult};
pub use error::Error;
pub use protocol::{DataType, DataPacketHeader, MasterRequest, SlaveResponse};
pub use protocol::{
    MASTER_CMD_PHASE, MASTER_DATA_PHASE, MASTER_FLAG_MRDY, MASTER_MAGIC1, MASTER_MAGIC2,
    MAX_SPI_PACKET_SIZE, SLAVE_CMD_PHASE, SLAVE_DATA_PHASE, SLAVE_FLAG_SRDY, SLAVE_MAGIC1,
    SLAVE_MAGIC2, SPI_MAX_DATA_LEN,
};
pub use types::{ApConfig, ApInfo, Band, ScanResult, ScanResults, Security, Ssid, StaConfig};
