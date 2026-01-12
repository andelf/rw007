//! RW007 SPI Protocol definitions
//!
//! Based on RT-Thread rw007 driver protocol.

/// Master magic word 1
pub const MASTER_MAGIC1: u32 = 0x67452301;
/// Master magic word 2
pub const MASTER_MAGIC2: u32 = 0xEFCDAB89;
/// Slave magic word 1
pub const SLAVE_MAGIC1: u32 = 0x98BADCFE;
/// Slave magic word 2
pub const SLAVE_MAGIC2: u32 = 0x10325476;

/// Maximum data length in a single packet
pub const SPI_MAX_DATA_LEN: usize = 1520;
/// TX buffer pool size
pub const SPI_TX_POOL_SIZE: usize = 4;
/// RX buffer pool size
pub const SPI_RX_POOL_SIZE: usize = 4;
/// Slave interrupt timeout in milliseconds
pub const SLAVE_INT_TIMEOUT_MS: u32 = 100;

/// Master ready flag
pub const MASTER_FLAG_MRDY: u8 = 0x01;
/// Slave ready flag
pub const SLAVE_FLAG_SRDY: u8 = 0x01;

/// Phase type constants for SPI transfer
/// Master phase types
pub const MASTER_CMD_PHASE: u8 = 0x01;
pub const MASTER_DATA_PHASE: u8 = 0x02;
/// Slave phase types
pub const SLAVE_CMD_PHASE: u8 = 0x03;
pub const SLAVE_DATA_PHASE: u8 = 0x04;

/// Application data type
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u32)]
pub enum DataType {
    StaEthData = 1,
    ApEthData = 2,
    PromiscEthData = 3,
    Cmd = 4,
    Resp = 5,
    Callback = 6,
    Ble = 7,
}

impl TryFrom<u32> for DataType {
    type Error = u32;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(DataType::StaEthData),
            2 => Ok(DataType::ApEthData),
            3 => Ok(DataType::PromiscEthData),
            4 => Ok(DataType::Cmd),
            5 => Ok(DataType::Resp),
            6 => Ok(DataType::Callback),
            7 => Ok(DataType::Ble),
            v => Err(v),
        }
    }
}

/// SPI Master Request (16 bytes, little-endian)
#[derive(Debug, Clone, Copy, Default)]
#[repr(C, packed)]
pub struct MasterRequest {
    pub reserve1: u8,
    /// flag (4 bits) | type (4 bits)
    pub flag_type: u8,
    pub reserve2: u16,
    pub seq: u16,
    /// Master to slave data length
    pub m2s_len: u16,
    pub magic1: u32,
    pub magic2: u32,
}

impl MasterRequest {
    pub const SIZE: usize = 16;

    /// Create a new CMD phase request
    /// Bit layout of flag_type byte: [type:4][flag:4] (type in high nibble, flag in low nibble)
    pub fn new_cmd(seq: u16, m2s_len: u16, master_ready: bool) -> Self {
        // type goes to high 4 bits, flag goes to low 4 bits
        let mut flag_type = MASTER_CMD_PHASE << 4;
        if master_ready {
            flag_type |= MASTER_FLAG_MRDY;
        }
        Self {
            reserve1: 0,
            flag_type,
            reserve2: 0,
            seq,
            m2s_len,
            magic1: MASTER_MAGIC1,
            magic2: MASTER_MAGIC2,
        }
    }

    /// Create a new DATA phase request
    pub fn new_data(seq: u16, m2s_len: u16, master_ready: bool) -> Self {
        // type goes to high 4 bits, flag goes to low 4 bits
        let mut flag_type = MASTER_DATA_PHASE << 4;
        if master_ready {
            flag_type |= MASTER_FLAG_MRDY;
        }
        Self {
            reserve1: 0,
            flag_type,
            reserve2: 0,
            seq,
            m2s_len,
            magic1: MASTER_MAGIC1,
            magic2: MASTER_MAGIC2,
        }
    }

    /// Get flag (low 4 bits)
    pub fn flag(&self) -> u8 {
        self.flag_type & 0x0F
    }

    /// Get phase type (high 4 bits)
    pub fn phase_type(&self) -> u8 {
        (self.flag_type >> 4) & 0x0F
    }

    pub fn as_bytes(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self as *const Self as *const u8, Self::SIZE) }
    }

    pub fn as_bytes_mut(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self as *mut Self as *mut u8, Self::SIZE) }
    }
}

/// SPI Slave Response (16 bytes, little-endian)
#[derive(Debug, Clone, Copy, Default)]
#[repr(C, packed)]
pub struct SlaveResponse {
    pub reserve1: u8,
    /// flag (4 bits) | type (4 bits)
    pub flag_type: u8,
    /// slave_rx_buf (4 bits) | slave_tx_buf (4 bits)
    pub slave_buf: u8,
    pub reserve2: u8,
    pub seq: u16,
    /// Slave to master data length
    pub s2m_len: u16,
    pub magic1: u32,
    pub magic2: u32,
}

impl SlaveResponse {
    pub const SIZE: usize = 16;

    /// Get magic1 safely (handles unaligned access)
    pub fn get_magic1(&self) -> u32 {
        let bytes = self.as_bytes();
        u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]])
    }

    /// Get magic2 safely (handles unaligned access)
    pub fn get_magic2(&self) -> u32 {
        let bytes = self.as_bytes();
        u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]])
    }

    /// Get seq safely (handles unaligned access)
    pub fn get_seq(&self) -> u16 {
        let bytes = self.as_bytes();
        u16::from_le_bytes([bytes[4], bytes[5]])
    }

    /// Get s2m_len safely (handles unaligned access)
    pub fn get_s2m_len(&self) -> u16 {
        let bytes = self.as_bytes();
        u16::from_le_bytes([bytes[6], bytes[7]])
    }

    /// Get flag (low 4 bits)
    pub fn flag(&self) -> u8 {
        self.flag_type & 0x0F
    }

    /// Get phase type (high 4 bits)
    pub fn phase_type(&self) -> u8 {
        (self.flag_type >> 4) & 0x0F
    }

    /// Get slave_rx_buf (low 4 bits)
    pub fn slave_rx_buf(&self) -> u8 {
        self.slave_buf & 0x0F
    }

    /// Get slave_tx_buf (high 4 bits)
    pub fn slave_tx_buf(&self) -> u8 {
        (self.slave_buf >> 4) & 0x0F
    }

    pub fn is_valid(&self) -> bool {
        self.get_magic1() == SLAVE_MAGIC1 && self.get_magic2() == SLAVE_MAGIC2
    }

    /// Check if this is a CMD phase response (slave_cmd_phase = 0x03)
    pub fn is_cmd_phase(&self) -> bool {
        self.phase_type() == SLAVE_CMD_PHASE
    }

    /// Check if this is a DATA phase response (slave_data_phase = 0x04)
    pub fn is_data_phase(&self) -> bool {
        self.phase_type() == SLAVE_DATA_PHASE
    }

    pub fn is_slave_ready(&self) -> bool {
        (self.flag() & SLAVE_FLAG_SRDY) != 0
    }

    pub fn as_bytes(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self as *const Self as *const u8, Self::SIZE) }
    }

    pub fn as_bytes_mut(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self as *mut Self as *mut u8, Self::SIZE) }
    }
}

/// Data packet header
#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct DataPacketHeader {
    /// Length of data in buffer
    pub data_len: u32,
    /// Application data type (DataType)
    pub data_type: u32,
}

impl DataPacketHeader {
    pub const SIZE: usize = 8;

    pub fn new(data_type: DataType, data_len: usize) -> Self {
        Self {
            data_len: data_len as u32,
            data_type: data_type as u32,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self as *const Self as *const u8, Self::SIZE) }
    }

    pub fn as_bytes_mut(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self as *mut Self as *mut u8, Self::SIZE) }
    }
}

/// Maximum packet size (header + data)
pub const MAX_SPI_PACKET_SIZE: usize = DataPacketHeader::SIZE + SPI_MAX_DATA_LEN;
