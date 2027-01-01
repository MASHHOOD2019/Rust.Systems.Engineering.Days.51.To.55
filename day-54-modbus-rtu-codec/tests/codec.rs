use modbus_rtu_codec::{
    crc16_modbus, decode_request, decode_response, f32_to_registers, registers_to_f32,
    registers_to_u32, u32_to_registers, ExceptionCode, Frame, ModbusError,
    FC_READ_HOLDING_REGISTERS, FC_READ_INPUT_REGISTERS,
};

#[test]
fn crc_check_value_matches_spec() {
    // Published CRC-16/MODBUS check value for ASCII "123456789".
    assert_eq!(crc16_modbus(b"123456789"), 0x4B37);
    assert_eq!(crc16_modbus(&[]), 0xFFFF);
}

#[test]
fn known_read_request_vector() {
    // Widely published example: slave 1, FC03, start 0, quantity 2.
    let frame = Frame::ReadRegistersRequest {
        address: 1,
        function: FC_READ_HOLDING_REGISTERS,
        start: 0,
        quantity: 2,
    };
    assert_eq!(
        frame.encode().unwrap(),
        vec![0x01, 0x03, 0x00, 0x00, 0x00, 0x02, 0xC4, 0x0B]
    );
}

#[test]
fn known_read_ten_registers_vector() {
    let wire = [0x01, 0x03, 0x00, 0x00, 0x00, 0x0A, 0xC5, 0xCD];
    assert_eq!(
        decode_request(&wire).unwrap(),
        Frame::ReadRegistersRequest {
            address: 1,
            function: 0x03,
            start: 0,
            quantity: 10,
        }
    );
}

#[test]
fn known_write_single_vector() {
    // Slave 1, FC06, register 1, value 3.
    let wire = [0x01, 0x06, 0x00, 0x01, 0x00, 0x03, 0x98, 0x0B];
    let frame = Frame::WriteSingleRegister {
        address: 1,
        register: 1,
        value: 3,
    };
    assert_eq!(frame.encode().unwrap(), wire);
    assert_eq!(decode_request(&wire).unwrap(), frame);
    assert_eq!(decode_response(&wire).unwrap(), frame);
}

#[test]
fn known_exception_vector() {
    // Slave 1, FC03 exception, illegal data address.
    let wire = [0x01, 0x83, 0x02, 0xC0, 0xF1];
    assert_eq!(
        decode_response(&wire).unwrap(),
        Frame::Exception {
            address: 1,
            function: 0x03,
            code: ExceptionCode::IllegalDataAddress,
        }
    );
}

#[test]
fn read_response_round_trip_with_float_pair() {
    let mut values = f32_to_registers(230.5).to_vec();
    values.push(0x1234);
    let frame = Frame::ReadRegistersResponse {
        address: 9,
        function: FC_READ_INPUT_REGISTERS,
        values,
    };
    let wire = frame.encode().unwrap();
    assert_eq!(wire[2], 6, "byte count is two per register");
    assert_eq!(decode_response(&wire).unwrap(), frame);
}

#[test]
fn write_multiple_round_trip_both_directions() {
    let request = Frame::WriteMultipleRegistersRequest {
        address: 7,
        start: 0x0100,
        values: vec![1450, 1, 60],
    };
    let wire = request.encode().unwrap();
    assert_eq!(wire[6], 6, "byte count follows quantity");
    assert_eq!(decode_request(&wire).unwrap(), request);

    let response = Frame::WriteMultipleRegistersResponse {
        address: 7,
        start: 0x0100,
        quantity: 3,
    };
    assert_eq!(
        decode_response(&response.encode().unwrap()).unwrap(),
        response
    );
}

#[test]
fn broadcast_write_allowed_broadcast_read_rejected() {
    let stop = Frame::WriteSingleRegister {
        address: 0,
        register: 0x0101,
        value: 0,
    };
    assert!(decode_request(&stop.encode().unwrap()).is_ok());

    let read = Frame::ReadRegistersRequest {
        address: 0,
        function: FC_READ_HOLDING_REGISTERS,
        start: 0,
        quantity: 1,
    };
    assert_eq!(
        read.encode(),
        Err(ModbusError::BroadcastNotAllowed { function: 0x03 })
    );
}

#[test]
fn broadcast_response_rejected() {
    // Hand-seal a broadcast-addressed FC06 echo; a response must name a unit.
    let mut wire = vec![0x00, 0x06, 0x00, 0x01, 0x00, 0x03];
    let crc = crc16_modbus(&wire);
    wire.push((crc & 0xFF) as u8);
    wire.push((crc >> 8) as u8);
    assert_eq!(
        decode_response(&wire),
        Err(ModbusError::BroadcastNotAllowed { function: 0x06 })
    );
}

#[test]
fn reserved_address_rejected() {
    let frame = Frame::WriteSingleRegister {
        address: 248,
        register: 0,
        value: 1,
    };
    assert_eq!(frame.encode(), Err(ModbusError::InvalidAddress(248)));
}

#[test]
fn register_count_limits_enforced() {
    for (quantity, ok) in [(0, false), (1, true), (125, true), (126, false)] {
        let frame = Frame::ReadRegistersRequest {
            address: 1,
            function: FC_READ_HOLDING_REGISTERS,
            start: 0,
            quantity,
        };
        assert_eq!(frame.encode().is_ok(), ok, "read quantity {quantity}");
    }
    let too_many = Frame::WriteMultipleRegistersRequest {
        address: 1,
        start: 0,
        values: vec![0; 124],
    };
    assert_eq!(
        too_many.encode(),
        Err(ModbusError::InvalidRegisterCount {
            count: 124,
            max: 123
        })
    );
    let at_limit = Frame::WriteMultipleRegistersRequest {
        address: 1,
        start: 0,
        values: vec![0; 123],
    };
    assert_eq!(at_limit.encode().unwrap().len(), 255);
}

#[test]
fn address_range_overflow_rejected() {
    let frame = Frame::ReadRegistersRequest {
        address: 1,
        function: FC_READ_HOLDING_REGISTERS,
        start: 0xFFFF,
        quantity: 2,
    };
    assert_eq!(
        frame.encode(),
        Err(ModbusError::AddressOverflow {
            start: 0xFFFF,
            quantity: 2
        })
    );
}

#[test]
fn bad_crc_is_distinct_error() {
    let mut wire = Frame::ReadRegistersRequest {
        address: 1,
        function: FC_READ_HOLDING_REGISTERS,
        start: 0,
        quantity: 2,
    }
    .encode()
    .unwrap();
    wire[3] ^= 0xFF; // line noise flips a payload byte
    match decode_request(&wire) {
        Err(ModbusError::BadCrc { .. }) => {}
        other => panic!("expected BadCrc, got {other:?}"),
    }
}

#[test]
fn truncated_frame_is_distinct_error() {
    assert_eq!(
        decode_request(&[0x01, 0x03, 0x00]),
        Err(ModbusError::Truncated {
            expected_at_least: 5,
            got: 3
        })
    );
    // Valid CRC but too short for the declared FC03 request shape.
    let mut wire = vec![0x01, 0x03, 0x00, 0x00];
    let crc = crc16_modbus(&wire);
    wire.push((crc & 0xFF) as u8);
    wire.push((crc >> 8) as u8);
    match decode_request(&wire) {
        Err(ModbusError::Truncated { .. }) => {}
        other => panic!("expected Truncated, got {other:?}"),
    }
}

#[test]
fn frame_too_long_rejected_before_crc() {
    let wire = vec![0x01u8; 257];
    assert_eq!(
        decode_response(&wire),
        Err(ModbusError::FrameTooLong { len: 257 })
    );
}

#[test]
fn byte_count_mismatch_rejected() {
    // FC03 response declaring 4 data bytes but carrying 2.
    let mut wire = vec![0x01, 0x03, 0x04, 0x00, 0x2A];
    let crc = crc16_modbus(&wire);
    wire.push((crc & 0xFF) as u8);
    wire.push((crc >> 8) as u8);
    assert_eq!(
        decode_response(&wire),
        Err(ModbusError::InvalidByteCount {
            declared: 4,
            actual: 2
        })
    );
    // Odd byte count can never be whole registers.
    let mut wire = vec![0x01, 0x03, 0x03, 0x00, 0x2A, 0x00];
    let crc = crc16_modbus(&wire);
    wire.push((crc & 0xFF) as u8);
    wire.push((crc >> 8) as u8);
    assert!(matches!(
        decode_response(&wire),
        Err(ModbusError::InvalidByteCount { .. })
    ));
}

#[test]
fn write_multiple_byte_count_mismatch_rejected() {
    // Quantity 2 but byte count says 2 and only one value follows.
    let mut wire = vec![0x07, 0x10, 0x01, 0x00, 0x00, 0x02, 0x02, 0x05, 0xAA];
    let crc = crc16_modbus(&wire);
    wire.push((crc & 0xFF) as u8);
    wire.push((crc >> 8) as u8);
    assert!(matches!(
        decode_request(&wire),
        Err(ModbusError::InvalidByteCount { .. })
    ));
}

#[test]
fn unsupported_function_rejected() {
    let mut wire = vec![0x01, 0x01, 0x00, 0x00, 0x00, 0x08]; // FC01 coils: not in scope
    let crc = crc16_modbus(&wire);
    wire.push((crc & 0xFF) as u8);
    wire.push((crc >> 8) as u8);
    assert_eq!(
        decode_request(&wire),
        Err(ModbusError::UnsupportedFunction(0x01))
    );
}

#[test]
fn exception_codes_round_trip_and_reject_undefined() {
    for code in [
        ExceptionCode::IllegalFunction,
        ExceptionCode::IllegalDataAddress,
        ExceptionCode::IllegalDataValue,
        ExceptionCode::ServerDeviceFailure,
        ExceptionCode::Acknowledge,
        ExceptionCode::ServerDeviceBusy,
        ExceptionCode::MemoryParityError,
        ExceptionCode::GatewayPathUnavailable,
        ExceptionCode::GatewayTargetFailedToRespond,
    ] {
        assert_eq!(ExceptionCode::from_u8(code.to_u8()).unwrap(), code);
    }
    assert_eq!(
        ExceptionCode::from_u8(0x07),
        Err(ModbusError::InvalidExceptionCode(0x07))
    );
}

#[test]
fn register_value_helpers_big_endian_word_order() {
    assert_eq!(registers_to_u32([0x1234, 0x5678]), 0x1234_5678);
    assert_eq!(u32_to_registers(0xDEAD_BEEF), [0xDEAD, 0xBEEF]);
    assert_eq!(registers_to_f32(f32_to_registers(-12.5)), -12.5);
    assert_eq!(f32_to_registers(1.0), [0x3F80, 0x0000]);
}

#[test]
fn error_display_is_actionable() {
    let msg = ModbusError::BadCrc {
        expected: 0x0BC4,
        actual: 0x0000,
    }
    .to_string();
    assert!(msg.contains("CRC mismatch"));
    // ModbusError works with std::error::Error consumers.
    let boxed: Box<dyn std::error::Error> = Box::new(ModbusError::InvalidAddress(255));
    assert!(boxed.to_string().contains("255"));
}
