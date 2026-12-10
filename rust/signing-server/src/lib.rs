// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
// MIT License

//! One ROM's signing server. `README.md` describes its interface and setup.

pub mod http;
pub mod keys;
pub mod record;

pub use piers_rocks_signing_server::tls;
