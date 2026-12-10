// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Tests of ORICP over the RP2350's I2C block, in Normal mode.  See
//! `plugins/system/usb/I2C-PROTOCOL.md`.
//!
//! The shim models the I2C block as a slave sees it, and a scenario plays the
//! host: it puts bytes into the receive FIFO, raises read requests and stops,
//! and calls the plugin's interrupt handler while the interrupt is asserted.
//! Where the plugin leaves the FIFO full or a read unanswered, which is the
//! block holding SCL low, the scenario runs the plugin's main loop until it
//! moves.
//!
//! The picoboot(x) device's commands are run by a stand-in for the picobootx
//! core, which reads a command from the I2C transport, moves its data and sets
//! its status.  What is tested is the transport and the register map.
//!
//! The plugin turns I2C on where exactly two image select pins are reserved
//! and their GPIOs are an SDA and SCL pair.  Every scenario but the first
//! skips itself elsewhere.

use std::sync::atomic::{AtomicBool, Ordering};

use onerom_fw_emulator::{Emulator, OraResult, ffi};
use onerom_metadata::onerom_irq_t as Irq;
use onerom_plugin_tester::run::Outcome;

use crate::device::Device;
use crate::ffi as shim;
use crate::{Ctx, Scenario};

const ADDRESS: u32 = 0x4F;

const PTR_RBCP: u8 = 0x00;
const PTR_PB_CMD: u8 = 0xE0;
const PTR_PB_DATA: u8 = 0xE1;
const PTR_PB_STATUS: u8 = 0xE2;
const PTR_PB_RESET: u8 = 0xE3;
const PTR_IDENTITY: u8 = 0xF0;

const PICOBOOT_MAGIC: u32 = 0x431f_d10b;
const PB_STATUS_UNKNOWN_ERROR: u32 = 8;
const PB_STATUS_INVALID_STATE: u32 = 9;

const RBCP_COMPLETE: u8 = 0x01;
const RBCP_PENDING: u8 = 0xFE;
const RBCP_STATUS_OK: u8 = 0x01;
const RBCP_FAILED: u8 = 0xFE;

const IC_CON: u32 = 0x00;
const IC_SAR: u32 = 0x08;
const IC_ENABLE: u32 = 0x6C;
const IC_SDA_HOLD: u32 = 0x7C;

/// Main loop passes a scenario allows the plugin to hold SCL low for.
const MAX_HOLD_PASSES: u32 = 64;

/// Interrupt handler calls allowed before the interrupt must drop.
const MAX_IRQ_CALLS: u32 = 64;

/// The I2C pins the reserved image select pins make, as (block, SDA, SCL), or
/// the reason there are none.
fn expected_pins(emu: &Emulator) -> Result<(u8, u8, u8), String> {
    let (_, reserved) =
        emu.get_metadata_uint(ffi::ora_metadata_key_t_ORA_METADATA_KEY_RESERVED_SEL_PINS);
    let reserved = reserved.unwrap_or(0);
    let mut gpios = Vec::new();
    for pin in 0..8u32 {
        if reserved & (1 << pin) == 0 {
            continue;
        }
        let (_, gpio) =
            emu.get_metadata_uint_at(ffi::ora_metadata_key_t_ORA_METADATA_KEY_GPIO_SEL, pin);
        gpios.push(gpio.unwrap_or(0xFF) as u8);
    }
    if gpios.len() != 2 || gpios.contains(&0xFF) {
        return Err(format!(
            "the config reserves image select pins {reserved:#04x}, not two"
        ));
    }
    let (sda, scl) = if gpios[0] & 1 == 0 {
        (gpios[0], gpios[1])
    } else {
        (gpios[1], gpios[0])
    };
    let block = (sda >> 1) & 1;
    if sda & 1 != 0 || scl & 1 == 0 || (scl >> 1) & 1 != block {
        return Err(format!(
            "GPIOs {} and {} aren't an I2C SDA and SCL pair",
            gpios[0], gpios[1]
        ));
    }
    Ok((block, sda, scl))
}

/// The host's side of the bus.
struct Bus<'d, 'a> {
    dev: &'d mut Device<'a>,
    irq: u8,
}

impl<'d, 'a> Bus<'d, 'a> {
    fn new(dev: &'d mut Device<'a>) -> Result<Result<Self, Outcome>, String> {
        if let Err(why) = expected_pins(dev.emulator()) {
            return Ok(Err(Outcome::Skip(why)));
        }
        let block = unsafe { shim::usb_host_test_i2c_block() };
        if block < 0 {
            return Err("I2C is off with two reserved image select pins".into());
        }
        let irq = if block == 0 {
            Irq::IRQ_I2C0_IRQ.0
        } else {
            Irq::IRQ_I2C1_IRQ.0
        };
        Ok(Ok(Bus { dev, irq }))
    }

    /// Call the interrupt handler while the interrupt is asserted.
    fn service(&mut self) -> Result<(), String> {
        for _ in 0..MAX_IRQ_CALLS {
            if !unsafe { shim::usb_host_test_i2c_irq_pending() } {
                return Ok(());
            }
            unsafe { shim::usb_host_test_header_irq(self.irq) };
        }
        Err("the I2C interrupt stayed asserted".into())
    }

    /// One byte into the receive FIFO, running the main loop while the plugin
    /// holds SCL low.  Returns the main loop passes it was held for.
    fn push(&mut self, byte: u8, first: bool) -> Result<u32, String> {
        let mut passes = 0;
        while !unsafe { shim::usb_host_test_i2c_push(byte, first) } {
            if passes == MAX_HOLD_PASSES {
                return Err(format!(
                    "SCL held for {passes} main loop passes with the receive FIFO full"
                ));
            }
            self.dev.step()?;
            self.service()?;
            passes += 1;
        }
        Ok(passes)
    }

    /// A register pointer and data, without the stop.  The interrupt is
    /// served after each byte, or only when the FIFO is full.
    fn write_bytes(&mut self, ptr: u8, data: &[u8], serve_each: bool) -> Result<u32, String> {
        let mut passes = self.push(ptr, true)?;
        if serve_each {
            self.service()?;
        }
        for &b in data {
            passes += self.push(b, false)?;
            if serve_each {
                self.service()?;
            }
        }
        self.service()?;
        Ok(passes)
    }

    fn stop(&mut self) -> Result<(), String> {
        unsafe { shim::usb_host_test_i2c_stop() };
        self.service()
    }

    /// A write transaction.  Returns the main loop passes SCL was held for.
    fn write(&mut self, ptr: u8, data: &[u8]) -> Result<u32, String> {
        let passes = self.write_bytes(ptr, data, true)?;
        self.stop()?;
        Ok(passes)
    }

    /// The next byte of a read, running the main loop while the plugin holds
    /// SCL low.
    fn read_byte(&mut self) -> Result<u8, String> {
        unsafe { shim::usb_host_test_i2c_read_request() };
        self.service()?;
        for _ in 0..MAX_HOLD_PASSES {
            let byte = unsafe { shim::usb_host_test_i2c_take_tx() };
            if byte >= 0 {
                if unsafe { shim::usb_host_test_i2c_read_request_pending() } {
                    return Err("the plugin sent a byte without clearing the read request".into());
                }
                return Ok(byte as u8);
            }
            self.dev.step()?;
            self.service()?;
        }
        Err(format!(
            "SCL held for {MAX_HOLD_PASSES} main loop passes waiting for a read byte"
        ))
    }

    /// A read from the last register pointer written.
    fn read_on(&mut self, n: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.read_byte()?);
        }
        self.stop()?;
        Ok(out)
    }

    /// A register pointer, a repeated start and a read.
    fn read(&mut self, ptr: u8, n: usize) -> Result<Vec<u8>, String> {
        self.push(ptr, true)?;
        self.service()?;
        self.read_on(n)
    }

    fn header(&mut self) -> Result<Vec<u8>, String> {
        self.read(PTR_RBCP, 8)
    }

    fn pb_status(&mut self) -> Result<PbStatus, String> {
        let b = self.read(PTR_PB_STATUS, 16)?;
        Ok(PbStatus {
            token: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            code: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            cmd_id: b[8],
            in_progress: b[9],
        })
    }
}

#[derive(Debug, PartialEq)]
struct PbStatus {
    token: u32,
    code: u32,
    cmd_id: u8,
    in_progress: u8,
}

/// A 32-byte command packet.
fn pb_cmd(token: u32, cmd_id: u8, transfer_len: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(32);
    p.extend_from_slice(&PICOBOOT_MAGIC.to_le_bytes());
    p.extend_from_slice(&token.to_le_bytes());
    p.push(cmd_id);
    p.push(8);
    p.extend_from_slice(&[0, 0]);
    p.extend_from_slice(&transfer_len.to_le_bytes());
    p.extend_from_slice(&[0u8; 16]);
    p
}

fn pb_commands() -> u32 {
    unsafe { shim::usb_host_test_pb_i2c_commands() }
}

fn pb_resets() -> u32 {
    unsafe { shim::usb_host_test_pb_i2c_resets() }
}

fn pb_aborts() -> u32 {
    unsafe { shim::usb_host_test_pb_i2c_aborts() }
}

fn in_bytes(from: u32, n: u32) -> Vec<u8> {
    (from..from + n)
        .map(|i| unsafe { shim::usb_host_test_pb_in_byte(i) })
        .collect()
}

fn out_data() -> Vec<u8> {
    let mut buf = vec![0u8; 1024];
    let n = unsafe { shim::usb_host_test_pb_i2c_take_out(buf.as_mut_ptr(), buf.len() as u32) };
    buf.truncate(n as usize);
    buf
}

fn expect<T: PartialEq + std::fmt::Debug>(what: &str, got: T, want: T) -> Result<(), String> {
    if got != want {
        return Err(format!("{what} is {got:?}, want {want:?}"));
    }
    Ok(())
}

macro_rules! bus {
    ($dev:expr) => {
        match Bus::new($dev)? {
            Ok(bus) => bus,
            Err(outcome) => return Ok(outcome),
        }
    };
}

// ---------------------------------------------------------------------------
// Set up
// ---------------------------------------------------------------------------

fn on_with_two_reserved_sel_pins(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let block = unsafe { shim::usb_host_test_i2c_block() };
    let present = unsafe { shim::usb_host_test_pb_i2c_present() };
    let (want_block, sda, scl) = match expected_pins(dev.emulator()) {
        Ok(pins) => pins,
        Err(_) => {
            expect("the I2C block set up", block, -1)?;
            expect("whether a picobootx I2C instance started", present, false)?;
            return Ok(Outcome::Pass);
        }
    };
    expect("the I2C block set up", block, i32::from(want_block))?;
    expect("whether a picobootx I2C instance started", present, true)?;

    let reset_bit = 1u32 << (4 + want_block);
    if unsafe { shim::usb_host_test_resets_cleared() } & reset_bit == 0 {
        return Err(format!("I2C{want_block} wasn't taken out of reset"));
    }
    for gpio in [sda, scl] {
        expect(
            &format!("GPIO {gpio}'s function"),
            unsafe { shim::usb_host_test_gpio_ctrl(gpio) } & 0x1F,
            3,
        )?;
        let pad = unsafe { shim::usb_host_test_gpio_pad(gpio) };
        // IE set, OD, ISO and both pulls clear.
        expect(
            &format!("GPIO {gpio}'s pad IE, OD, ISO and pulls"),
            pad & 0x1CC,
            0x40,
        )?;
    }
    expect(
        "IC_SAR",
        unsafe { shim::usb_host_test_i2c_reg(IC_SAR) },
        ADDRESS,
    )?;
    expect(
        "IC_ENABLE",
        unsafe { shim::usb_host_test_i2c_reg(IC_ENABLE) },
        1,
    )?;
    let sysclk_mhz = dev.emulator().sysclk_mhz();
    expect(
        "IC_SDA_HOLD",
        unsafe { shim::usb_host_test_i2c_reg(IC_SDA_HOLD) },
        (sysclk_mhz * 300 / 1000) + 1,
    )?;
    // Master mode and slave disable both clear.
    expect(
        "IC_CON's MASTER_MODE and IC_SLAVE_DISABLE",
        unsafe { shim::usb_host_test_i2c_reg(IC_CON) } & 0x41,
        0,
    )?;
    let irq = if want_block == 0 {
        Irq::IRQ_I2C0_IRQ.0
    } else {
        Irq::IRQ_I2C1_IRQ.0
    };
    let last = unsafe { shim::usb_host_test_last_irq_enabled() };
    expect(
        "the last interrupt enabled, and its result",
        last,
        u32::from(irq) | (1 << 8),
    )?;
    Ok(Outcome::Pass)
}

// ---------------------------------------------------------------------------
// Identity block
// ---------------------------------------------------------------------------

fn identity_block(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    let id = bus.read(PTR_IDENTITY, 16)?;
    expect("the magic", &id[0..4], b"ORIC".as_slice())?;
    expect("the version", &id[4..7], [0u8, 1, 0].as_slice())?;
    expect("the flags", id[7], 0x02)?;
    expect("region_size", u16::from_le_bytes([id[8], id[9]]), 64)?;
    expect("idle_timeout", id[10], 0)?;
    expect("the reserved bytes", &id[11..16], [0u8; 5].as_slice())?;

    let tail = bus.read(PTR_IDENTITY + 4, 16)?;
    expect("a read from 0xF4", &tail[0..12], &id[4..16])?;
    expect(
        "the bytes past the block",
        &tail[12..16],
        [0u8; 4].as_slice(),
    )?;
    Ok(Outcome::Pass)
}

// ---------------------------------------------------------------------------
// RBCP device
// ---------------------------------------------------------------------------

fn rbcp_header_at_start(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    expect(
        "the header",
        bus.header()?,
        vec![0, 0, 0, 0, RBCP_COMPLETE, RBCP_STATUS_OK, 0, 0],
    )?;
    Ok(Outcome::Pass)
}

fn rbcp_nop(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write(PTR_RBCP, &[0x00, 0x00])?;
    let hdr = bus.header()?;
    expect("the token after the frame", (hdr[2], hdr[3]), (1, 0))?;
    expect("the last command", (hdr[0], hdr[1]), (0x00, 0x00))?;
    expect("progress before the main loop runs", hdr[4], RBCP_PENDING)?;

    bus.dev.step()?;
    let hdr = bus.header()?;
    expect("progress", hdr[4], RBCP_COMPLETE)?;
    expect("the response", hdr[5], RBCP_STATUS_OK)?;
    Ok(Outcome::Pass)
}

fn rbcp_commands_not_run_fail(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    // GET_DEVICE_TYPE, ENTER_CMD_RESP, NOP with an argument byte it doesn't
    // have, RBCP_RESET with one, and a command in the reset group.
    let frames: [&[u8]; 5] = [
        &[0x01, 0x04],
        &[0x00, 0x01],
        &[0x00, 0x00, 0x05],
        &[0xAA, 0xAA, 0x01],
        &[0xAA, 0x00],
    ];
    for (n, frame) in frames.into_iter().enumerate() {
        bus.write(PTR_RBCP, frame)?;
        bus.dev.step()?;
        let hdr = bus.header()?;
        expect("the token", hdr[2], n as u8 + 1)?;
        expect("the last command", (hdr[0], hdr[1]), (frame[0], frame[1]))?;
        expect("progress", hdr[4], RBCP_COMPLETE)?;
        expect(
            &format!("the response to {frame:02x?}"),
            hdr[5],
            RBCP_FAILED,
        )?;
    }
    Ok(Outcome::Pass)
}

fn rbcp_frame_discarded_while_processing(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write(PTR_RBCP, &[0x00, 0x00])?;
    bus.write(PTR_RBCP, &[0x01, 0x04])?;
    bus.write(PTR_RBCP, &[0xAA, 0xAA])?;
    bus.dev.step()?;
    let hdr = bus.header()?;
    expect("the token", hdr[2], 1)?;
    expect("the last command", (hdr[0], hdr[1]), (0x00, 0x00))?;
    expect("the response", hdr[5], RBCP_STATUS_OK)?;
    Ok(Outcome::Pass)
}

fn rbcp_reset_leaves_the_header(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write(PTR_RBCP, &[0x01, 0x04])?;
    bus.dev.step()?;
    let before = bus.header()?;
    bus.write(PTR_RBCP, &[0xAA, 0xAA])?;
    bus.dev.step()?;
    expect("the header after RBCP_RESET", bus.header()?, before)?;
    Ok(Outcome::Pass)
}

fn rbcp_writes_that_arent_frames(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    let before = bus.header()?;
    bus.write(PTR_RBCP, &[0x00])?;
    bus.write(0x05, &[0x00, 0x00])?;
    bus.write(0xDF, &[0x00, 0x00])?;
    bus.dev.step()?;
    expect("the header", bus.header()?, before)?;
    Ok(Outcome::Pass)
}

fn rbcp_region_reads(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write(PTR_RBCP, &[0x00, 0x00])?;
    bus.dev.step()?;
    expect(
        "a read from 0x02",
        bus.read(0x02, 4)?,
        vec![1, 0, RBCP_COMPLETE, RBCP_STATUS_OK],
    )?;
    expect("the data section", bus.read(0x08, 56)?, vec![0u8; 56])?;
    expect("a read past the region", bus.read(0x3C, 8)?, vec![0u8; 8])?;
    expect("a read from 0xDF", bus.read(0xDF, 2)?, vec![0u8; 2])?;
    // A read without a pointer write starts at the pointer last written.
    bus.read(0x02, 1)?;
    expect("a read from the last pointer", bus.read_on(2)?, vec![1, 0])?;
    Ok(Outcome::Pass)
}

/// Bytes of two transactions in the receive FIFO before the interrupt is
/// served.  The second pointer ends the first write.
fn transactions_queued_in_the_fifo(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write_bytes(PTR_RBCP, &[0x00, 0x00], false)?;
    unsafe { shim::usb_host_test_i2c_stop() };
    bus.push(PTR_RBCP, true)?;
    bus.service()?;
    let hdr = bus.read_on(8)?;
    expect("the token", hdr[2], 1)?;
    expect("progress", hdr[4], RBCP_PENDING)?;
    Ok(Outcome::Pass)
}

// ---------------------------------------------------------------------------
// picoboot(x) device
// ---------------------------------------------------------------------------

fn pb_status_zero_at_start(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    expect(
        "the command status",
        bus.read(PTR_PB_STATUS, 16)?,
        vec![0u8; 16],
    )?;
    expect(
        "a read past the status",
        bus.read(PTR_PB_STATUS, 20)?,
        vec![0u8; 20],
    )?;
    Ok(Outcome::Pass)
}

fn pb_in_data(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    const LEN: u32 = 150;
    bus.write(PTR_PB_CMD, &pb_cmd(0x1234, 0x84, LEN))?;

    // Read straight away, so the first byte waits for the command to run.
    let mut data = Vec::new();
    let mut chunk = 7usize;
    while data.len() < LEN as usize {
        let n = chunk.min(LEN as usize - data.len());
        data.extend(bus.read(PTR_PB_DATA, n)?);
        chunk += 13;
    }
    expect("the IN data", data, in_bytes(0, LEN))?;

    bus.dev.step()?;
    let st = bus.pb_status()?;
    expect(
        "the command status",
        st,
        PbStatus {
            token: 0x1234,
            code: 0,
            cmd_id: 0x84,
            in_progress: 0,
        },
    )?;
    expect(
        "a read past the data",
        bus.read(PTR_PB_DATA, 4)?,
        vec![0u8; 4],
    )?;
    Ok(Outcome::Pass)
}

fn pb_out_data(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    const LEN: usize = 300;
    let data: Vec<u8> = (0..LEN).map(|i| (i as u8) ^ 0x5A).collect();
    bus.write(PTR_PB_CMD, &pb_cmd(7, 0x05, LEN as u32))?;
    for part in data.chunks(50) {
        bus.write(PTR_PB_DATA, part)?;
    }
    bus.write(PTR_PB_DATA, &[0xEE; 5])?;
    bus.dev.step_n(4)?;

    expect("the OUT data", out_data(), data)?;
    let st = bus.pb_status()?;
    expect("the token", st.token, 7)?;
    expect("bInProgress", st.in_progress, 0)?;
    expect("dStatusCode", st.code, 0)?;
    Ok(Outcome::Pass)
}

/// OUT data written faster than the main loop reads it, with the interrupt
/// served only when the FIFO is full.  SCL is held, and nothing is lost.
fn pb_out_data_holds_scl(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    const LEN: usize = 200;
    let data: Vec<u8> = (0..LEN).map(|i| (i * 3) as u8).collect();
    bus.write(PTR_PB_CMD, &pb_cmd(8, 0x05, LEN as u32))?;
    let held = bus.write_bytes(PTR_PB_DATA, &data, false)?;
    bus.stop()?;
    bus.dev.step_n(4)?;
    if held == 0 {
        return Err("SCL wasn't held with the buffer and the FIFO full".into());
    }
    expect("the OUT data", out_data(), data)?;
    Ok(Outcome::Pass)
}

fn pb_no_data_command(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write(PTR_PB_CMD, &pb_cmd(0xCAFE, 0x01, 0))?;
    bus.dev.step()?;
    let st = bus.pb_status()?;
    expect("the token", st.token, 0xCAFE)?;
    expect("bInProgress", st.in_progress, 0)?;
    expect("commands read", pb_commands(), 1)?;
    expect("data at 0xE1", bus.read(PTR_PB_DATA, 2)?, vec![0u8; 2])?;
    Ok(Outcome::Pass)
}

fn pb_packet_must_be_32_bytes(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    let mut long = pb_cmd(1, 0x01, 0);
    long.push(0);
    bus.write(PTR_PB_CMD, &pb_cmd(1, 0x01, 0)[..31])?;
    bus.write(PTR_PB_CMD, &long)?;
    bus.dev.step_n(2)?;
    expect("commands read", pb_commands(), 0)?;
    bus.write(PTR_PB_CMD, &pb_cmd(2, 0x01, 0))?;
    bus.dev.step()?;
    expect("commands read", pb_commands(), 1)?;
    Ok(Outcome::Pass)
}

fn pb_packet_discarded_in_progress(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    // One before the first is read, and one during its IN data.
    bus.write(PTR_PB_CMD, &pb_cmd(1, 0x84, 4))?;
    bus.write(PTR_PB_CMD, &pb_cmd(2, 0x01, 0))?;
    bus.dev.step()?;
    bus.write(PTR_PB_CMD, &pb_cmd(3, 0x01, 0))?;
    bus.dev.step_n(2)?;
    expect("commands read", pb_commands(), 1)?;
    expect("the token", bus.pb_status()?.token, 1)?;
    expect("the IN data", bus.read(PTR_PB_DATA, 4)?, in_bytes(0, 4))?;
    Ok(Outcome::Pass)
}

/// A reset, then a command packet before the main loop has run.  The packet is
/// the next command.
fn pb_reset_then_command(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write(PTR_PB_CMD, &pb_cmd(1, 0x84, 64))?;
    bus.dev.step()?;
    expect("bInProgress", bus.pb_status()?.in_progress, 1)?;

    bus.write(PTR_PB_RESET, &[])?;
    bus.write(PTR_PB_CMD, &pb_cmd(2, 0x84, 8))?;
    bus.dev.step()?;
    expect("resets", pb_resets(), 1)?;
    expect("commands read", pb_commands(), 2)?;
    expect("the IN data", bus.read(PTR_PB_DATA, 8)?, in_bytes(0, 8))?;
    bus.dev.step()?;
    let st = bus.pb_status()?;
    expect("the token", st.token, 2)?;
    expect("bInProgress", st.in_progress, 0)?;
    Ok(Outcome::Pass)
}

fn pb_idle_abort(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write(PTR_PB_CMD, &pb_cmd(1, 0x05, 16))?;
    bus.dev.step()?;
    bus.dev.advance_ms(999);
    bus.dev.step()?;
    expect("aborts before a second", pb_aborts(), 0)?;

    // A transaction restarts the wait.
    bus.write(PTR_PB_DATA, &[0; 4])?;
    bus.dev.step()?;
    bus.dev.advance_ms(999);
    bus.dev.step()?;
    expect("aborts a second after the last transaction", pb_aborts(), 0)?;

    bus.dev.advance_ms(1);
    bus.dev.step()?;
    expect("aborts", pb_aborts(), 1)?;
    expect("resets", pb_resets(), 0)?;
    let st = bus.pb_status()?;
    expect("bInProgress", st.in_progress, 0)?;
    expect("the token", st.token, 1)?;
    expect("dStatusCode", st.code, PB_STATUS_UNKNOWN_ERROR)?;

    // Nothing waits on the host now, so no further abort follows.
    bus.dev.advance_ms(5000);
    bus.dev.step()?;
    expect("aborts", pb_aborts(), 1)?;

    // The next command is taken without a reset.
    bus.write(PTR_PB_CMD, &pb_cmd(2, 0x84, 8))?;
    bus.dev.step()?;
    expect("commands read", pb_commands(), 2)?;
    expect("the IN data", bus.read(PTR_PB_DATA, 8)?, in_bytes(0, 8))?;
    Ok(Outcome::Pass)
}

/// A command that fails has no data, so a read at 0xE1 returns zero rather
/// than waiting.
fn pb_failed_command_has_no_data(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    unsafe { shim::usb_host_test_pb_set_busy_elsewhere(1) };
    bus.write(PTR_PB_CMD, &pb_cmd(3, 0x84, 8))?;
    bus.dev.step()?;
    let st = bus.pb_status()?;
    expect("dStatusCode", st.code, PB_STATUS_INVALID_STATE)?;
    expect("bInProgress", st.in_progress, 0)?;
    expect("data at 0xE1", bus.read(PTR_PB_DATA, 8)?, vec![0u8; 8])?;
    unsafe { shim::usb_host_test_pb_set_busy_elsewhere(0) };
    Ok(Outcome::Pass)
}

fn pb_other_pointers(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    for ptr in [PTR_PB_CMD, 0xE4, 0xEF] {
        expect(
            &format!("a read at {ptr:#04x}"),
            bus.read(ptr, 4)?,
            vec![0u8; 4],
        )?;
    }
    bus.write(0xE4, &pb_cmd(1, 0x01, 0))?;
    bus.write(PTR_PB_STATUS, &pb_cmd(1, 0x01, 0))?;
    bus.write(PTR_PB_DATA, &[1, 2, 3])?;
    bus.dev.step_n(2)?;
    expect("commands read", pb_commands(), 0)?;
    Ok(Outcome::Pass)
}

/// Two picoboot(x) commands and an RBCP command interleaved.  The two devices
/// have separate state.
fn devices_are_separate(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write(PTR_PB_CMD, &pb_cmd(9, 0x84, 4))?;
    bus.write(PTR_RBCP, &[0x00, 0x00])?;
    expect("the IN data", bus.read(PTR_PB_DATA, 4)?, in_bytes(0, 4))?;
    bus.dev.step()?;
    expect("the RBCP response", bus.header()?[5], RBCP_STATUS_OK)?;
    expect("the picoboot(x) token", bus.pb_status()?.token, 9)?;
    Ok(Outcome::Pass)
}

// ---------------------------------------------------------------------------
// When I2C stays off
// ---------------------------------------------------------------------------

/// I2C is off, and no picobootx I2C instance started.
fn expect_off() -> Result<(), String> {
    expect(
        "the I2C block set up",
        unsafe { shim::usb_host_test_i2c_block() },
        -1,
    )?;
    expect(
        "whether a picobootx I2C instance started",
        unsafe { shim::usb_host_test_pb_i2c_present() },
        false,
    )
}

fn reserve(pins: i32) {
    unsafe { shim::usb_host_test_set_reserved_sel_pins(pins) };
}

/// Set when a scenario's `before_start` found nothing on this board to test.
static NOTHING_TO_TEST: AtomicBool = AtomicBool::new(false);

fn i2c_is_off(_dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    if NOTHING_TO_TEST.swap(false, Ordering::Relaxed) {
        return Ok(Outcome::Skip(
            "this board has no such pair of image select pins".into(),
        ));
    }
    expect_off()?;
    Ok(Outcome::Pass)
}

/// I2C is off, where it would be on with the config's reservation.
fn i2c_is_off_where_it_would_be_on(dev: &mut Device, ctx: &Ctx) -> Result<Outcome, String> {
    if let Err(why) = expected_pins(dev.emulator()) {
        return Ok(Outcome::Skip(why));
    }
    i2c_is_off(dev, ctx)
}

fn reserve_one(_emu: &Emulator) {
    reserve(0x01);
}

fn reserve_three(_emu: &Emulator) {
    reserve(0x07);
}

// No board has a seventh image select pin.
fn reserve_one_the_board_lacks(_emu: &Emulator) {
    reserve(0x41);
}

// The image select pin table has seven entries.
fn reserve_one_past_the_table(_emu: &Emulator) {
    reserve(0x81);
}

fn reserve_none(_emu: &Emulator) {
    reserve(0);
}

/// Reserve the first two image select pins whose GPIOs `pick` accepts, as
/// (even, odd) where one of each is found.
fn reserve_pair(emu: &Emulator, pick: fn(u8, u8) -> bool) {
    let gpio = |pin: u32| {
        emu.get_metadata_uint_at(ffi::ora_metadata_key_t_ORA_METADATA_KEY_GPIO_SEL, pin)
            .1
            .map(|g| g as u8)
            .filter(|&g| g != 0xFF)
    };
    for a in 0..7u32 {
        for b in (a + 1)..7u32 {
            if let (Some(ga), Some(gb)) = (gpio(a), gpio(b))
                && pick(ga, gb)
            {
                reserve((1 << a) | (1 << b));
                return;
            }
        }
    }
    reserve(0);
    NOTHING_TO_TEST.store(true, Ordering::Relaxed);
}

fn reserve_two_even(emu: &Emulator) {
    reserve_pair(emu, |a, b| a & 1 == 0 && b & 1 == 0);
}

fn reserve_two_odd(emu: &Emulator) {
    reserve_pair(emu, |a, b| a & 1 == 1 && b & 1 == 1);
}

fn reserve_two_blocks(emu: &Emulator) {
    reserve_pair(emu, |a, b| a & 1 != b & 1 && (a >> 1) & 1 != (b >> 1) & 1);
}

fn withhold(id: u32) {
    let ids = [id];
    // SAFETY: the shim copies the identifiers before returning.
    unsafe {
        onerom_plugin_tester::ffi::ora_host_test_withhold_api(ids.as_ptr(), ids.len() as u32)
    };
}

fn withhold_alloc_mem(_emu: &Emulator) {
    withhold(ffi::api_id_t_ORA_ID_ALLOC_MEM);
}

fn withhold_claim_hw(_emu: &Emulator) {
    withhold(ffi::api_id_t_ORA_ID_CLAIM_HW);
}

fn withhold_claim_gpio(_emu: &Emulator) {
    withhold(ffi::api_id_t_ORA_ID_CLAIM_GPIO);
}

fn withhold_set_irq_enabled(_emu: &Emulator) {
    withhold(ffi::api_id_t_ORA_ID_SET_IRQ_ENABLED);
}

fn withhold_set_plugin_context(_emu: &Emulator) {
    withhold(ffi::api_id_t_ORA_ID_SET_PLUGIN_CONTEXT);
}

fn withhold_get_metadata_uint(_emu: &Emulator) {
    withhold(ffi::api_id_t_ORA_ID_GET_METADATA_UINT);
}

fn withhold_get_metadata_uint_at(_emu: &Emulator) {
    withhold(ffi::api_id_t_ORA_ID_GET_METADATA_UINT_AT);
}

fn withhold_get_sysclk_mhz(_emu: &Emulator) {
    withhold(ffi::api_id_t_ORA_ID_GET_SYSCLK_MHZ);
}

const USER: ffi::ora_plugin_type_t = ffi::ora_plugin_type_t_ORA_PLUGIN_TYPE_USER;
const SYSTEM: ffi::ora_plugin_type_t = ffi::ora_plugin_type_t_ORA_PLUGIN_TYPE_SYSTEM;

/// Claim something the plugin's I2C needs for the user plugin first.
fn claim_first(emu: &Emulator, claim: fn(&Emulator, (u8, u8, u8)) -> OraResult) {
    let Ok(pins) = expected_pins(emu) else {
        return;
    };
    emu.set_calling_plugin(USER);
    let r = claim(emu, pins);
    emu.set_calling_plugin(SYSTEM);
    assert_eq!(r, OraResult::Ok, "the user plugin's claim failed");
}

fn claim_i2c_block(emu: &Emulator) {
    claim_first(emu, |emu, (block, _, _)| {
        emu.claim_hw(ffi::ora_hw_t_ORA_HW_I2C, u32::from(block), 0)
            .0
    });
}

fn claim_i2c_irq(emu: &Emulator) {
    claim_first(emu, |emu, (block, _, _)| {
        emu.claim_hw(
            ffi::ora_hw_t_ORA_HW_IRQ,
            u32::from(Irq::IRQ_I2C0_IRQ.0 + block),
            0,
        )
        .0
    });
}

fn claim_sda(emu: &Emulator) {
    claim_first(emu, |emu, (_, sda, _)| emu.claim_gpio(u32::from(sda), 0));
}

fn claim_scl(emu: &Emulator) {
    claim_first(emu, |emu, (_, _, scl)| emu.claim_gpio(u32::from(scl), 0));
}

/// Allocate all the memory the pool has.
fn exhaust_memory(emu: &Emulator) {
    for bytes in [256u32, 4] {
        loop {
            let req = ffi::ora_alloc_request_t {
                size: core::mem::size_of::<ffi::ora_alloc_request_t>() as u8,
                reserved: [0],
                max_access_cycles: 2,
                accept: ffi::ORA_MEM_ACCEPT_ALIGNED_ONLY
                    | ffi::ORA_MEM_ACCEPT_NO_EXEC
                    | ffi::ORA_MEM_ACCEPT_SLOWER,
                bytes,
            };
            if emu.alloc_mem(&req).0 != OraResult::Ok {
                break;
            }
        }
    }
}

/// The interrupt handler does nothing for an I2C interrupt while I2C is off.
fn an_interrupt_with_i2c_off(_dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    for irq in [Irq::IRQ_I2C0_IRQ.0, Irq::IRQ_I2C1_IRQ.0] {
        unsafe { shim::usb_host_test_header_irq(irq) };
    }
    expect_off()?;
    Ok(Outcome::Pass)
}

fn fail_irq_enabled(emu: &Emulator) {
    if let Ok((block, _, _)) = expected_pins(emu) {
        unsafe { shim::usb_host_test_fail_irq_enabled(Irq::IRQ_I2C0_IRQ.0 + block) };
    }
}

/// Where the interrupt can't be enabled, I2C is set up and the failure is
/// the last interrupt call.
fn the_interrupt_fails_to_enable(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let Ok((block, _, _)) = expected_pins(dev.emulator()) else {
        return Ok(Outcome::Skip("I2C is off with this config".into()));
    };
    expect(
        "the I2C block set up",
        unsafe { shim::usb_host_test_i2c_block() },
        i32::from(block),
    )?;
    let irq = u32::from(Irq::IRQ_I2C0_IRQ.0 + block);
    let invalid = ffi::ora_result_t_ORA_RESULT_INVALID_ARG as u32;
    let last = unsafe { shim::usb_host_test_last_irq_enabled() };
    expect(
        "the last interrupt call, and its result",
        last,
        irq | (1 << 8) | (invalid << 16),
    )?;
    Ok(Outcome::Pass)
}

/// Without the firmware's clock speed, the SDA hold assumes 150MHz.
fn sda_hold_without_the_clock_speed(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    if let Err(why) = expected_pins(dev.emulator()) {
        return Ok(Outcome::Skip(why));
    }
    expect(
        "IC_SDA_HOLD",
        unsafe { shim::usb_host_test_i2c_reg(IC_SDA_HOLD) },
        46,
    )?;
    Ok(Outcome::Pass)
}

// ---------------------------------------------------------------------------
// The interrupt and the I2C block
// ---------------------------------------------------------------------------

/// An interrupt pending when the main loop masked the I2C interrupts reaches
/// the handler while picobootx runs.  The handler leaves the I2C block alone
/// and the main loop serves it after.
fn an_interrupt_while_masked(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    unsafe { shim::usb_host_test_pb_i2c_irq_in_task(bus.irq) };
    if !unsafe { shim::usb_host_test_i2c_push(PTR_IDENTITY, true) } {
        return Err("the receive FIFO is full".into());
    }
    bus.dev.step()?;
    let (mut before, mut after, mut mask) = (0u8, 0u8, 0u32);
    let raised = unsafe {
        shim::usb_host_test_pb_i2c_irq_in_task_result(&mut before, &mut after, &mut mask)
    };
    expect("whether the interrupt was raised", raised, true)?;
    expect(
        "the receive FIFO's level, before and after",
        (before, after),
        (1, 1),
    )?;
    expect("IC_INTR_MASK after the interrupt", mask, 0)?;
    expect(
        "the identity block's magic",
        bus.read_on(4)?,
        b"ORIC".to_vec(),
    )?;
    Ok(Outcome::Pass)
}

fn a_transmit_abort_is_cleared(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    unsafe { shim::usb_host_test_i2c_tx_abort() };
    bus.service()?;
    expect(
        "whether the abort is still raised",
        unsafe { shim::usb_host_test_i2c_tx_abort_pending() },
        false,
    )?;
    expect(
        "the identity block's magic",
        bus.read(PTR_IDENTITY, 4)?,
        b"ORIC".to_vec(),
    )?;
    Ok(Outcome::Pass)
}

/// A read whose pointer is in the receive FIFO behind OUT data that has no
/// room waits for the OUT data to go.
fn a_read_waits_behind_out_data(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    const LEN: usize = 200;
    const SERVED: usize = 60;
    const FIRST: usize = 70;
    let data: Vec<u8> = (0..LEN).map(|i| (i as u8).wrapping_mul(5)).collect();
    bus.write(PTR_PB_CMD, &pb_cmd(0x55, 0x05, LEN as u32))?;
    bus.dev.step()?;

    // 60 bytes into the buffer, then 10, a stop and the next pointer into the
    // FIFO at once.  The buffer has room for 4 of them.
    bus.write_bytes(PTR_PB_DATA, &data[..SERVED], true)?;
    for &b in &data[SERVED..FIRST] {
        bus.push(b, false)?;
    }
    unsafe { shim::usb_host_test_i2c_stop() };
    bus.push(PTR_PB_STATUS, true)?;
    let st = bus.read_on(16)?;
    let st = PbStatus {
        token: u32::from_le_bytes([st[0], st[1], st[2], st[3]]),
        code: u32::from_le_bytes([st[4], st[5], st[6], st[7]]),
        cmd_id: st[8],
        in_progress: st[9],
    };
    expect("the token", st.token, 0x55)?;
    expect("bInProgress", st.in_progress, 1)?;

    bus.write(PTR_PB_DATA, &data[FIRST..])?;
    bus.dev.step_n(4)?;
    expect("the OUT data", out_data(), data)?;
    Ok(Outcome::Pass)
}

/// A long read at 0x00 is the region, then zeros.
fn a_long_read(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    let got = bus.read(PTR_RBCP, 300)?;
    let mut want = vec![0u8; 300];
    want[4] = RBCP_COMPLETE;
    want[5] = RBCP_STATUS_OK;
    expect("a 300-byte read at 0x00", got, want)?;
    Ok(Outcome::Pass)
}

// ---------------------------------------------------------------------------
// RBCP device, beyond the single frame
// ---------------------------------------------------------------------------

fn rbcp_token_lsb_wraps(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    for _ in 0..257 {
        bus.write(PTR_RBCP, &[0x00, 0x00])?;
        bus.dev.step()?;
    }
    let hdr = bus.header()?;
    expect("the token", (hdr[2], hdr[3]), (1, 1))?;
    expect("the response", hdr[5], RBCP_STATUS_OK)?;
    Ok(Outcome::Pass)
}

/// A frame of 300 argument bytes, past what the device counts, fails.
fn rbcp_long_frame_fails(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    let mut frame = vec![0u8; 302];
    frame[0] = 0x00;
    frame[1] = 0x00;
    bus.write(PTR_RBCP, &frame)?;
    bus.dev.step()?;
    let hdr = bus.header()?;
    expect("the token", hdr[2], 1)?;
    expect("the response", hdr[5], RBCP_FAILED)?;
    Ok(Outcome::Pass)
}

// ---------------------------------------------------------------------------
// picoboot(x) transport
// ---------------------------------------------------------------------------

/// A command packet written over two main loop passes isn't read, or
/// discarded, before its stop.
fn pb_command_split_across_passes(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    let cmd = pb_cmd(0x77, 0x01, 0);
    bus.write_bytes(PTR_PB_CMD, &cmd[..20], true)?;
    bus.dev.step()?;
    for &b in &cmd[20..] {
        bus.push(b, false)?;
        bus.service()?;
    }
    bus.stop()?;
    bus.dev.step()?;
    expect("commands read", pb_commands(), 1)?;
    expect("the token", bus.pb_status()?.token, 0x77)?;
    Ok(Outcome::Pass)
}

/// An IN command read from the transport, with no phase set after it, is a
/// state picobootx doesn't leave.  A read at 0xE1 then returns zeros rather
/// than holding SCL low.
fn pb_in_read_without_a_phase(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write(PTR_PB_CMD, &pb_cmd(0x66, 0x84, 8))?;
    let mut buf = [0u8; 32];
    let n = unsafe { shim::usb_host_test_pb_i2c_rx_read(buf.as_mut_ptr(), buf.len() as u32) };
    expect("bytes read", n, 32)?;
    expect("data at 0xE1", bus.read(PTR_PB_DATA, 4)?, vec![0u8; 4])?;
    expect("commands read by picobootx", pb_commands(), 0)?;
    Ok(Outcome::Pass)
}

/// The command status read straight after a command packet is the packet's,
/// in progress, before the main loop has run.
fn pb_status_follows_the_packet_at_once(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write(PTR_PB_CMD, &pb_cmd(0x1111, 0x01, 0))?;
    bus.dev.step()?;
    expect(
        "bInProgress after the first command",
        bus.pb_status()?.in_progress,
        0,
    )?;

    bus.write(PTR_PB_CMD, &pb_cmd(0x2222, 0x84, 8))?;
    let want = PbStatus {
        token: 0x2222,
        code: 0,
        cmd_id: 0x84,
        in_progress: 1,
    };
    expect(
        "the command status before the main loop runs",
        bus.pb_status()?,
        want,
    )?;
    expect("commands read by picobootx", pb_commands(), 1)?;
    bus.dev.step()?;
    let want = PbStatus {
        token: 0x2222,
        code: 0,
        cmd_id: 0x84,
        in_progress: 1,
    };
    expect(
        "the command status once picobootx has it",
        bus.pb_status()?,
        want,
    )?;
    expect("the IN data", bus.read(PTR_PB_DATA, 8)?, in_bytes(0, 8))?;
    Ok(Outcome::Pass)
}

/// A FLASH_ERASE of several blocks erases one block each main loop pass.
/// Between blocks the command status reads at once as in progress, and the
/// main loop's USB work goes on: a terminal opened beforehand receives the
/// banner during the erase.
fn pb_erase_serves_i2c_and_usb_between_blocks(
    dev: &mut Device,
    _ctx: &Ctx,
) -> Result<Outcome, String> {
    const BLOCKS: u32 = 8;
    let mut bus = bus!(dev);
    bus.dev.set_dtr(true);
    bus.dev.step()?;
    bus.dev.advance_ms(250);

    let mut cmd = pb_cmd(0xE5E5, 0x03, 0);
    cmd[16..20].copy_from_slice(&0x1010_0000u32.to_le_bytes());
    cmd[20..24].copy_from_slice(&(BLOCKS * 0x1_0000).to_le_bytes());
    bus.write(PTR_PB_CMD, &cmd)?;

    let mut cdc = String::new();
    let mut in_progress_reads = 0;
    for _ in 0..(BLOCKS + 4) {
        bus.dev.step()?;
        let done = unsafe { shim::usb_host_test_pb_i2c_erase_blocks_done() };
        let st = bus.pb_status()?;
        expect(
            "blocks erased during a status read",
            unsafe { shim::usb_host_test_pb_i2c_erase_blocks_done() },
            done,
        )?;
        expect("the token", st.token, 0xE5E5)?;
        if st.in_progress == 0 {
            break;
        }
        in_progress_reads += 1;
        cdc.push_str(&bus.dev.take_cdc_text());
    }
    expect(
        "blocks erased",
        unsafe { shim::usb_host_test_pb_i2c_erase_blocks_done() },
        BLOCKS,
    )?;
    expect("status reads while erasing", in_progress_reads, BLOCKS)?;
    if cdc.is_empty() {
        return Err("the terminal received nothing during the erase".into());
    }
    Ok(Outcome::Pass)
}

/// A read of more than there is returns what there is.
fn pb_rx_read_returns_what_there_is(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    let cmd = pb_cmd(0x88, 0x01, 0);
    bus.write(PTR_PB_CMD, &cmd)?;
    expect(
        "bytes available",
        unsafe { shim::usb_host_test_pb_i2c_rx_available() },
        32,
    )?;
    let mut buf = [0u8; 40];
    let n = unsafe { shim::usb_host_test_pb_i2c_rx_read(buf.as_mut_ptr(), buf.len() as u32) };
    expect("bytes read", n, 32)?;
    expect("the command packet", &buf[..32], cmd.as_slice())?;
    Ok(Outcome::Pass)
}

/// During IN data nothing is available to read, and a write past the room
/// there is writes nothing.
fn pb_tx_write_fills_only_its_room(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let mut bus = bus!(dev);
    bus.write(PTR_PB_CMD, &pb_cmd(0x99, 0x84, 100))?;
    bus.dev.step_n(2)?;
    expect(
        "bytes available",
        unsafe { shim::usb_host_test_pb_i2c_rx_available() },
        0,
    )?;
    let extra = [0xEEu8; 10];
    let n = unsafe { shim::usb_host_test_pb_i2c_tx_write(extra.as_ptr(), extra.len() as u32) };
    expect("bytes written to a full buffer", n, 0)?;
    expect("the IN data", bus.read(PTR_PB_DATA, 100)?, in_bytes(0, 100))?;
    Ok(Outcome::Pass)
}

pub static SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "i2c.on_with_two_reserved_sel_pins",
        about: "I2C is on, with the pins and the block set up, exactly where two reserved image select pins make an SDA and SCL pair",
        run: on_with_two_reserved_sel_pins,
        before_start: None,
    },
    Scenario {
        name: "i2c.identity_block",
        about: "the identity block reads at 0xF0 and from an offset, with zeros past it",
        run: identity_block,
        before_start: None,
    },
    Scenario {
        name: "i2c.rbcp_header_at_start",
        about: "the RBCP header starts at token 0, complete and status-OK",
        run: rbcp_header_at_start,
        before_start: None,
    },
    Scenario {
        name: "i2c.rbcp_nop",
        about: "a NOP frame sets the header pending at once and completes it OK",
        run: rbcp_nop,
        before_start: None,
    },
    Scenario {
        name: "i2c.rbcp_commands_not_run_fail",
        about: "a command the device doesn't run, and a frame with the wrong argument count, complete as failed",
        run: rbcp_commands_not_run_fail,
        before_start: None,
    },
    Scenario {
        name: "i2c.rbcp_frame_discarded_while_processing",
        about: "frames, RBCP_RESET included, are discarded while a command is processing",
        run: rbcp_frame_discarded_while_processing,
        before_start: None,
    },
    Scenario {
        name: "i2c.rbcp_reset_leaves_the_header",
        about: "RBCP_RESET doesn't change the header",
        run: rbcp_reset_leaves_the_header,
        before_start: None,
    },
    Scenario {
        name: "i2c.rbcp_writes_that_arent_frames",
        about: "a single byte at 0x00 and writes at 0x01 to 0xDF don't change the header",
        run: rbcp_writes_that_arent_frames,
        before_start: None,
    },
    Scenario {
        name: "i2c.rbcp_region_reads",
        about: "reads from any offset return the region, zeros past it, and a read without a pointer starts at the last one",
        run: rbcp_region_reads,
        before_start: None,
    },
    Scenario {
        name: "i2c.transactions_queued_in_the_fifo",
        about: "a write whose stop is served after the next pointer arrives is still a frame",
        run: transactions_queued_in_the_fifo,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_status_zero_at_start",
        about: "the command status reads zero at start, with zeros past it",
        run: pb_status_zero_at_start,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_in_data",
        about: "IN data reads at 0xE1 in transactions of any length, waits for the command to run, and completes the command",
        run: pb_in_data,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_out_data",
        about: "OUT data written at 0xE1 reaches the instance whole, and bytes past dTransferLength are ignored",
        run: pb_out_data,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_out_data_holds_scl",
        about: "OUT data faster than the main loop holds SCL and loses nothing",
        run: pb_out_data_holds_scl,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_no_data_command",
        about: "a command without data completes once run",
        run: pb_no_data_command,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_packet_must_be_32_bytes",
        about: "a write of 31 or 33 bytes at 0xE0 isn't a command",
        run: pb_packet_must_be_32_bytes,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_packet_discarded_in_progress",
        about: "a command packet written while a command is in progress is discarded",
        run: pb_packet_discarded_in_progress,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_reset_then_command",
        about: "a reset at 0xE3 abandons the command, and a packet written before the main loop runs is the next command",
        run: pb_reset_then_command,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_idle_abort",
        about: "a command waiting on the host is aborted after a second without a transaction, and only then",
        run: pb_idle_abort,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_failed_command_has_no_data",
        about: "a command failed with INVALID_STATE has no data at 0xE1",
        run: pb_failed_command_has_no_data,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_other_pointers",
        about: "0xE0 and the reserved pointers read zero, and writes elsewhere than 0xE0 aren't commands",
        run: pb_other_pointers,
        before_start: None,
    },
    Scenario {
        name: "i2c.devices_are_separate",
        about: "an RBCP command runs while a picoboot(x) command is in progress",
        run: devices_are_separate,
        before_start: None,
    },
    Scenario {
        name: "i2c.off_with_one_reserved_pin",
        about: "I2C is off with one reserved image select pin",
        run: i2c_is_off,
        before_start: Some(reserve_one),
    },
    Scenario {
        name: "i2c.off_with_three_reserved_pins",
        about: "I2C is off with three reserved image select pins",
        run: i2c_is_off,
        before_start: Some(reserve_three),
    },
    Scenario {
        name: "i2c.off_with_a_reserved_pin_the_board_lacks",
        about: "I2C is off where a reserved image select pin has no GPIO",
        run: i2c_is_off,
        before_start: Some(reserve_one_the_board_lacks),
    },
    Scenario {
        name: "i2c.off_with_a_reserved_pin_past_the_table",
        about: "I2C is off where a reserved image select pin is past the table of them",
        run: i2c_is_off,
        before_start: Some(reserve_one_past_the_table),
    },
    Scenario {
        name: "i2c.off_with_two_even_gpios",
        about: "I2C is off where both reserved pins' GPIOs are even",
        run: i2c_is_off,
        before_start: Some(reserve_two_even),
    },
    Scenario {
        name: "i2c.off_with_two_odd_gpios",
        about: "I2C is off where both reserved pins' GPIOs are odd",
        run: i2c_is_off,
        before_start: Some(reserve_two_odd),
    },
    Scenario {
        name: "i2c.off_with_gpios_on_two_blocks",
        about: "I2C is off where the reserved pins' GPIOs reach different I2C blocks",
        run: i2c_is_off,
        before_start: Some(reserve_two_blocks),
    },
    Scenario {
        name: "i2c.off_without_alloc_mem",
        about: "I2C is off on firmware without ORA_ID_ALLOC_MEM",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(withhold_alloc_mem),
    },
    Scenario {
        name: "i2c.off_without_claim_hw",
        about: "I2C is off on firmware without ORA_ID_CLAIM_HW",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(withhold_claim_hw),
    },
    Scenario {
        name: "i2c.off_without_claim_gpio",
        about: "I2C is off on firmware without ORA_ID_CLAIM_GPIO",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(withhold_claim_gpio),
    },
    Scenario {
        name: "i2c.off_without_set_irq_enabled",
        about: "I2C is off on firmware without ORA_ID_SET_IRQ_ENABLED",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(withhold_set_irq_enabled),
    },
    Scenario {
        name: "i2c.off_without_set_plugin_context",
        about: "I2C is off on firmware without ORA_ID_SET_PLUGIN_CONTEXT",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(withhold_set_plugin_context),
    },
    Scenario {
        name: "i2c.off_without_get_metadata_uint",
        about: "I2C is off on firmware without ORA_ID_GET_METADATA_UINT",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(withhold_get_metadata_uint),
    },
    Scenario {
        name: "i2c.off_without_get_metadata_uint_at",
        about: "I2C is off on firmware without ORA_ID_GET_METADATA_UINT_AT",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(withhold_get_metadata_uint_at),
    },
    Scenario {
        name: "i2c.off_with_the_block_claimed",
        about: "I2C is off where the other plugin has claimed the I2C block",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(claim_i2c_block),
    },
    Scenario {
        name: "i2c.off_with_the_interrupt_claimed",
        about: "I2C is off where the other plugin has claimed the I2C interrupt",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(claim_i2c_irq),
    },
    Scenario {
        name: "i2c.off_with_sda_claimed",
        about: "I2C is off where the other plugin has claimed SDA's GPIO",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(claim_sda),
    },
    Scenario {
        name: "i2c.off_with_scl_claimed",
        about: "I2C is off where the other plugin has claimed SCL's GPIO",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(claim_scl),
    },
    Scenario {
        name: "i2c.off_without_memory",
        about: "I2C is off where USB DPRAM has no room for its state",
        run: i2c_is_off_where_it_would_be_on,
        before_start: Some(exhaust_memory),
    },
    Scenario {
        name: "i2c.an_interrupt_with_i2c_off",
        about: "both I2C interrupts reach the handler, which does nothing while I2C is off",
        run: an_interrupt_with_i2c_off,
        before_start: Some(reserve_none),
    },
    Scenario {
        name: "i2c.the_interrupt_fails_to_enable",
        about: "I2C is set up where its interrupt fails to enable",
        run: the_interrupt_fails_to_enable,
        before_start: Some(fail_irq_enabled),
    },
    Scenario {
        name: "i2c.sda_hold_without_the_clock_speed",
        about: "without ORA_ID_GET_SYSCLK_MHZ, the SDA hold is set for 150MHz",
        run: sda_hold_without_the_clock_speed,
        before_start: Some(withhold_get_sysclk_mhz),
    },
    Scenario {
        name: "i2c.an_interrupt_while_masked",
        about: "an interrupt reaching the handler while picobootx runs is served once it returns",
        run: an_interrupt_while_masked,
        before_start: None,
    },
    Scenario {
        name: "i2c.a_transmit_abort_is_cleared",
        about: "a transmit abort is cleared and reads go on",
        run: a_transmit_abort_is_cleared,
        before_start: None,
    },
    Scenario {
        name: "i2c.a_read_waits_behind_out_data",
        about: "a read whose pointer waits behind OUT data is served once the data has room",
        run: a_read_waits_behind_out_data,
        before_start: None,
    },
    Scenario {
        name: "i2c.a_long_read",
        about: "a read longer than the register pointer counts returns the region, then zeros",
        run: a_long_read,
        before_start: None,
    },
    Scenario {
        name: "i2c.rbcp_token_lsb_wraps",
        about: "the token's LSB wraps into its MSB",
        run: rbcp_token_lsb_wraps,
        before_start: None,
    },
    Scenario {
        name: "i2c.rbcp_long_frame_fails",
        about: "a frame with 300 argument bytes fails",
        run: rbcp_long_frame_fails,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_command_split_across_passes",
        about: "a command packet written across main loop passes is one command",
        run: pb_command_split_across_passes,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_rx_read_returns_what_there_is",
        about: "the transport returns the bytes it has where more are asked for",
        run: pb_rx_read_returns_what_there_is,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_tx_write_fills_only_its_room",
        about: "during IN data nothing is available to read, and a full buffer takes no more",
        run: pb_tx_write_fills_only_its_room,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_in_read_without_a_phase",
        about: "a read at 0xE1 for an IN command read without a phase set returns zeros rather than holding SCL",
        run: pb_in_read_without_a_phase,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_status_follows_the_packet_at_once",
        about: "a status read straight after a command packet returns the packet's token, in progress, before the main loop runs",
        run: pb_status_follows_the_packet_at_once,
        before_start: None,
    },
    Scenario {
        name: "i2c.pb_erase_serves_i2c_and_usb_between_blocks",
        about: "a FLASH_ERASE of several blocks over I2C reads as in progress between blocks without waiting, and USB goes on",
        run: pb_erase_serves_i2c_and_usb_between_blocks,
        before_start: None,
    },
];
