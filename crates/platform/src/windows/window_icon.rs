//! The icon Windows shows for one of Arke's windows: the title bar, the taskbar and Alt+Tab.
//!
//! The exe's own icon, the one Explorer shows for `arke.exe`, is a resource in the exe; it is
//! written when Arke quits (`exe_icon.rs`), since a running program's image can't be changed. A
//! window's icon is its own (`WM_SETICON`) and can be set from any picture. Icons are made from
//! straight-alpha RGBA, or loaded from an `.ico` file (which keeps its several sizes), and the
//! caller keeps the [`WindowIcon`] alive for as long as a window shows it.

use std::path::Path;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, HICON, ICONINFO, IMAGE_ICON, LR_LOADFROMFILE, LoadImageW,
    SendMessageW, WM_SETICON,
};
use windows::core::BOOL;

use arke_core::wide;

/// `WM_SETICON`'s two sizes: the large one (title bar, Alt+Tab) and the small one (title bar at
/// 100% and the taskbar's notification area).
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;

/// A window icon made here, which the window procedure shows but doesn't own: destroy it with
/// [`WindowIcon::destroy`] once no window uses it.
#[derive(Debug)]
pub struct WindowIcon(HICON);

impl WindowIcon {
    /// An icon from straight-alpha RGBA, `edge` x `edge` pixels.
    pub fn from_rgba(edge: u32, rgba: &[u8]) -> Option<Self> {
        let side = i32::try_from(edge).ok()?;
        if side <= 0 || rgba.len() != (edge * edge * 4) as usize {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: u32::try_from(std::mem::size_of::<BITMAPINFOHEADER>()).ok()?,
                biWidth: side,
                // Negative: the rows are stored top-down, as RGBA is.
                biHeight: -side,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: `info` describes a 32-bit top-down DIB, and `bits` is a valid out pointer.
        let color = unsafe {
            CreateDIBSection(
                None,
                &raw const info,
                DIB_RGB_COLORS,
                &raw mut bits,
                None,
                0,
            )
        }
        .ok()?;
        if bits.is_null() {
            // SAFETY: a bitmap made just above and not used anywhere else.
            let _deleted = unsafe { DeleteObject(HGDIOBJ(color.0)) };
            return None;
        }
        // Color channels are stored as B, G, R, A; RGBA is R, G, B, A.
        // SAFETY: `bits` points to `edge * edge * 4` bytes, the size of `rgba`.
        unsafe {
            let dst = std::slice::from_raw_parts_mut(bits.cast::<u8>(), rgba.len());
            for (to, from) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(rgba.as_chunks::<4>().0)
            {
                to.copy_from_slice(&[from[2], from[1], from[0], from[3]]);
            }
        }
        // The mask is all zeroes: with a 32-bit color bitmap the alpha channel is the shape, and
        // some shell surfaces still read the mask.
        let mask_stride = edge.div_ceil(8).div_ceil(4) * 4;
        let mask_bits = vec![0u8; (mask_stride * edge) as usize];
        // SAFETY: a 1-bit bitmap of the sizes given; the bits pointer is valid for the call.
        let mask = unsafe {
            CreateBitmap(
                side,
                side,
                1,
                1,
                Some(mask_bits.as_ptr().cast::<std::ffi::c_void>()),
            )
        };
        if mask.0.is_null() {
            // SAFETY: the color bitmap made above, owned only here.
            let _deleted = unsafe { DeleteObject(HGDIOBJ(color.0)) };
            return None;
        }
        let info = ICONINFO {
            fIcon: BOOL(1),
            hbmMask: mask,
            hbmColor: color,
            ..Default::default()
        };
        // SAFETY: `info` refers to the two bitmaps just made; both are deleted below.
        let icon = unsafe { CreateIconIndirect(&raw const info) };
        // SAFETY: both bitmaps were made here and are not used after this call.
        let _deleted_mask = unsafe { DeleteObject(HGDIOBJ(mask.0)) };
        // SAFETY: the color bitmap was made here and is not used after this call either.
        let _deleted_color = unsafe { DeleteObject(HGDIOBJ(color.0)) };
        let icon = icon.ok()?;
        Some(Self(icon))
    }

    /// The first picture of an `.ico` file at `edge` pixels, keeping the file's own alpha. Any
    /// other picture format is decoded by [`Self::from_image_file`].
    pub fn from_ico_file(path: &Path, edge: u32) -> Option<Self> {
        let name = wide(path.as_os_str());
        let side = i32::try_from(edge).ok()?;
        // SAFETY: `name` is a NUL-terminated path; the returned icon is owned by the caller.
        let icon = unsafe {
            LoadImageW(
                None,
                windows::core::PCWSTR(name.as_ptr()),
                IMAGE_ICON,
                side,
                side,
                LR_LOADFROMFILE,
            )
        }
        .ok()?;
        Some(Self(HICON(icon.0)))
    }

    /// An icon from a picture file of any format Arke decodes (PNG, JPEG, BMP, GIF, WebP, TIFF,
    /// ICO), scaled to `edge` x `edge`.
    pub fn from_image_file(path: &Path, edge: u32) -> Option<Self> {
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ico"))
            && let Some(icon) = Self::from_ico_file(path, edge)
        {
            return Some(icon);
        }
        let bytes = std::fs::read(path).ok()?;
        let image = image::load_from_memory(&bytes).ok()?;
        let rgba = image::imageops::resize(
            &image.to_rgba8(),
            edge,
            edge,
            image::imageops::FilterType::Lanczos3,
        );
        Self::from_rgba(edge, rgba.as_raw())
    }

    /// Gives this icon to `window`: the same picture as its large and small icon.
    pub fn apply_to(&self, window: isize) {
        apply_icons(window, self.raw(), self.raw());
    }

    /// Frees the icon. Only once no window shows it any more.
    pub fn destroy(self) {
        // SAFETY: the handle was made by this module and is freed exactly once, here.
        unsafe { DestroyIcon(self.0).ok() };
    }

    /// The handle, for keeping it in a list of icons in use.
    pub fn raw(&self) -> isize {
        self.0.0 as isize
    }
}

/// Gives the icon `icon` (from [`WindowIcon::raw`]) to the window `window`.
pub fn apply_icon(window: isize, icon: isize) {
    apply_icons(window, icon, icon);
}

/// Gives `big` to `window`'s large icon (title bar, Alt+Tab) and `small` to its small one.
pub fn apply_icons(window: isize, big: isize, small: isize) {
    let hwnd = HWND(window as *mut std::ffi::c_void);
    for (kind, icon) in [(ICON_BIG, big), (ICON_SMALL, small)] {
        // SAFETY: `hwnd` is a window of this process, and the icons stay alive while the caller
        // keeps them (the window procedure doesn't take ownership).
        unsafe {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(windows::Win32::Foundation::WPARAM(kind)),
                Some(windows::Win32::Foundation::LPARAM(icon)),
            );
        }
    }
}

/// Turns an owned icon into one that is never destroyed: for the process's lifetime, where the
/// icon is reused every time a window opens.
pub fn leak_icon(icon: WindowIcon) -> isize {
    icon.raw()
}

/// Frees an icon by handle (from [`WindowIcon::raw`]).
pub fn destroy_icon(icon: isize) {
    WindowIcon(HICON(icon as *mut std::ffi::c_void)).destroy();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_made_icon_can_be_destroyed() {
        let rgba = [0x80u8; 16 * 16 * 4];
        let icon = WindowIcon::from_rgba(16, &rgba).expect("a 16x16 icon");
        icon.destroy();
    }

    #[test]
    fn a_wrong_sized_buffer_makes_no_icon() {
        assert!(WindowIcon::from_rgba(16, &[0u8; 10]).is_none());
        assert!(WindowIcon::from_rgba(0, &[]).is_none());
    }
}
