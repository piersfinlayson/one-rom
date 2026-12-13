// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

mod common;
use crate::common::{NO_DEVICE, fails, onerom, succeeds};

#[test]
fn scan_help_succeeds() {
    succeeds(onerom().args(["scan", "--help"]));
}

#[test]
fn scan_with_serial_wildcard_succeeds() {
    // No match expected, but shouldn't error
    succeeds(onerom().args(NO_DEVICE).args(["scan", "--serial", "*"]));
}

#[test]
fn scan_with_valid_vid_pid_succeeds() {
    succeeds(onerom().args(["scan", "--vid-pid", "1234:5678"]));
}

#[test]
fn scan_with_invalid_vid_pid_fails() {
    fails(onerom().args(["scan", "--vid-pid", "notvalid"]));
}

#[test]
fn scan_with_duplicate_vid_pid_fails() {
    fails(onerom().args(["scan", "--vid-pid", "1234:5678", "--vid-pid", "1234:5678"]));
}

#[test]
fn scan_with_unrecognised_flag_succeeds() {
    succeeds(onerom().args(NO_DEVICE).args(["--unrecognised", "scan"]));
}

#[test]
fn scan_no_devices_output() {
    let out = onerom().args(NO_DEVICE).args(["scan"]).output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("No matching devices found"),
        "unexpected output: {stdout}"
    );
}
