// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `onerom airfrog`: Airfrog's commands, which airfrog-cli defines, and the
//! recovery commands only `onerom` has.

use clap::{Args, Subcommand};

use super::CommandTrait;

#[derive(Debug, Args)]
pub struct AirfrogArgs {
    #[command(subcommand)]
    pub command: AirfrogCommands,
}

#[derive(Debug, Subcommand)]
pub enum AirfrogCommands {
    #[command(flatten)]
    Airfrog(airfrog_cli::args::Command),

    /// Recover Airfrog through One ROM
    #[command(
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    Recovery(AirfrogRecoveryArgs),
}

#[derive(Debug, Args)]
pub struct AirfrogRecoveryArgs {
    /// One ROM board type, for example fire-24-f. If not provided it is read
    /// from One ROM.
    #[arg(long, short, global = true, value_name = "BOARD")]
    pub board: Option<String>,

    #[command(subcommand)]
    pub command: airfrog_cli::recovery::RecoveryCommand,
}

impl CommandTrait for AirfrogArgs {
    fn requires_device(&self) -> bool {
        matches!(self.command, AirfrogCommands::Recovery(_))
    }

    /// Only the recovery commands use a One ROM.  The Airfrog commands select
    /// an Airfrog themselves.
    fn uses_device(&self) -> bool {
        self.requires_device()
    }
}
