// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Output of `onerom airfrog recovery`: its help, its failure over Airfrog,
//! and `reinstall`, `erase-settings` and `commission` run by airfrog-cli
//! against a One ROM whose operations print what `UsbOneRom`'s print.

use std::path::Path;

use airfrog_cli::recovery::{OneRom, RecoveryCommand};
use clap::Parser;

use super::{device, help};

/// A console that prints, answering yes, with the temporary directory's path
/// displayed as the path typed.
struct Printing {
    dir: String,
}

impl airfrog_cli::Console for Printing {
    fn line(&mut self, line: &str) {
        println!("{}", line.replace(&self.dir, "."));
    }

    fn read_hidden(&mut self, prompt: &str) -> Result<Option<String>, airfrog_cli::Error> {
        println!("{prompt}");
        Ok(None)
    }

    fn text(&mut self, text: &str) {
        print!("{text}");
    }

    fn read_key(&mut self) -> Result<Option<char>, airfrog_cli::Error> {
        Ok(None)
    }

    fn interactive(&self) -> bool {
        false
    }

    fn confirm(&mut self, question: &str) -> Result<bool, airfrog_cli::Error> {
        println!("{question} (y/N): y");
        Ok(true)
    }
}

/// A One ROM whose recovery ends with `result`, printing what `UsbOneRom`
/// prints. Lines starting `~` are written from onerom's code.
struct Written {
    result: u8,
}

impl OneRom for Written {
    fn board(&self) -> String {
        "fire-24-f".to_string()
    }

    fn description(&self) -> String {
        device("fire-24-f", Some(onerom_app::BoardSize::M)).replace("Stopped", "Running")
    }

    fn serial(&self) -> String {
        "E6614103E7452D2F".to_string()
    }

    async fn write_flash(&mut self, _blocks: &[(u32, Vec<u8>)]) -> Result<(), airfrog_cli::Error> {
        println!("~ Programming device - DO NOT DISCONNECT");
        println!("~ Programming complete");
        Ok(())
    }

    async fn wait_for_bootloader(&mut self) -> Result<(), airfrog_cli::Error> {
        Ok(())
    }

    async fn read_flash(&mut self, _address: u32, len: u32) -> Result<Vec<u8>, airfrog_cli::Error> {
        let mut header = vec![0u8; len as usize];
        header[6] = self.result;
        Ok(header)
    }

    async fn run_in_ram(&mut self, _address: u32, _image: &[u8]) -> Result<(), airfrog_cli::Error> {
        Ok(())
    }
}

#[derive(Parser)]
struct Recovery {
    #[command(subcommand)]
    command: RecoveryCommand,
}

/// Files for `--firmware` and `--recovery-firmware`: an Airfrog Mini image
/// of v0.3.0 and firmware with the settings block's magic.
fn files(dir: &Path) -> (String, String) {
    let mut image = vec![0u8; 4096];
    image[0] = 0xE9;
    image[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
    image[48..53].copy_from_slice(b"0.3.0");
    image[80..87].copy_from_slice(b"airfrog");
    image[288..290].copy_from_slice(&1u16.to_le_bytes());
    let mut recovery = vec![0u8; 4096];
    recovery[0x200..0x204].copy_from_slice(b"AFRS");
    let (a, b) = (dir.join("airfrog-mini.bin"), dir.join("recovery.bin"));
    std::fs::write(&a, image).unwrap();
    std::fs::write(&b, recovery).unwrap();
    (a.display().to_string(), b.display().to_string())
}

async fn run(words: &str, result: u8) {
    let dir = tempfile::tempdir().unwrap();
    let (firmware, recovery) = files(dir.path());
    let path = dir.path().display().to_string();
    let line = words
        .replace("FIRMWARE", &firmware)
        .replace("RECOVERY", &recovery)
        .replace("c64", &format!("{path}/c64"));
    println!(
        "$ onerom airfrog {}",
        words
            .replace("FIRMWARE", "airfrog-mini.bin")
            .replace("RECOVERY", "recovery.bin")
    );
    let cli = Recovery::try_parse_from(line.split_whitespace()).unwrap();
    let mut console = Printing { dir: path };
    let mut ctx = airfrog_cli::Context {
        cli: "onerom airfrog",
        airfrog: None,
        airfrog_password: None,
        serial_adapter: None,
        verbose: false,
        console: &mut console,
        manifests: airfrog_cli::ManifestSource::default(),
    };
    let mut onerom = Written { result };
    if let Err(e) = airfrog_cli::recovery::run(&cli.command, &mut ctx, &mut onerom).await
        && !matches!(e, airfrog_cli::Error::Reported)
    {
        println!("{e}");
    }
}

#[tokio::test]
async fn reinstall() {
    run(
        "recovery reinstall --firmware FIRMWARE --recovery-firmware RECOVERY --onerom-backup c64",
        1,
    )
    .await;
}

#[tokio::test]
async fn reinstall_for_another_model() {
    run(
        "recovery reinstall --firmware FIRMWARE --recovery-firmware RECOVERY --onerom-backup c64",
        2,
    )
    .await;
}

/// Airfrog's error code 3, and a code this build doesn't know.
#[tokio::test]
async fn reinstall_failures() {
    for result in [3, 9] {
        run(
            "recovery reinstall --firmware FIRMWARE --recovery-firmware RECOVERY --onerom-backup c64",
            result,
        )
        .await;
    }
}

#[tokio::test]
async fn erase_settings_failure() {
    run(
        "recovery erase-settings --recovery-firmware RECOVERY --onerom-backup c64",
        8,
    )
    .await;
}

#[tokio::test]
async fn erase_settings() {
    run(
        "recovery erase-settings --recovery-firmware RECOVERY --onerom-backup c64",
        1,
    )
    .await;
}

#[tokio::test]
async fn commission() {
    run("recovery commission --recovery-firmware RECOVERY", 0).await;
}

/// Written from `Cli::try_into_options()`.
#[test]
fn a_recovery_command_over_airfrog() {
    println!(
        "$ onerom airfrog recovery reinstall --model mini --onerom-backup c64 --airfrog airfrog.local"
    );
    println!(
        "~ {}",
        airfrog_cli::recovery::OVER_USB.replace('\n', "\n~ ")
    );
}

#[test]
fn recovery_help() {
    for command in ["reinstall", "erase-settings", "commission"] {
        help(&["onerom", "airfrog", "recovery", command, "--help"]);
    }
}
