//! The icon File Explorer shows for `arke.exe` itself: the icon resources inside the exe.
//!
//! Windows keeps a running program's image locked against writes, so an exe can only have its
//! resources changed while it isn't running; Arke does that from a copy of itself as it quits
//! (`platform/windows/exe_icon.rs` in the app). The pictures are a multi-size `.ico` ([`ico`]),
//! written as the exe's icon group ([`set_ico`]) and reported to the shell so Explorer shows the new
//! one.

use std::path::Path;

use arke_core::wide;
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    BeginUpdateResourceW, EndUpdateResourceW, EnumResourceLanguagesW, LOAD_LIBRARY_AS_DATAFILE,
    LoadLibraryExW, UpdateResourceW,
};
use windows::Win32::UI::Shell::{SHCNE_UPDATEITEM, SHCNF_PATHW, SHChangeNotify};
use windows::Win32::UI::WindowsAndMessaging::{RT_GROUP_ICON, RT_ICON};
use windows::core::{BOOL, PCWSTR};

use crate::error::PlatformError;

/// One picture of the icon: `edge` x `edge` straight-alpha RGBA, top-down.
pub fn ico(images: &[(u32, &[u8])]) -> Vec<u8> {
    // Pictures of the wrong size are left out; the caller's own pictures always fit.
    let images: Vec<(u32, &[u8])> = images
        .iter()
        .copied()
        .filter(|&(edge, rgba)| rgba.len() == (edge as usize).saturating_mul(edge as usize) * 4)
        .collect();
    let frames: Vec<(u32, Vec<u8>)> = images
        .iter()
        .map(|&(edge, rgba)| (edge, dib(edge, rgba)))
        .collect();
    let mut out = Vec::with_capacity(
        6 + frames.len() * 16 + frames.iter().map(|(_, data)| data.len()).sum::<usize>(),
    );
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // an icon, not a cursor
    out.extend_from_slice(&u16::try_from(frames.len()).unwrap_or(0).to_le_bytes());
    let mut offset = 6 + frames.len() * 16;
    for (edge, data) in &frames {
        out.push(u8::try_from(*edge).unwrap_or(0)); // 256 is stored as 0
        out.push(u8::try_from(*edge).unwrap_or(0));
        out.push(0); // no palette
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&u32::try_from(offset).unwrap_or(0).to_le_bytes());
        offset += data.len();
    }
    for (_, data) in &frames {
        out.extend_from_slice(data);
    }
    out
}

/// One `.ico` picture as Windows stores an icon resource: a 32-bit bottom-up DIB and its AND mask.
fn dib(edge: u32, rgba: &[u8]) -> Vec<u8> {
    let side = edge as usize;
    let mask_stride = side.div_ceil(32) * 4;
    let mut out = Vec::with_capacity(40 + side * side * 4 + mask_stride * side);
    // BITMAPINFOHEADER. The height is doubled: the color bitmap and the mask.
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&i32::try_from(side).unwrap_or(0).to_le_bytes());
    out.extend_from_slice(&i32::try_from(side * 2).unwrap_or(0).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&0u32.to_le_bytes()); // image size, for BI_RGB
    out.extend_from_slice(&[0u8; 16]); // resolution and palette counts
    // The color bitmap: bottom-up rows of B, G, R, A.
    for y in (0..side).rev() {
        let row = &rgba[y * side * 4..(y + 1) * side * 4];
        for pixel in row.as_chunks::<4>().0 {
            out.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    // The AND mask, bottom-up too: 1 where the picture is fully transparent.
    for y in (0..side).rev() {
        let start = out.len();
        out.resize(start + mask_stride, 0);
        for x in 0..side {
            if rgba[(y * side + x) * 4 + 3] == 0 {
                out[start + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    out
}

/// One picture of an `.ico` file.
struct Frame<'a> {
    edge: u32,
    planes: u16,
    bit_count: u16,
    data: &'a [u8],
}

/// The pictures of an `.ico` file, in its order.
fn frames(ico: &[u8]) -> Option<Vec<Frame<'_>>> {
    let reserved = u16::from_le_bytes(ico.get(0..2)?.try_into().ok()?);
    let kind = u16::from_le_bytes(ico.get(2..4)?.try_into().ok()?);
    let count = usize::from(u16::from_le_bytes(ico.get(4..6)?.try_into().ok()?));
    if count == 0 || reserved != 0 || kind != 1 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for ix in 0..count {
        let entry = ico.get(6 + ix * 16..6 + (ix + 1) * 16)?;
        let edge = match entry[0] {
            0 => 256,
            size => u32::from(size),
        };
        let size = usize::try_from(u32::from_le_bytes(entry[8..12].try_into().ok()?)).ok()?;
        let offset = usize::try_from(u32::from_le_bytes(entry[12..16].try_into().ok()?)).ok()?;
        out.push(Frame {
            edge,
            planes: u16::from_le_bytes(entry[4..6].try_into().ok()?),
            bit_count: u16::from_le_bytes(entry[6..8].try_into().ok()?),
            data: ico.get(offset..offset.checked_add(size)?)?,
        });
    }
    Some(out)
}

/// Replaces the icon of the exe at `exe` with the pictures of the `.ico` file `icon`. The exe must
/// not be running. A file that can't be written to is reported, as is one that isn't a program.
pub fn set_ico(exe: &Path, icon: &[u8]) -> Result<(), PlatformError> {
    let frames = frames(icon).ok_or_else(|| {
        PlatformError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the icon file is malformed",
        ))
    })?;
    let name = wide(exe.as_os_str());
    // The language the exe's own icon group is in, so the new one replaces it rather than sitting
    // beside it: Windows picks by language. An exe without any icon resource gets the neutral one.
    let languages = {
        // SAFETY: `name` is a NUL-terminated path; the module is freed below and the file is only
        // read.
        let module =
            unsafe { LoadLibraryExW(PCWSTR(name.as_ptr()), None, LOAD_LIBRARY_AS_DATAFILE) }?;
        // SAFETY: as above: a module handle from LoadLibraryExW, read only.
        let found = unsafe { group_languages(module) };
        // SAFETY: the handle came from LoadLibraryExW and is not used after this.
        let _freed = unsafe { FreeLibrary(module) };
        found
    };
    let languages = if languages.is_empty() {
        vec![0]
    } else {
        languages
    };
    // SAFETY: the path is NUL-terminated and the file is not in use by this process.
    let update = unsafe { BeginUpdateResourceW(PCWSTR(name.as_ptr()), false) }?;
    let group = group(&frames);
    let mut result: Result<(), PlatformError> = Ok(());
    'languages: for &language in &languages {
        for (ix, frame) in frames.iter().enumerate() {
            let id = resource(u32::try_from(ix + 1).unwrap_or(u32::MAX));
            // SAFETY: the data outlives the call, and the update handle is open.
            let written = unsafe {
                UpdateResourceW(
                    update,
                    RT_ICON,
                    id,
                    language,
                    Some(frame.data.as_ptr().cast()),
                    u32::try_from(frame.data.len()).unwrap_or(u32::MAX),
                )
            };
            if let Err(err) = written {
                result = Err(err.into());
                break 'languages;
            }
        }
        // SAFETY: as above; the group lists the pictures just written.
        let written = unsafe {
            UpdateResourceW(
                update,
                RT_GROUP_ICON,
                resource(1),
                language,
                Some(group.as_ptr().cast()),
                u32::try_from(group.len()).unwrap_or(u32::MAX),
            )
        };
        if let Err(err) = written {
            result = Err(err.into());
            break;
        }
    }
    // SAFETY: the update handle is open; discarding throws the changes away when one failed.
    let committed = unsafe { EndUpdateResourceW(update, result.is_err()) };
    result?;
    committed?;
    // Explorer keeps icons in a cache keyed by the file; tell it this one changed.
    // SAFETY: `name` is NUL-terminated and outlives the call; SHCNF_PATHW reads the path.
    unsafe {
        SHChangeNotify(
            SHCNE_UPDATEITEM,
            SHCNF_PATHW,
            Some(name.as_ptr().cast()),
            None,
        );
    }
    Ok(())
}

/// `RT_ICON`/`RT_GROUP_ICON` names are integer ids: `MAKEINTRESOURCE`.
fn resource(id: u32) -> PCWSTR {
    PCWSTR(std::ptr::without_provenance(id as usize))
}

/// The `RT_GROUP_ICON` structure naming the pictures: a header and one entry per picture.
fn group(frames: &[Frame<'_>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + frames.len() * 14);
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // an icon
    out.extend_from_slice(&u16::try_from(frames.len()).unwrap_or(0).to_le_bytes());
    for (ix, frame) in frames.iter().enumerate() {
        out.push(u8::try_from(frame.edge).unwrap_or(0)); // 256 is stored as 0
        out.push(u8::try_from(frame.edge).unwrap_or(0));
        out.push(0); // no palette
        out.push(0); // reserved
        out.extend_from_slice(&frame.planes.to_le_bytes());
        out.extend_from_slice(&frame.bit_count.to_le_bytes());
        out.extend_from_slice(&u32::try_from(frame.data.len()).unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&u16::try_from(ix + 1).unwrap_or(0).to_le_bytes());
    }
    out
}

/// The languages the exe's first icon group is in (usually one).
///
/// # Safety
///
/// `module` must be a module loaded by `LoadLibraryExW`.
unsafe fn group_languages(module: HMODULE) -> Vec<u16> {
    unsafe extern "system" fn collect(
        _module: HMODULE,
        _kind: PCWSTR,
        _name: PCWSTR,
        language: u16,
        list: isize,
    ) -> BOOL {
        // SAFETY: `list` is the `&mut Vec<u16>` passed below, alive for the whole enumeration.
        unsafe { (*(list as *mut Vec<u16>)).push(language) };
        BOOL(1)
    }
    let mut list: Vec<u16> = Vec::new();
    // SAFETY: the module is loaded; the callback and the pointer to `list` outlive the call.
    let _ = unsafe {
        EnumResourceLanguagesW(
            Some(module),
            RT_GROUP_ICON,
            resource(1),
            Some(collect),
            (&raw mut list).cast::<u8>() as isize,
        )
    };
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(edge: u32) -> Vec<u8> {
        let side = edge as usize;
        let mut rgba = vec![0u8; side * side * 4];
        for (ix, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            // An opaque red square with a transparent corner.
            *pixel = if ix == 0 {
                [0, 0, 0, 0]
            } else {
                [255, 0, 0, 255]
            };
        }
        rgba
    }

    #[test]
    fn an_ico_holds_every_picture() {
        let small = picture(16);
        let large = picture(256);
        let bytes = ico(&[(16, &small), (256, &large)]);
        let read = frames(&bytes).expect("the ico just made");
        assert_eq!(read.len(), 2);
        assert_eq!(read[0].edge, 16);
        assert_eq!(read[1].edge, 256);
        assert!(read.iter().all(|frame| frame.bit_count == 32));
        // 40-byte header, 32-bit colors and the AND mask.
        assert_eq!(read[0].data.len(), 40 + 16 * 16 * 4 + 4 * 16);
    }

    #[test]
    fn a_malformed_ico_is_refused() {
        assert!(frames(&[0, 0, 1, 0, 1]).is_none());
        assert!(set_ico(Path::new("nope.exe"), &[0, 0, 1, 0, 1]).is_err());
    }

    #[test]
    fn a_copy_of_this_program_takes_the_icon() {
        // The running exe itself can't be written to; a copy of it can, as Arke does when it quits.
        let Ok(me) = std::env::current_exe() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("arke-exe-icon-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let copy = dir.join("arke.exe");
        if std::fs::copy(&me, &copy).is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let bytes = ico(&[(16, &picture(16)), (32, &picture(32))]);
        let patched = set_ico(&copy, &bytes);
        let exists = {
            let name = wide(copy.as_os_str());
            // SAFETY: `name` is a NUL-terminated path; the copy is only read.
            let module =
                unsafe { LoadLibraryExW(PCWSTR(name.as_ptr()), None, LOAD_LIBRARY_AS_DATAFILE) };
            match module {
                Ok(module) => {
                    // SAFETY: a loaded file's module; the icon group with id 1 is only looked up.
                    let found = unsafe {
                        windows::Win32::System::LibraryLoader::FindResourceExW(
                            Some(module),
                            RT_GROUP_ICON,
                            resource(1),
                            0,
                        )
                    };
                    // SAFETY: the handle came from LoadLibraryExW and isn't used after this.
                    let _ = unsafe { FreeLibrary(module) };
                    !found.0.is_null()
                }
                Err(_) => false,
            }
        };
        let _ = std::fs::remove_dir_all(&dir);
        assert!(patched.is_ok(), "the copy couldn't be patched: {patched:?}");
        assert!(exists, "the copy has no icon group after patching");
    }
}
