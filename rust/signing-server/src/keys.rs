// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
// MIT License

//! The server's signing keys. A key's ID is from 1 to 65535.

pub use piers_rocks_signing_server::keys::{Error, Key, SignError};

/// The server's keys, by ID.
pub type Keys = piers_rocks_signing_server::keys::Keys<u16>;
