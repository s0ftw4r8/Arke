//! The pseudoconsole the terminal runs its shell in, behind names shared code can use: Windows
//! has one (`arke_platform::windows::pty`); elsewhere there is a stand-in that starts nothing.

#[cfg(not(windows))]
pub(crate) use super::unported::terminal::Pty;
#[cfg(windows)]
pub(crate) use super::windows::pty::Pty;
