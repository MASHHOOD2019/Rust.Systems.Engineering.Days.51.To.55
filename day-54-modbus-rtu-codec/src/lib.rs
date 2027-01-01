//! Strict Modbus RTU frame codec for factory and safety-style equipment.
//!
//! Scope: function codes 0x03 (read holding registers), 0x04 (read input
//! registers), 0x06 (write single register) and 0x10 (write multiple
//! registers), plus exception responses. No external crates, no I/O: this
//! crate only turns typed frames into wire bytes and back, so the serial
//! transport (timing, retries, RS-485 direction control) stays with the
//! caller and every byte-level rule is unit-testable.
//!
//! Wire rules enforced here, per the Modbus application protocol and serial
//! line specifications:
//! - unit address 1..=247; 0 is broadcast and is legal only for write
//!   requests, which by definition get no reply;
//! - an RTU application data unit is at most 256 bytes;
//! - read quantity 1..=125 registers, write-multiple quantity 1..=123,
//!   limits that fall out of the 253-byte PDU ceiling;
//! - byte-count fields must agree exactly with the payload that follows;
//! - CRC-16/Modbus (reflected polynomial 0xA001, init 0xFFFF) is appended
//!   low byte first and verified before any field is trusted.

use std::fmt;

/// Largest legal RTU frame (address + PDU + CRC).
pub const MAX_FRAME_LEN: usize = 256;
/// Largest legal unit (slave) address; 248..=255 are reserved.
pub const MAX_UNIT_ADDRESS: u8 = 247;
/// Broadcast address: write requests only, never answered.
pub const BROADCAST_ADDRESS: u8 = 0;
/// Maximum registers in one 0x03/0x04 read.
pub const MAX_READ_REGISTERS: u16 = 125;
/// Maximum registers in one 0x10 write.
pub const MAX_WRITE_REGISTERS: u16 = 123;

pub const FC_READ_HOLDING_REGISTERS: u8 = 0x03;
pub const FC_READ_INPUT_REGISTERS: u8 = 0x04;
pub const FC_WRITE_SINGLE_REGISTER: u8 = 0x06;
pub const FC_WRITE_MULTIPLE_REGISTERS: u8 = 0x10;

/// Everything that can be wrong with a frame, kept distinct so a caller can
/// tell "line noise, retry" (bad CRC, truncation) apart from "programming
/// error, fix the request" (bad count, reserved address).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModbusError {
    /// Fewer bytes than the smallest legal frame of this shape.
    Truncated {
        expected_at_least: usize,
        got: usize,
    },
    /// Frame exceeds the 256-byte RTU ceiling.
    FrameTooLong { len: usize },
    /// CRC mismatch: expected is computed, actual is what arrived.
    BadCrc { expected: u16, actual: u16 },
    /// Address in the reserved range 248..=255.
    InvalidAddress(u8),
    /// Broadcast (0) used where a reply is required, or in a response.
    BroadcastNotAllowed { function: u8 },
    /// Function code this codec does not implement.
    UnsupportedFunction(u8),
    /// Register quantity outside the per-function spec limit.
    InvalidRegisterCount { count: u16, max: u16 },
    /// Byte-count field disagrees with the payload length.
    InvalidByteCount { declared: usize, actual: usize },
    /// Fixed-size frame arrived with the wrong total length.
    LengthMismatch { expected: usize, got: usize },
    /// start + quantity runs past the 16-bit register space.
    AddressOverflow { start: u16, quantity: u16 },
    /// Exception response carried a code the spec does not define.
    InvalidExceptionCode(u8),
}

impl fmt::Display for ModbusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated {
                expected_at_least,
                got,
            } => write!(
                f,
                "truncated frame: need at least {expected_at_least} bytes, got {got}"
            ),
            Self::FrameTooLong { len } => {
                write!(
                    f,
                    "frame of {len} bytes exceeds {MAX_FRAME_LEN}-byte RTU limit"
                )
            }
            Self::BadCrc { expected, actual } => write!(
                f,
                "CRC mismatch: computed 0x{expected:04X}, frame carries 0x{actual:04X}"
            ),
            Self::InvalidAddress(a) => {
                write!(
                    f,
                    "unit address {a} is reserved (legal: 0 broadcast, 1..=247)"
                )
            }
            Self::BroadcastNotAllowed { function } => write!(
                f,
                "broadcast address 0 is not allowed for function 0x{function:02X} here"
            ),
            Self::UnsupportedFunction(fc) => {
                write!(
                    f,
                    "function code 0x{fc:02X} is not implemented by this codec"
                )
            }
            Self::InvalidRegisterCount { count, max } => {
                write!(f, "register count {count} outside legal range 1..={max}")
            }
            Self::InvalidByteCount { declared, actual } => write!(
                f,
                "byte count declares {declared} payload bytes but frame carries {actual}"
            ),
            Self::LengthMismatch { expected, got } => {
                write!(f, "frame length {got} does not match expected {expected}")
            }
            Self::AddressOverflow { start, quantity } => write!(
                f,
                "register range start {start} + quantity {quantity} overflows 16-bit space"
            ),
            Self::InvalidExceptionCode(c) => {
                write!(f, "exception code 0x{c:02X} is not defined by the spec")
            }
        }
    }
}

impl std::error::Error for ModbusError {}

/// Exception codes a server may return (function code with 0x80 set).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionCode {
    IllegalFunction,
    IllegalDataAddress,
    IllegalDataValue,
    ServerDeviceFailure,
    Acknowledge,
    ServerDeviceBusy,
    MemoryParityError,
    GatewayPathUnavailable,
    GatewayTargetFailedToRespond,
}

impl ExceptionCode {
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::IllegalFunction => 0x01,
            Self::IllegalDataAddress => 0x02,
            Self::IllegalDataValue => 0x03,
            Self::ServerDeviceFailure => 0x04,
            Self::Acknowledge => 0x05,
            Self::ServerDeviceBusy => 0x06,
            Self::MemoryParityError => 0x08,
            Self::GatewayPathUnavailable => 0x0A,
            Self::GatewayTargetFailedToRespond => 0x0B,
        }
    }

    /// # Errors
    /// Returns [`ModbusError::InvalidExceptionCode`] for undefined codes.
    pub fn from_u8(code: u8) -> Result<Self, ModbusError> {
        Ok(match code {
            0x01 => Self::IllegalFunction,
            0x02 => Self::IllegalDataAddress,
            0x03 => Self::IllegalDataValue,
            0x04 => Self::ServerDeviceFailure,
            0x05 => Self::Acknowledge,
            0x06 => Self::ServerDeviceBusy,
            0x08 => Self::MemoryParityError,
            0x0A => Self::GatewayPathUnavailable,
            0x0B => Self::GatewayTargetFailedToRespond,
            other => return Err(ModbusError::InvalidExceptionCode(other)),
        })
    }
}

impl fmt::Display for ExceptionCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::IllegalFunction => "illegal function",
            Self::IllegalDataAddress => "illegal data address",
            Self::IllegalDataValue => "illegal data value",
            Self::ServerDeviceFailure => "server device failure",
            Self::Acknowledge => "acknowledge",
            Self::ServerDeviceBusy => "server device busy",
            Self::MemoryParityError => "memory parity error",
            Self::GatewayPathUnavailable => "gateway path unavailable",
            Self::GatewayTargetFailedToRespond => "gateway target failed to respond",
        };
        write!(f, "{name} (0x{:02X})", self.to_u8())
    }
}

/// A decoded frame. Requests and responses are separate variants because
/// 0x10 means different byte layouts in each direction; callers decode with
/// [`decode_request`] or [`decode_response`] so there is never a guess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    ReadRegistersRequest {
        address: u8,
        function: u8, // 0x03 or 0x04
        start: u16,
        quantity: u16,
    },
    ReadRegistersResponse {
        address: u8,
        function: u8, // 0x03 or 0x04
        values: Vec<u16>,
    },
    /// 0x06 request and response are byte-identical echoes.
    WriteSingleRegister {
        address: u8,
        register: u16,
        value: u16,
    },
    WriteMultipleRegistersRequest {
        address: u8,
        start: u16,
        values: Vec<u16>,
    },
    WriteMultipleRegistersResponse {
        address: u8,
        start: u16,
        quantity: u16,
    },
    Exception {
        address: u8,
        /// Original function code, without the 0x80 exception bit.
        function: u8,
        code: ExceptionCode,
    },
}

/// CRC-16/Modbus: reflected polynomial 0xA001, initial value 0xFFFF, no final
/// XOR. The check value for the ASCII string "123456789" is 0x4B37.
#[must_use]
pub fn crc16_modbus(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= u16::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

fn check_address(address: u8, function: u8, broadcast_ok: bool) -> Result<(), ModbusError> {
    if address > MAX_UNIT_ADDRESS {
        return Err(ModbusError::InvalidAddress(address));
    }
    if address == BROADCAST_ADDRESS && !broadcast_ok {
        return Err(ModbusError::BroadcastNotAllowed { function });
    }
    Ok(())
}

fn check_range(start: u16, quantity: u16, max: u16) -> Result<(), ModbusError> {
    if quantity == 0 || quantity > max {
        return Err(ModbusError::InvalidRegisterCount {
            count: quantity,
            max,
        });
    }
    if u32::from(start) + u32::from(quantity) > 0x1_0000 {
        return Err(ModbusError::AddressOverflow { start, quantity });
    }
    Ok(())
}

fn seal(mut frame: Vec<u8>) -> Vec<u8> {
    let crc = crc16_modbus(&frame);
    frame.push((crc & 0xFF) as u8); // low byte first on the wire
    frame.push((crc >> 8) as u8);
    frame
}

impl Frame {
    /// Encode to wire bytes including CRC.
    ///
    /// # Errors
    /// Returns a [`ModbusError`] if any field violates the spec limits
    /// (reserved/broadcast address misuse, register count, range overflow).
    pub fn encode(&self) -> Result<Vec<u8>, ModbusError> {
        let frame = match self {
            Self::ReadRegistersRequest {
                address,
                function,
                start,
                quantity,
            } => {
                if !matches!(
                    *function,
                    FC_READ_HOLDING_REGISTERS | FC_READ_INPUT_REGISTERS
                ) {
                    return Err(ModbusError::UnsupportedFunction(*function));
                }
                check_address(*address, *function, false)?;
                check_range(*start, *quantity, MAX_READ_REGISTERS)?;
                let mut v = vec![*address, *function];
                v.extend_from_slice(&start.to_be_bytes());
                v.extend_from_slice(&quantity.to_be_bytes());
                v
            }
            Self::ReadRegistersResponse {
                address,
                function,
                values,
            } => {
                if !matches!(
                    *function,
                    FC_READ_HOLDING_REGISTERS | FC_READ_INPUT_REGISTERS
                ) {
                    return Err(ModbusError::UnsupportedFunction(*function));
                }
                check_address(*address, *function, false)?;
                let count = u16::try_from(values.len()).unwrap_or(u16::MAX);
                check_range(0, count, MAX_READ_REGISTERS)?;
                // count checked above: at most 125 registers, so byte count fits u8.
                #[allow(clippy::cast_possible_truncation)]
                let byte_count = (values.len() * 2) as u8;
                let mut v = vec![*address, *function, byte_count];
                for value in values {
                    v.extend_from_slice(&value.to_be_bytes());
                }
                v
            }
            Self::WriteSingleRegister {
                address,
                register,
                value,
            } => {
                check_address(*address, FC_WRITE_SINGLE_REGISTER, true)?;
                let mut v = vec![*address, FC_WRITE_SINGLE_REGISTER];
                v.extend_from_slice(&register.to_be_bytes());
                v.extend_from_slice(&value.to_be_bytes());
                v
            }
            Self::WriteMultipleRegistersRequest {
                address,
                start,
                values,
            } => {
                check_address(*address, FC_WRITE_MULTIPLE_REGISTERS, true)?;
                let count = u16::try_from(values.len()).unwrap_or(u16::MAX);
                check_range(*start, count, MAX_WRITE_REGISTERS)?;
                let mut v = vec![*address, FC_WRITE_MULTIPLE_REGISTERS];
                v.extend_from_slice(&start.to_be_bytes());
                v.extend_from_slice(&count.to_be_bytes());
                // count checked above: at most 123 registers, so byte count fits u8.
                #[allow(clippy::cast_possible_truncation)]
                v.push((values.len() * 2) as u8);
                for value in values {
                    v.extend_from_slice(&value.to_be_bytes());
                }
                v
            }
            Self::WriteMultipleRegistersResponse {
                address,
                start,
                quantity,
            } => {
                check_address(*address, FC_WRITE_MULTIPLE_REGISTERS, false)?;
                check_range(*start, *quantity, MAX_WRITE_REGISTERS)?;
                let mut v = vec![*address, FC_WRITE_MULTIPLE_REGISTERS];
                v.extend_from_slice(&start.to_be_bytes());
                v.extend_from_slice(&quantity.to_be_bytes());
                v
            }
            Self::Exception {
                address,
                function,
                code,
            } => {
                check_address(*address, *function, false)?;
                if !is_supported(*function) {
                    return Err(ModbusError::UnsupportedFunction(*function));
                }
                vec![*address, function | 0x80, code.to_u8()]
            }
        };
        Ok(seal(frame))
    }
}

const fn is_supported(function: u8) -> bool {
    matches!(
        function,
        FC_READ_HOLDING_REGISTERS
            | FC_READ_INPUT_REGISTERS
            | FC_WRITE_SINGLE_REGISTER
            | FC_WRITE_MULTIPLE_REGISTERS
    )
}

/// Shared front door for both decoders: size ceiling, minimum size, CRC.
/// Nothing inside the frame is trusted until the CRC passes, mirroring how a
/// real server silently drops a bad-CRC frame instead of answering it.
fn verified_payload(bytes: &[u8]) -> Result<&[u8], ModbusError> {
    if bytes.len() > MAX_FRAME_LEN {
        return Err(ModbusError::FrameTooLong { len: bytes.len() });
    }
    // Smallest legal frame is an exception response: address, function|0x80,
    // code, CRC low, CRC high.
    if bytes.len() < 5 {
        return Err(ModbusError::Truncated {
            expected_at_least: 5,
            got: bytes.len(),
        });
    }
    let (payload, crc_bytes) = bytes.split_at(bytes.len() - 2);
    let actual = u16::from(crc_bytes[0]) | (u16::from(crc_bytes[1]) << 8);
    let expected = crc16_modbus(payload);
    if actual != expected {
        return Err(ModbusError::BadCrc { expected, actual });
    }
    Ok(payload)
}

fn be_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

fn expect_len(payload: &[u8], expected_payload: usize) -> Result<(), ModbusError> {
    if payload.len() < expected_payload {
        return Err(ModbusError::Truncated {
            expected_at_least: expected_payload + 2,
            got: payload.len() + 2,
        });
    }
    if payload.len() != expected_payload {
        return Err(ModbusError::LengthMismatch {
            expected: expected_payload + 2,
            got: payload.len() + 2,
        });
    }
    Ok(())
}

/// Decode a client-to-server request frame.
///
/// # Errors
/// Distinct [`ModbusError`] variants for truncation, bad CRC, reserved or
/// broadcast misuse, unsupported function, illegal counts and byte-count
/// disagreement.
pub fn decode_request(bytes: &[u8]) -> Result<Frame, ModbusError> {
    let p = verified_payload(bytes)?;
    let (address, function) = (p[0], p[1]);
    match function {
        FC_READ_HOLDING_REGISTERS | FC_READ_INPUT_REGISTERS => {
            expect_len(p, 6)?;
            check_address(address, function, false)?;
            let (start, quantity) = (be_u16(p, 2), be_u16(p, 4));
            check_range(start, quantity, MAX_READ_REGISTERS)?;
            Ok(Frame::ReadRegistersRequest {
                address,
                function,
                start,
                quantity,
            })
        }
        FC_WRITE_SINGLE_REGISTER => {
            expect_len(p, 6)?;
            check_address(address, function, true)?;
            Ok(Frame::WriteSingleRegister {
                address,
                register: be_u16(p, 2),
                value: be_u16(p, 4),
            })
        }
        FC_WRITE_MULTIPLE_REGISTERS => {
            // Header is address, function, start(2), quantity(2), byte count.
            if p.len() < 7 {
                return Err(ModbusError::Truncated {
                    expected_at_least: 9,
                    got: bytes.len(),
                });
            }
            check_address(address, function, true)?;
            let (start, quantity) = (be_u16(p, 2), be_u16(p, 4));
            check_range(start, quantity, MAX_WRITE_REGISTERS)?;
            let declared = usize::from(p[6]);
            let actual = p.len() - 7;
            if declared != actual || declared != usize::from(quantity) * 2 {
                return Err(ModbusError::InvalidByteCount { declared, actual });
            }
            let values = p[7..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect();
            Ok(Frame::WriteMultipleRegistersRequest {
                address,
                start,
                values,
            })
        }
        other => Err(ModbusError::UnsupportedFunction(other)),
    }
}

/// Decode a server-to-client response frame, including exception responses.
///
/// # Errors
/// Same contract as [`decode_request`]; broadcast addresses are rejected in
/// every response because a broadcast write is never answered.
pub fn decode_response(bytes: &[u8]) -> Result<Frame, ModbusError> {
    let p = verified_payload(bytes)?;
    let (address, function) = (p[0], p[1]);
    if function & 0x80 != 0 {
        let base = function & 0x7F;
        if !is_supported(base) {
            return Err(ModbusError::UnsupportedFunction(function));
        }
        expect_len(p, 3)?;
        check_address(address, base, false)?;
        return Ok(Frame::Exception {
            address,
            function: base,
            code: ExceptionCode::from_u8(p[2])?,
        });
    }
    match function {
        FC_READ_HOLDING_REGISTERS | FC_READ_INPUT_REGISTERS => {
            if p.len() < 3 {
                return Err(ModbusError::Truncated {
                    expected_at_least: 7,
                    got: bytes.len(),
                });
            }
            check_address(address, function, false)?;
            let declared = usize::from(p[2]);
            let actual = p.len() - 3;
            // Byte count must be even, non-zero, within the 125-register
            // ceiling, and exactly the payload that follows it.
            if declared != actual || declared % 2 != 0 || declared == 0 {
                return Err(ModbusError::InvalidByteCount { declared, actual });
            }
            check_range(0, u16::from(p[2]) / 2, MAX_READ_REGISTERS)?;
            let values = p[3..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect();
            Ok(Frame::ReadRegistersResponse {
                address,
                function,
                values,
            })
        }
        FC_WRITE_SINGLE_REGISTER => {
            expect_len(p, 6)?;
            check_address(address, function, false)?;
            Ok(Frame::WriteSingleRegister {
                address,
                register: be_u16(p, 2),
                value: be_u16(p, 4),
            })
        }
        FC_WRITE_MULTIPLE_REGISTERS => {
            expect_len(p, 6)?;
            check_address(address, function, false)?;
            let (start, quantity) = (be_u16(p, 2), be_u16(p, 4));
            check_range(start, quantity, MAX_WRITE_REGISTERS)?;
            Ok(Frame::WriteMultipleRegistersResponse {
                address,
                start,
                quantity,
            })
        }
        other => Err(ModbusError::UnsupportedFunction(other)),
    }
}

/// Combine two registers into a u32, big-endian word order (high word in the
/// first register), the layout most meters and drives document.
#[must_use]
pub const fn registers_to_u32(pair: [u16; 2]) -> u32 {
    ((pair[0] as u32) << 16) | pair[1] as u32
}

/// Split a u32 into two registers, big-endian word order.
#[must_use]
pub const fn u32_to_registers(value: u32) -> [u16; 2] {
    // Truncation is the point: each register holds exactly one 16-bit half.
    #[allow(clippy::cast_possible_truncation)]
    [(value >> 16) as u16, value as u16]
}

/// Combine two registers into an f32 (IEEE 754), big-endian word order.
/// Typical for energy-meter voltage/current/power values.
#[must_use]
pub fn registers_to_f32(pair: [u16; 2]) -> f32 {
    f32::from_bits(registers_to_u32(pair))
}

/// Split an f32 into two registers, big-endian word order.
#[must_use]
pub fn f32_to_registers(value: f32) -> [u16; 2] {
    u32_to_registers(value.to_bits())
}

/// Format bytes as spaced uppercase hex, the way protocol analysers show them.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}
