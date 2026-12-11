//! The exe's own icon, the one File Explorer shows for `arke.exe`.
//!
//! Windows won't let a running program change its own icon resources, so the choice is saved as an
//! `.ico` in Arke's data folder and written into the exe when Arke quits: a copy of the exe waits
//! for this process to end, patches the exe, and tells the shell. The saved pictures stay, so the
//! icon is put back after an update replaces the exe.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// The command line that makes a copy of Arke the icon-writing helper.
const ARG: &str = "--apply-exe-icon";
/// How long the helper keeps trying while the exe is still in use (a new Arke starting on a
/// restart, or the last of this process's file handles closing).
const RETRIES: u32 = 40;
const RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

fn local_file(name: &str) -> Option<PathBuf> {
    arke_platform::paths::local_dir().map(|dir| dir.join(name))
}

/// The pictures the exe should carry (`exe-icon.ico`).
fn ico_file() -> Option<PathBuf> {
    local_file("exe-icon.ico")
}

/// Which exe those pictures are for (`exe-icon.src`): the path is remembered, not looked up at quit,
/// because an update may put a new exe in place before this process ends.
fn source_file() -> Option<PathBuf> {
    local_file("exe-icon.src")
}

/// What the exe looked like after the last write (`exe-icon.stamp`), so it isn't written again on
/// every quit, and is written again after an update changes it.
fn stamp_file() -> Option<PathBuf> {
    local_file("exe-icon.stamp")
}

/// Where the helpers copied out of Arke wait (`icon-helper`).
fn helper_dir() -> Option<PathBuf> {
    local_file("icon-helper")
}

/// Whether pictures for the exe were saved before.
pub(crate) fn is_saved() -> bool {
    ico_file().is_some_and(|path| path.is_file())
}

/// Saves `ico` as what the exe should carry from now on. A no-op when there is nowhere to save it,
/// or when it is the picture already saved.
pub(crate) fn save(ico: &[u8]) {
    let (Some(pictures), Some(source), Some(stamp)) = (ico_file(), source_file(), stamp_file())
    else {
        return;
    };
    // The gallery changing reloads the same choice: nothing about the exe changes then.
    if std::fs::read(&pictures).ok().as_deref() == Some(ico) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let staged = pictures.with_extension("ico.new");
    if let Err(err) =
        std::fs::write(&staged, ico).and_then(|()| std::fs::rename(&staged, &pictures))
    {
        log::warn!("the exe icon couldn't be saved: {err}");
        return;
    }
    if let Err(err) = std::fs::write(&source, exe.as_os_str().to_string_lossy().as_bytes()) {
        log::warn!("the exe's path couldn't be saved: {err}");
    }
    // The exe no longer has these pictures (or may not); the next quit writes them in.
    let _ = std::fs::remove_file(stamp);
}

/// Starts the helper that writes the saved pictures into the exe once this process is gone. Called
/// as Arke quits; everything here is best effort.
pub(crate) fn on_quit() {
    let (Some(pictures), Some(source), Some(stamp)) = (ico_file(), source_file(), stamp_file())
    else {
        return;
    };
    if !pictures.is_file() {
        return;
    }
    let Ok(exe) = std::fs::read_to_string(&source) else {
        return;
    };
    let exe = PathBuf::from(exe.trim());
    if !exe.is_file() || stamp_matches(&stamp, &exe) {
        return;
    }
    let Ok(me) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = helper_dir() else {
        return;
    };
    if let Err(err) = std::fs::create_dir_all(&dir) {
        log::warn!("the icon helper's folder couldn't be made: {err}");
        return;
    }
    // Helpers of earlier quits are done with; one still running can't be deleted, which is fine.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let helper = dir.join(format!("arke-{}.exe", std::process::id()));
    if let Err(err) = std::fs::copy(&me, &helper) {
        log::warn!("the icon helper couldn't be copied: {err}");
        return;
    }
    let mut command = Command::new(&helper);
    command
        .arg(ARG)
        .arg(&exe)
        .arg(&pictures)
        .arg(std::process::id().to_string());
    // A window of its own would flash during shutdown.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    if let Err(err) = command.spawn() {
        log::warn!("the icon helper couldn't start: {err}");
        let _ = std::fs::remove_file(&helper);
    }
}

/// The helper's side of the command line (`--apply-exe-icon <exe> <ico> <parent pid>`), or `None`
/// for any other command line.
pub(crate) fn run_helper(args: &[String]) -> Option<ExitCode> {
    if args.get(1).map(String::as_str) != Some(ARG) {
        return None;
    }
    let (Some(exe), Some(pictures), Some(pid)) = (
        args.get(2),
        args.get(3),
        args.get(4).and_then(|pid| pid.parse::<u32>().ok()),
    ) else {
        return Some(ExitCode::FAILURE);
    };
    Some(apply(Path::new(exe), Path::new(pictures), pid))
}

/// Waits for the Arke that started this helper to end, then writes the pictures into its exe.
fn apply(exe: &Path, pictures: &Path, pid: u32) -> ExitCode {
    wait_for(pid);
    let Ok(ico) = std::fs::read(pictures) else {
        log::warn!("the icon helper found no saved icon");
        return ExitCode::FAILURE;
    };
    let mut last = None;
    for attempt in 0..RETRIES {
        match arke_platform::windows::exe_icon::set_ico(exe, &ico) {
            Ok(()) => {
                write_stamp(exe);
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                last = Some(err);
                if attempt + 1 < RETRIES {
                    std::thread::sleep(RETRY_WAIT);
                }
            }
        }
    }
    // The pictures stay, so the next quit (or the next choice) tries again; an exe that can't be
    // written (an all-users install) is tried again too, which costs little at quit.
    if let Some(err) = last {
        log::warn!("the exe icon couldn't be written: {err}");
    }
    ExitCode::FAILURE
}

/// Waits until the process `pid` is gone (the exe is no longer its running image).
fn wait_for(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: no pointers; the handle is waited on and closed below.
    match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(handle) => {
            // SAFETY: a handle from OpenProcess, waited on once.
            unsafe { WaitForSingleObject(handle, INFINITE) };
            // SAFETY: the same handle, not used after this.
            let _ = unsafe { CloseHandle(handle) };
        }
        // No handle to wait on (the process may already be gone): give the system a moment.
        Err(_) => std::thread::sleep(RETRY_WAIT),
    }
}

/// Whether the exe is still the one the stamp was written for.
fn stamp_matches(stamp: &Path, exe: &Path) -> bool {
    let (Ok(meta), Ok(recorded)) = (std::fs::metadata(exe), std::fs::read_to_string(stamp)) else {
        return false;
    };
    recorded.trim() == fingerprint(&meta)
}

/// Writes down what the exe looks like now, once the pictures are in it.
fn write_stamp(exe: &Path) {
    let Some(stamp) = stamp_file() else {
        return;
    };
    if let Ok(meta) = std::fs::metadata(exe) {
        let _ = std::fs::write(stamp, fingerprint(&meta));
    }
}

fn fingerprint(meta: &std::fs::Metadata) -> String {
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    format!("{}:{modified}", meta.len())
}
