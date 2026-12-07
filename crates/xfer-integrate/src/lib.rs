//! Shell hooks for xfer: clipboard reads for `xfer paste`, and per-user install, uninstall and status of the file
//! manager entries and daemon autostart on Windows, macOS and Linux. See `docs/spec/integration.md`.
//!
//! The hook tables, quoting and clipboard parsing for every operating system are plain std code that compiles
//! everywhere; only the calls into the operating system are gated.

mod error;
#[cfg_attr(
    windows,
    expect(
        dead_code,
        reason = "file hooks are written on macOS and Linux; they still compile and lint here"
    )
)]
mod files;
#[cfg_attr(
    windows,
    expect(
        dead_code,
        reason = "the Linux hooks compile everywhere so one lint run covers them"
    )
)]
mod linux;
#[cfg_attr(
    windows,
    expect(
        dead_code,
        reason = "the macOS hooks compile everywhere so one lint run covers them"
    )
)]
mod macos;
#[cfg_attr(
    windows,
    expect(dead_code, reason = "text helpers serve the macOS and Linux hooks")
)]
mod text;
#[cfg(windows)]
mod win;

use std::path::{Path, PathBuf};

pub use error::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardOp {
    Copy,
    Move,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookStatus {
    pub name: String,
    pub installed: bool,
    pub detail: String,
}

/// Files on the system clipboard and whether they were copied or cut.
///
/// # Errors
/// Fails when the clipboard holds no files or cannot be read.
pub fn clipboard_files() -> Result<(ClipboardOp, Vec<PathBuf>), Error> {
    #[cfg(windows)]
    {
        win::clipboard_files()
    }
    #[cfg(not(windows))]
    {
        if cfg!(target_os = "macos") {
            macos::clipboard_files()
        } else if cfg!(target_os = "linux") {
            linux::clipboard_files()
        } else {
            Err(Error::Unsupported)
        }
    }
}

/// Writes every hook and the daemon autostart for this user; running it again changes nothing.
///
/// # Errors
/// Fails when `exe` is not an absolute path or a hook cannot be written.
pub fn install(exe: &Path) -> Result<(), Error> {
    #[cfg(windows)]
    {
        win::install(exe)
    }
    #[cfg(not(windows))]
    {
        if cfg!(target_os = "macos") {
            macos::install(exe)
        } else if cfg!(target_os = "linux") {
            linux::install(exe)
        } else {
            Err(Error::Unsupported)
        }
    }
}

/// Removes exactly what [`install`] wrote.
///
/// # Errors
/// Fails when a hook cannot be removed.
pub fn uninstall() -> Result<(), Error> {
    #[cfg(windows)]
    {
        win::uninstall()
    }
    #[cfg(not(windows))]
    {
        if cfg!(target_os = "macos") {
            macos::uninstall()
        } else if cfg!(target_os = "linux") {
            linux::uninstall()
        } else {
            Err(Error::Unsupported)
        }
    }
}

/// Each hook and whether it is in place for `exe`.
#[must_use]
pub fn status(exe: &Path) -> Vec<HookStatus> {
    #[cfg(windows)]
    {
        win::status(exe)
    }
    #[cfg(not(windows))]
    {
        if cfg!(target_os = "macos") {
            macos::status(exe)
        } else if cfg!(target_os = "linux") {
            linux::status(exe)
        } else {
            Vec::new()
        }
    }
}
