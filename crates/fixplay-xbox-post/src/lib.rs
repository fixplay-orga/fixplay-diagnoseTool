//! Xbox POST (power-on self-test) monitor support for the fixplay diagnoseTool.
//!
//! Targets the PicoDurangoPOST firmware on a Raspberry Pi Pico, which streams
//! Xbox error codes over USB CDC serial. The crate provides the protocol
//! primitives, the verified error database and the code decoder; the serial
//! transport is added by a later module.

#![warn(missing_docs)]

/// Pure POST-code decoding and error-database search.
pub mod decoder;
/// Error-database row types, CSV/meta parsers, path guard and hash verification.
pub mod error_db;
/// Serial transport and REPL handshake for a PicoDurangoPOST device.
pub mod port;
/// Pure parsing of the PicoDurangoPOST serial protocol.
pub mod protocol;

pub use decoder::*;
pub use error_db::*;
pub use port::*;
pub use protocol::*;
