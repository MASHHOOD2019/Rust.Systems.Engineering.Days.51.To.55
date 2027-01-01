//! Demo poll cycle: read a meter, decode its floats, write a setpoint,
//! broadcast a stop, and handle an exception - the four shapes a small
//! factory gateway sends all day.

use modbus_rtu_codec::{
    decode_request, decode_response, f32_to_registers, hex, registers_to_f32, ExceptionCode, Frame,
    FC_READ_HOLDING_REGISTERS, FC_READ_INPUT_REGISTERS,
};

fn main() {
    println!("Modbus RTU poll cycle (unit 1 = energy meter, unit 7 = drive)");

    // 1. Poll four input registers: voltage and current as f32 pairs.
    let poll = Frame::ReadRegistersRequest {
        address: 1,
        function: FC_READ_INPUT_REGISTERS,
        start: 0x0000,
        quantity: 4,
    };
    let wire = poll.encode().expect("valid poll request");
    println!("TX read input regs   : {}", hex(&wire));

    // Simulated meter reply: 230.5 V and 12.25 A.
    let mut values = f32_to_registers(230.5).to_vec();
    values.extend_from_slice(&f32_to_registers(12.25));
    let reply = Frame::ReadRegistersResponse {
        address: 1,
        function: FC_READ_INPUT_REGISTERS,
        values,
    }
    .encode()
    .expect("valid reply");
    println!("RX meter reply       : {}", hex(&reply));
    if let Ok(Frame::ReadRegistersResponse { values, .. }) = decode_response(&reply) {
        println!(
            "   decoded           : {:.1} V, {:.2} A, {:.0} W",
            registers_to_f32([values[0], values[1]]),
            registers_to_f32([values[2], values[3]]),
            registers_to_f32([values[0], values[1]]) * registers_to_f32([values[2], values[3]])
        );
    }

    // 2. Write a speed setpoint block to the drive (0x10), check its echo.
    let write = Frame::WriteMultipleRegistersRequest {
        address: 7,
        start: 0x0100,
        values: vec![1450, 1], // 1450 rpm, run enable
    };
    println!(
        "TX write setpoints   : {}",
        hex(&write.encode().expect("valid write"))
    );
    let echo = Frame::WriteMultipleRegistersResponse {
        address: 7,
        start: 0x0100,
        quantity: 2,
    }
    .encode()
    .expect("valid echo");
    println!(
        "RX write echo        : {} -> {:?}",
        hex(&echo),
        decode_response(&echo).expect("echo decodes")
    );

    // 3. Broadcast stop: address 0, write function, nobody replies.
    let stop = Frame::WriteSingleRegister {
        address: 0,
        register: 0x0101,
        value: 0,
    };
    let stop_wire = stop.encode().expect("broadcast write is legal");
    println!(
        "TX broadcast stop    : {} -> {:?}",
        hex(&stop_wire),
        decode_request(&stop_wire).expect("stop decodes")
    );

    // 4. Ask for a register the meter does not have: exception response.
    let bad_poll = Frame::ReadRegistersRequest {
        address: 1,
        function: FC_READ_HOLDING_REGISTERS,
        start: 0x9000,
        quantity: 2,
    };
    println!(
        "TX bad register poll : {}",
        hex(&bad_poll.encode().expect("request itself is well formed"))
    );
    let exception = Frame::Exception {
        address: 1,
        function: FC_READ_HOLDING_REGISTERS,
        code: ExceptionCode::IllegalDataAddress,
    }
    .encode()
    .expect("valid exception");
    println!("RX exception         : {}", hex(&exception));
    if let Ok(Frame::Exception { code, .. }) = decode_response(&exception) {
        println!("   server says       : {code} - fix the register map, do not retry blindly");
    }
}
