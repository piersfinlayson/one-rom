// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Argument definitions for `onerom lab`.

use crate::args::CommandTrait;
use clap::{Args, Subcommand};
use enum_dispatch::enum_dispatch;

#[derive(Debug, Args)]
pub struct LabArgs {
    #[command(subcommand)]
    pub command: LabCommands,
}

impl CommandTrait for LabArgs {
    fn requires_device(&self) -> bool {
        self.command.requires_device()
    }

    fn uses_device(&self) -> bool {
        self.command.uses_device()
    }
}

#[enum_dispatch(CommandTrait)]
#[derive(Debug, Subcommand)]
pub enum LabCommands {
    /// Flash One ROM Lab firmware to a connected One ROM.
    ///
    /// Example:
    ///
    ///   onerom lab program --firmware onerom-lab-fire-40-a-0.4.2.bin
    Program(LabProgramArgs),
}

#[derive(Debug, Args)]
pub struct LabProgramArgs {
    /// One ROM Lab firmware file.
    #[arg(long, visible_alias = "fw", value_name = "FILE")]
    pub firmware: String,

    /// Continue despite non-fatal problems, reporting each as a warning.
    #[arg(long, short)]
    pub force: bool,
}

impl CommandTrait for LabProgramArgs {
    fn requires_device(&self) -> bool {
        true
    }
}
