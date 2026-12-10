//! The terminal's pseudoconsole where Arke isn't ported: it starts nothing, and the terminal
//! shows the same message it would if the shell couldn't be started.

use std::io::{self, Read};
use std::path::Path;

/// A pseudoconsole: never one here.
pub struct Pty;

/// The shell's output: always at its end.
pub struct Output;

impl Read for Output {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
}

impl Pty {
    /// Starting a shell isn't supported here.
    pub fn spawn(
        _shell: &Path,
        _args: &[std::ffi::OsString],
        _cwd: &Path,
        _cols: u16,
        _rows: u16,
    ) -> io::Result<(Self, Output)> {
        Err(io::Error::other(
            "the terminal isn't supported on this system",
        ))
    }

    /// Nothing receives it.
    pub fn write(&self, _bytes: &[u8]) -> bool {
        false
    }

    /// Nothing to resize.
    pub fn resize(&self, _cols: u16, _rows: u16) {}

    /// The shell never ran.
    pub fn exit_code(&self) -> Option<u32> {
        Some(0)
    }

    /// Nothing to close.
    pub fn close(&self) {}
}
