use crate::{
    error::AppError,
    types::{ChipId, FlashProgress},
};

/// A flash programmer (CH341A, RT809H, …) the host can read, write, and erase
/// NOR chips through. Implementations shell out to `flashrom`.
pub trait FlashDevice: Send + Sync {
    /// Read the chip identity (JEDEC id + textual name).
    fn read_id(&self) -> Result<ChipId, AppError>;
    /// Read the entire NOR contents, reporting progress via `on_progress`.
    fn read_flash(&self, on_progress: &dyn Fn(FlashProgress)) -> Result<Vec<u8>, AppError>;
    /// Write `data` to the NOR (erase + program), reporting progress.
    fn write_flash(
        &self,
        data: &[u8],
        on_progress: &dyn Fn(FlashProgress),
    ) -> Result<(), AppError>;
    /// Erase the whole NOR chip.
    fn erase_flash(&self) -> Result<(), AppError>;
}

/// A serial-line device the host can connect to, disconnect from, and poll for
/// liveness. This abstracts the common surface implemented by the PS5 UART
/// transport (`fixplay-uart`); the Xbox POST transport has its own REPL-aware
/// `PostPort` and does not implement this trait. The higher-level framing (a
/// reader thread and a polled buffer) lives in the Tauri layer
/// (`src-tauri/src/commands/uart.rs` and `AppState.raw_lines`), not in this
/// trait.
pub trait UartDevice: Send + Sync {
    /// Open `port` at `baud_rate` and mark the device connected.
    fn connect(&mut self, port: &str, baud_rate: u32) -> Result<(), AppError>;
    /// Close the port and mark the device disconnected.
    fn disconnect(&mut self) -> Result<(), AppError>;
    /// Whether a port is currently open.
    fn is_connected(&self) -> bool;
}
