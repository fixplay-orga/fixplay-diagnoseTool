#![warn(missing_docs)]
//! Shared core for the fixplay diagnoseTool: domain types, the
//! hardware-agnostic device traits, NOR dump parsing/validation, and the
//! error types used across every backend crate.
//!
//! The hardware crates own the concrete transports: `fixplay-flashrom`
//! (flashrom subprocess) and `fixplay-uart` (PS5 UART) implement the device
//! traits defined here, while `fixplay-xbox-post` owns the PicoDurangoPOST
//! serial transport, the verified error database and the decoder. The Tauri
//! binary wires those implementations to the frontend.

/// Error enums for each subsystem plus the unified [`error::AppError`].
pub mod error;
/// Shared cache + fetch plumbing for the subsystem error-code databases.
pub mod error_db;
/// NOR flash dump validation and non-volatile-storage parsing.
pub mod nor;
/// Hardware-agnostic device traits (`FlashDevice`, `UartDevice`).
pub mod traits;
/// Serializable domain types shared across the backend.
pub mod types;

/// Re-export of the unified error and the per-subsystem errors.
pub use error::{AppError, FlashError, UartError, XboxPostError};
