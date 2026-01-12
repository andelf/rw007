//! Error types for RW007 driver

/// RW007 driver error
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error<SpiError> {
    /// SPI communication error
    Spi(SpiError),
    /// Invalid magic word in response
    InvalidMagic,
    /// Invalid phase type in response
    InvalidPhase,
    /// Sequence number mismatch
    SeqMismatch,
    /// Timeout waiting for slave interrupt
    Timeout,
    /// Buffer too small
    BufferTooSmall,
    /// Data too large
    DataTooLarge,
    /// Device not ready
    NotReady,
    /// Command execution failed
    CommandFailed,
    /// Invalid response from device
    InvalidResponse,
    /// WiFi connection failed
    ConnectionFailed,
    /// WiFi scan failed
    ScanFailed,
}

impl<E> From<E> for Error<E> {
    fn from(e: E) -> Self {
        Error::Spi(e)
    }
}
