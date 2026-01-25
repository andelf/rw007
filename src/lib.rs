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
//! - **Async driver** (with `async` feature): Embassy-compatible async driver
//!
//! ## Blocking Example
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
//!
//! ## Async Example (with `async` feature)
//!
//! ```ignore
//! use rw007::{new_async, State, Control, Runner, Security};
//! use static_cell::StaticCell;
//!
//! static STATE: StaticCell<State> = StaticCell::new();
//!
//! // Create driver
//! let state = STATE.init(State::new());
//! let (device, mut control, runner) = new_async(state, spi, rst);
//!
//! // Spawn runner task
//! spawner.spawn(wifi_task(runner)).unwrap();
//!
//! // Initialize and connect
//! control.init().await?;
//! control.connect("MyNetwork", "password123", Security::Wpa2Psk).await?;
//!
//! // Use device with embassy_net::Stack
//! let stack = Stack::new(device, config, resources, seed);
//! ```

#![no_std]
#![allow(async_fn_in_trait)]

pub mod commands;
pub mod device;
pub mod error;
pub mod protocol;
pub mod types;

// Async modules (feature-gated)
#[cfg(feature = "async")]
pub mod async_control;
#[cfg(feature = "async")]
pub mod async_device;
#[cfg(feature = "async")]
mod async_ioctl;
#[cfg(feature = "async")]
pub mod async_runner;

// Blocking API exports
pub use commands::{Command, WifiEvent};
pub use device::{Rw007, TransferResult};
pub use error::Error;
pub use protocol::{DataPacketHeader, DataType, MasterRequest, SlaveResponse};
pub use protocol::{
    MASTER_CMD_PHASE, MASTER_DATA_PHASE, MASTER_FLAG_MRDY, MASTER_MAGIC1, MASTER_MAGIC2,
    MAX_SPI_PACKET_SIZE, SLAVE_CMD_PHASE, SLAVE_DATA_PHASE, SLAVE_FLAG_SRDY, SLAVE_MAGIC1,
    SLAVE_MAGIC2, SPI_MAX_DATA_LEN,
};
pub use types::{ApConfig, ApInfo, Band, ScanResult, ScanResults, Security, Ssid, StaConfig};

// Async API exports (feature-gated)
#[cfg(feature = "async")]
pub use async_control::Control;
#[cfg(feature = "async")]
pub use async_device::{new as new_async, NetDriver, State, MTU, N_RX, N_TX};
#[cfg(feature = "async")]
pub use async_runner::Runner;
