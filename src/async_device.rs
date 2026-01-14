//! Async device entry point for RW007 WiFi module
//!
//! This module provides the main entry point for creating the async driver.

use embassy_net_driver_channel as ch;
use embassy_net_driver_channel::driver::HardwareAddress;
use embedded_hal::digital::OutputPin;
use embedded_hal_async::spi::SpiDevice;

use crate::async_control::Control;
use crate::async_ioctl::Shared;
use crate::async_runner::Runner;

/// MTU for network packets (standard Ethernet)
pub const MTU: usize = 1514;

/// Number of RX buffers
pub const N_RX: usize = 4;

/// Number of TX buffers
pub const N_TX: usize = 4;

/// State for the async RW007 driver
///
/// This struct holds all the static state needed by the driver.
/// It must be stored in a static variable (e.g., using `StaticCell`).
pub struct State {
    shared: Shared,
    ch: ch::State<MTU, N_RX, N_TX>,
}

impl State {
    /// Create a new state
    ///
    /// This is a const fn so it can be used in static initialization.
    pub const fn new() -> Self {
        Self {
            shared: Shared::new(),
            ch: ch::State::new(),
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

/// Type alias for the network driver
///
/// This type implements `embassy_net_driver::Driver` and can be used
/// directly with `embassy_net::Stack`.
pub type NetDriver<'a> = ch::Device<'a, MTU>;

/// Create a new async RW007 driver
///
/// This function creates the driver components from a state reference.
///
/// # Arguments
/// * `state` - Mutable reference to the driver state (should be static)
/// * `spi` - SPI device for communication (implements `SpiDevice`)
/// * `rst` - Reset pin (implements `OutputPin`)
///
/// # Returns
/// A tuple of:
/// * `NetDriver` - Network driver for use with `embassy_net::Stack`
/// * `Control` - Handle for WiFi control operations
/// * `Runner` - Background task runner (must be spawned)
///
/// # Example
/// ```ignore
/// use rw007::{new_async, State};
/// use static_cell::StaticCell;
///
/// static STATE: StaticCell<State> = StaticCell::new();
///
/// let state = STATE.init(State::new());
/// let (device, control, runner) = new_async(state, spi, rst);
///
/// // Spawn runner as a task
/// spawner.spawn(wifi_task(runner)).unwrap();
///
/// // Use control for WiFi operations
/// control.init().await?;
/// control.connect("SSID", "password", Security::Wpa2Psk).await?;
///
/// // Use device with embassy_net::Stack
/// let stack = Stack::new(device, config, resources, seed);
/// ```
pub fn new<'a, SPI, RST>(
    state: &'a mut State,
    spi: SPI,
    rst: RST,
) -> (NetDriver<'a>, Control<'a>, Runner<'a, SPI, RST>)
where
    SPI: SpiDevice,
    RST: OutputPin,
{
    // Create channel with zero MAC (will be set during init)
    let (ch_runner, device) = ch::new(&mut state.ch, HardwareAddress::Ethernet([0; 6]));
    let state_ch = ch_runner.state_runner();

    let runner = Runner::new(ch_runner, state_ch, &state.shared, spi, rst);
    let control = Control::new(state_ch, &state.shared);

    (device, control, runner)
}
