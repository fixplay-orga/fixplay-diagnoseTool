//! Xbox POST (power-on self-test) monitor support for the fixplay diagnoseTool.
//!
//! Targets the PicoDurangoPOST firmware on a Raspberry Pi Pico, which streams
//! Xbox error codes over USB CDC serial. Later modules add the error database,
//! decoder and serial transport; this crate currently exposes the pure
//! protocol primitives only.

#![warn(missing_docs)]

/// Pure parsing of the PicoDurangoPOST serial protocol.
pub mod protocol;

pub use protocol::*;
