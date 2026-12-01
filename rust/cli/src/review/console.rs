// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `console`.

use onerom_cli::Error;

use super::{help, written_failure};

const DEVICE: &str = "One ROM Fire 32 C - Firmware: v0.8.1 State: Running Serial: DE3F9C232F655B6B";

#[test]
fn helps() {
    help(&["onerom", "console", "--help"]);
}

#[test]
fn without_serial_port_1() {
    println!("$ onerom console");
    written_failure(&Error::SerialPortNotFound(DEVICE.to_string()));
}

#[test]
fn without_serial_port_2() {
    println!("$ onerom console --serial-port 2");
    written_failure(&Error::SerialPort2NotFound(DEVICE.to_string()));
}

#[test]
fn rejects_serial_port_3() {
    help(&["onerom", "console", "--serial-port", "3"]);
}

#[test]
fn rejects_no_echo_without_raw() {
    help(&["onerom", "console", "--no-echo"]);
}

const AIRFROG: &str = "onerom console --airfrog airfrog.local";

/// Over Airfrog the console reads and writes the port in One ROM's RAM.
/// Written from the command's output.
#[test]
fn over_airfrog() {
    println!("$ {AIRFROG}");
    println!("~ Console open - press Ctrl-C to stop");
    println!("~ Console closed");
    println!();

    println!("$ {AIRFROG} --serial-port 2");
    println!("~ Console open - press Ctrl-C to stop");
    println!("~ {}", crate::console::PORT_2_INPUT);
    println!("~ One ROM disconnected");
    println!();

    // Another client takes Airfrog's claim after a stall of over 10 s.
    println!("$ {AIRFROG}");
    println!("~ Console open - press Ctrl-C to stop");
    println!("~ {}", onerom_cli::ram_log::busy_line(""));
    println!("~ Console closed");
    println!();

    // An extension takes Airfrog's claim after a stall of over 10 s.
    println!("$ {AIRFROG}");
    println!("~ Console open - press Ctrl-C to stop");
    println!("~ {}", onerom_cli::ram_log::busy_line("watchdog"));
    println!("~ Console closed");
}

#[cfg(feature = "airfrog")]
#[test]
fn over_airfrog_fails() {
    let accessing = |reason: String| Error::Airfrog {
        host: "airfrog.local".to_string(),
        reason,
    };
    use airfrog_client::AirfrogError;
    for (line, error) in [
        (AIRFROG, Error::PortInUse("serial port 1".to_string())),
        (
            &format!("{AIRFROG} --serial-port 2"),
            Error::PortInUse("serial port 2".to_string()),
        ),
        (
            &format!("{AIRFROG} --serial-port 2"),
            Error::SerialPort2NotFound(DEVICE.to_string()),
        ),
        (AIRFROG, Error::PortNotInMemory("serial port 1".to_string())),
        (
            AIRFROG,
            Error::PortNeedsNewerFirmware("serial port 1".to_string()),
        ),
        (
            AIRFROG,
            accessing(AirfrogError::Busy(String::new()).to_string()),
        ),
        (AIRFROG, accessing(AirfrogError::Closed(None).to_string())),
    ] {
        println!("$ {line}");
        written_failure(&error);
        println!();
    }
}
