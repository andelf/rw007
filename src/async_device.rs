//! Async device entry point for RW007 WiFi module
//!
//! This module provides the main entry point for creating the async driver.
//!
//! ## SPI Requirements
//!
//! This driver uses `SpiBus` + manual CS control (instead of `SpiDevice`)
//! because RW007 requires Stage 2 data phase to be split into two SPI
//! transfers within the SAME CS cycle:
//! 1. Transfer header (16 bytes) to get s2m_len
//! 2. Transfer data (s2m_len bytes) based on the response
//!
//! Using `SpiDevice::transaction` doesn't work because we need to know
//! s2m_len from the first transfer before deciding the second transfer size.

use embassy_net_driver_channel as ch;
use embassy_net_driver_channel::driver::HardwareAddress;
use embedded_hal::digital::{InputPin, OutputPin};
use embedded_hal_async::spi::SpiBus;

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
/// * `spi` - SPI bus for communication (implements `SpiBus`)
/// * `cs` - Chip select pin (implements `OutputPin`)
/// * `rst` - Reset pin (implements `OutputPin`)
/// * `int` - INT/BUSY pin for device ready status (implements `InputPin`)
///
/// # Returns
/// A tuple of:
/// * `NetDriver` - Network driver for use with `embassy_net::Stack`
/// * `Control` - Handle for WiFi control operations
/// * `Runner` - Background task runner (must be spawned)
///
/// # Why SpiBus instead of SpiDevice?
/// RW007 Stage 2 requires two SPI transfers in the SAME CS cycle:
/// 1. Transfer header (16 bytes) to get s2m_len (CS stays LOW)
/// 2. Transfer data (s2m_len bytes) based on the response (then release CS)
///
/// This requires manual CS control, which `SpiDevice` doesn't provide.
///
/// # INT Pin Usage
/// The INT pin is used to check if RW007 is ready for communication:
/// - INT HIGH = RW007 is READY
/// - INT LOW  = RW007 is BUSY
///
/// The driver waits for INT to go high before sending SPI commands.
///
/// # Example
/// ```ignore
/// use rw007::{new_async, State};
/// use static_cell::StaticCell;
///
/// static STATE: StaticCell<State> = StaticCell::new();
///
/// let state = STATE.init(State::new());
/// let (device, control, runner) = new_async(state, spi, cs, rst, int);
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
pub fn new<'a, SPI, CS, RST, INT>(
    state: &'a mut State,
    spi: SPI,
    cs: CS,
    rst: RST,
    int: INT,
) -> (NetDriver<'a>, Control<'a>, Runner<'a, SPI, CS, RST, INT>)
where
    SPI: SpiBus,
    CS: OutputPin,
    RST: OutputPin,
    INT: InputPin,
{
    // Create channel with zero MAC (will be set during init)
    let (ch_runner, device) = ch::new(&mut state.ch, HardwareAddress::Ethernet([0; 6]));
    let state_ch = ch_runner.state_runner();

    let runner = Runner::new(ch_runner, state_ch, &state.shared, spi, cs, rst, int);
    let control = Control::new(state_ch, &state.shared);

    (device, control, runner)
}
