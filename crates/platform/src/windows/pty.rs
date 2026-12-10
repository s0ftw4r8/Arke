//! A pseudoconsole (ConPTY, Windows 10 1809 and later): a shell that draws its output into a
//! virtual console, whose screen Arke reads as a stream of characters and ANSI/VT sequences, and
//! whose keyboard input Arke writes back. One is what the terminal in Arke runs in.
//!
//! The shell is a child of Arke in a job object, so ending the terminal ends the shell and
//! whatever it started, and closing Arke ends them too. Nothing here is a console window: the
//! shell has no window of its own.

use std::ffi::{OsStr, OsString, c_void};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    STARTUPINFOW, TerminateProcess, UpdateProcThreadAttribute,
};
use windows::core::{PCWSTR, PWSTR};

use arke_core::wide;

/// A pseudoconsole and the shell running in it.
pub struct Pty {
    /// The pseudo console, closed once.
    console: HPCON,
    /// This side of the shell's input pipe.
    input: Mutex<std::fs::File>,
    /// The shell's process, for its exit code; closed once.
    process: HANDLE,
    /// The job the shell and its children are in, killed when the terminal ends.
    job: Option<HANDLE>,
    /// The terminal wrote `exit` or was closed: nothing more goes in.
    closed: AtomicBool,
    /// Keeps [`Pty::close`] and [`Pty::resize`] from touching the console at once.
    console_lock: Mutex<()>,
}

// SAFETY: the handles are plain kernel values, and every call made with them (write, resize,
// terminate) is thread-safe; the shell's output is read on a thread of its own.
unsafe impl Send for Pty {}
// SAFETY: as above: `Pty` only ever shares handles and mutexes, which the calls accept from any
// thread.
unsafe impl Sync for Pty {}

/// The shell's output: what the pseudo console draws, as bytes (UTF-8 with ANSI/VT sequences).
pub struct Output(std::fs::File);

impl Read for Output {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Pty {
    /// Starts `shell` (with `args`) in `cwd`, drawing into a console `cols` x `rows`. The
    /// returned [`Output`] is the shell's output stream; `None` after the first call.
    pub fn spawn(
        shell: &Path,
        args: &[OsString],
        cwd: &Path,
        cols: u16,
        rows: u16,
    ) -> io::Result<(Self, Output)> {
        let (input_read, input_write) = pipe()?;
        let (output_read, output_write) = pipe()?;
        let size = coord(cols, rows);
        // SAFETY: both handles are this side's ends of newly made pipes; the console duplicates
        // them and the caller closes its copies just below.
        let console = unsafe { CreatePseudoConsole(size, input_read, output_write, 0) }
            .map_err(|err| io::Error::other(format!("CreatePseudoConsole: {err}")))?;
        close(input_read);
        close(output_write);
        // The console's own copies are open now: keep our ends of the two pipes.
        // SAFETY: the handle is the remaining end of a pipe this function made, not used twice.
        let input = unsafe { std::fs::File::from_raw_handle(input_write.0.cast()) };
        // SAFETY: the handle is the other pipe's remaining end, owned here only.
        let output = unsafe { std::fs::File::from_raw_handle(output_read.0.cast()) };

        let process = match spawn_shell(console, shell, args, cwd) {
            Ok(process) => process,
            Err(err) => {
                // SAFETY: the console was made above and isn't used again.
                unsafe { ClosePseudoConsole(console) };
                return Err(err);
            }
        };
        let job = job_for(process.process);
        Ok((
            Self {
                console,
                input: Mutex::new(input),
                process: process.process,
                job,
                closed: AtomicBool::new(false),
                console_lock: Mutex::new(()),
            },
            Output(output),
        ))
    }

    /// Sends `bytes` to the shell's keyboard.
    pub fn write(&self, bytes: &[u8]) -> bool {
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        self.input.lock().write_all(bytes).is_ok()
    }

    /// Tells the shell its console is now `cols` x `rows`.
    pub fn resize(&self, cols: u16, rows: u16) {
        let _console = self.console_lock.lock();
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        // SAFETY: the console is open: `close` frees it under the same lock.
        let _resized = unsafe { ResizePseudoConsole(self.console, coord(cols, rows)) };
    }

    /// The shell's exit code, once it has ended.
    pub fn exit_code(&self) -> Option<u32> {
        use windows::Win32::Foundation::STILL_ACTIVE;
        use windows::Win32::System::Threading::GetExitCodeProcess;
        let mut code = 0u32;
        // SAFETY: the process handle is open until `close`, and `code` is a valid out pointer.
        let read = unsafe { GetExitCodeProcess(self.process, &raw mut code) }.is_ok();
        (read && code != STILL_ACTIVE.0.cast_unsigned()).then_some(code)
    }

    /// Ends the shell and its children and frees the console. Calling it twice does nothing;
    /// dropping a [`Pty`] calls it too.
    pub fn close(&self) {
        let _console = self.console_lock.lock();
        if self.closed.swap(true, Ordering::Relaxed) {
            return;
        }
        // The shell first: closing the console waits for whoever draws into it to end.
        if let Some(job) = self.job {
            // SAFETY: the job handle is open until below; an already-finished shell is fine.
            let _killed = unsafe { TerminateJobObject(job, 0) };
        } else {
            // SAFETY: the process handle is open until below; a finished process is fine.
            let _killed = unsafe { TerminateProcess(self.process, 0) };
        }
        // SAFETY: the console was made in `spawn` and is closed exactly once, here.
        unsafe { ClosePseudoConsole(self.console) };
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.close();
        if let Some(job) = self.job.take() {
            close(job);
        }
        close(self.process);
    }
}

/// A shell process with its console attached.
struct ShellProcess {
    process: HANDLE,
}

/// Creates the shell process with `console` as its console.
fn spawn_shell(
    console: HPCON,
    shell: &Path,
    args: &[OsString],
    cwd: &Path,
) -> io::Result<ShellProcess> {
    // The attribute list's size isn't known until the first (failing) call asks for it.
    let mut size = 0usize;
    // SAFETY: a first call with no list, which reports the size it needs.
    let _sized = unsafe { InitializeProcThreadAttributeList(None, 1, None, &raw mut size) };
    if size == 0 {
        return Err(io::Error::other("no room for a pseudoconsole attribute"));
    }
    // One usize per pointer keeps the buffer aligned.
    let mut list: Vec<usize> = vec![0; size.div_ceil(std::mem::size_of::<usize>())];
    let list = LPPROC_THREAD_ATTRIBUTE_LIST(list.as_mut_ptr().cast::<c_void>());
    // SAFETY: `list` is a buffer of the size asked for above.
    unsafe { InitializeProcThreadAttributeList(Some(list), 1, None, &raw mut size) }
        .map_err(|err| io::Error::other(format!("InitializeProcThreadAttributeList: {err}")))?;
    // SAFETY: `list` was initialized for one attribute; the value is the console handle itself,
    // which stays open until the shell is gone.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            Some(console.0 as *const c_void),
            std::mem::size_of::<HPCON>(),
            None,
            None,
        )
    };
    if let Err(err) = updated {
        // SAFETY: `list` was initialized just above.
        unsafe { DeleteProcThreadAttributeList(list) };
        return Err(io::Error::other(format!(
            "UpdateProcThreadAttribute: {err}"
        )));
    }
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: u32::try_from(std::mem::size_of::<STARTUPINFOEXW>()).unwrap_or(0),
            // The child's standard handles are the pseudoconsole, not ours: explicit invalid
            // handles stop it inheriting a redirect (a log file, a test harness's pipe) instead.
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: INVALID_HANDLE_VALUE,
            hStdOutput: INVALID_HANDLE_VALUE,
            hStdError: INVALID_HANDLE_VALUE,
            ..Default::default()
        },
        lpAttributeList: list,
    };
    // The shell's command line: the program in quotes, then its arguments.
    let mut command: Vec<u16> = Vec::new();
    push_quoted(&mut command, shell.as_os_str());
    for arg in args {
        command.push(u16::from(b' '));
        push_quoted(&mut command, arg);
    }
    command.push(0);
    let application = wide(shell.as_os_str());
    let directory = wide(cwd.as_os_str());
    let environment = environment_block();
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: every pointer below outlives the call: the two wide strings, the mutable command
    // line, the environment block, and the startup struct (with its attribute list) that the
    // extended startup info flag makes the system read.
    let created = unsafe {
        CreateProcessW(
            PCWSTR(application.as_ptr()),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            false,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            Some(environment.as_ptr().cast::<c_void>()),
            PCWSTR(directory.as_ptr()),
            &raw const startup.StartupInfo,
            &raw mut process,
        )
    };
    // SAFETY: `list` was initialized above and the system has read it by now.
    unsafe { DeleteProcThreadAttributeList(list) };
    if let Err(err) = created {
        return Err(io::Error::other(format!("CreateProcessW: {err}")));
    }
    close(process.hThread);
    Ok(ShellProcess {
        process: process.hProcess,
    })
}

/// Puts `value` into `command` in the form the Windows command line parser reads back: quoted
/// when it has spaces or is empty, with `"` and `\` escaped as CommandLineToArgvW expects.
fn push_quoted(command: &mut Vec<u16>, value: &OsStr) {
    let text = value.to_string_lossy();
    let quoted = text.is_empty() || text.contains([' ', '\t', '"']);
    if !quoted {
        command.extend(text.encode_utf16());
        return;
    }
    command.push(u16::from(b'"'));
    let mut backslashes = 0;
    for ch in text.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                // 2n+1 backslashes before a quote: n plain, then the quote.
                command.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2 + 1));
                command.push(u16::from(b'"'));
                backslashes = 0;
            }
            _ => {
                command.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes));
                backslashes = 0;
                let mut units = [0u16; 2];
                command.extend_from_slice(ch.encode_utf16(&mut units));
            }
        }
    }
    // 2n backslashes before the closing quote.
    command.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2));
    command.push(u16::from(b'"'));
}

/// The environment for the shell: Arke's own, with the terminal's variables set. Windows wants a
/// block of `NAME=VALUE\0` strings ending in another NUL, sorted by name.
fn environment_block() -> Vec<u16> {
    const OURS: [&str; 3] = ["TERM", "COLORTERM", "ARKE_TERMINAL"];
    let mut entries: Vec<OsString> = std::env::vars_os()
        .map(|(key, value)| {
            let mut entry = key;
            entry.push("=");
            entry.push(value);
            entry
        })
        .filter(|entry| {
            let name = entry
                .to_string_lossy()
                .split('=')
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            !OURS.contains(&name.as_str())
        })
        .collect();
    entries.push(OsString::from("TERM=xterm-256color"));
    entries.push(OsString::from("COLORTERM=truecolor"));
    entries.push(OsString::from("ARKE_TERMINAL=1"));
    entries.sort_by_key(|entry| {
        let text = entry.to_string_lossy();
        text.split('=')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase()
    });
    let mut block: Vec<u16> = Vec::new();
    for entry in entries {
        block.extend(entry.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

/// Puts the shell in a job that kills it and its children when the job is closed or terminated.
fn job_for(process: HANDLE) -> Option<HANDLE> {
    // SAFETY: an unnamed job; the handle is closed in `Drop`.
    let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.ok()?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `limits` is the struct the information class expects, of its size.
    let set = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast::<c_void>(),
            u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).unwrap_or(0),
        )
    };
    if set.is_err() {
        close(job);
        return None;
    }
    // SAFETY: both handles are open for the call. Arke may itself be in a job that allows no
    // nesting, in which case the shell just isn't in one; the terminal still ends it.
    if unsafe { AssignProcessToJobObject(job, process) }.is_err() {
        close(job);
        return None;
    }
    Some(job)
}

fn pipe() -> io::Result<(HANDLE, HANDLE)> {
    let mut read = HANDLE::default();
    let mut write = HANDLE::default();
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        bInheritHandle: windows::core::BOOL(0),
        lpSecurityDescriptor: std::ptr::null_mut(),
    };
    // SAFETY: the two out pointers are valid locals, and the attributes only say the handles
    // cannot be inherited; ConPTY duplicates the ends it needs itself.
    unsafe {
        CreatePipe(
            &raw mut read,
            &raw mut write,
            Some(&raw const attributes),
            0,
        )
    }
    .map_err(|err| io::Error::other(format!("CreatePipe: {err}")))?;
    Ok((read, write))
}

fn coord(cols: u16, rows: u16) -> COORD {
    COORD {
        X: i16::try_from(cols.max(1)).unwrap_or(i16::MAX),
        Y: i16::try_from(rows.max(1)).unwrap_or(i16::MAX),
    }
}

fn close(handle: HANDLE) {
    if handle.is_invalid() {
        return;
    }
    // SAFETY: the handle was made here and is closed once; an invalid handle is skipped above.
    let _closed = unsafe { CloseHandle(handle) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_keeps_a_path_with_spaces_together() {
        let mut command = Vec::new();
        push_quoted(&mut command, OsStr::new(r"C:\Program Files\Arke\arke.exe"));
        let text = String::from_utf16_lossy(&command);
        assert_eq!(text, r#""C:\Program Files\Arke\arke.exe""#);
    }

    #[test]
    fn quoting_doubles_backslashes_before_a_quote() {
        let mut command = Vec::new();
        push_quoted(&mut command, OsStr::new(r#"a\"b"#));
        let text = String::from_utf16_lossy(&command);
        assert_eq!(text, r#""a\\\"b""#);
    }

    #[test]
    fn the_environment_has_the_terminal_variables_once() {
        let block = environment_block();
        let text = String::from_utf16_lossy(&block);
        let entries: Vec<&str> = text.split('\0').filter(|s| !s.is_empty()).collect();
        assert!(entries.contains(&"TERM=xterm-256color"), "{entries:?}");
        assert!(entries.contains(&"COLORTERM=truecolor"));
        assert_eq!(entries.iter().filter(|e| e.starts_with("TERM=")).count(), 1);
        assert!(entries.windows(2).all(|w| {
            let a = w[0].split('=').next().unwrap_or_default();
            let b = w[1].split('=').next().unwrap_or_default();
            a.to_ascii_uppercase() <= b.to_ascii_uppercase()
        }));
    }

    #[test]
    fn a_shell_runs_and_prints_into_the_console() {
        let cmd = std::env::var_os("COMSPEC").map_or_else(
            || std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe"),
            std::path::PathBuf::from,
        );
        let args = [OsString::from("/c"), OsString::from("echo ARKE_PTY_OK")];
        let (pty, mut output) =
            Pty::spawn(&cmd, &args, std::path::Path::new(r"C:\"), 80, 24).expect("a ConPTY");
        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                match output.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        seen.extend_from_slice(&buffer[..n]);
                        if seen.windows(11).any(|w| w == b"ARKE_PTY_OK") {
                            break;
                        }
                    }
                }
            }
            let _sent = tx.send(String::from_utf8_lossy(&seen).into_owned());
        });
        let seen = rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the shell's output");
        assert!(seen.contains("ARKE_PTY_OK"), "{seen:?}");
        pty.close();
    }
}
