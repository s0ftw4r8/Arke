//! The app icon: the picture in the sidebar and on the About page, and the one Windows shows for
//! an Arke window (title bar, taskbar, Alt+Tab).
//!
//! The choice is one of the built-in marks, which are Arke's own mark in a few colorways, or a
//! picture file of the user's (several can be kept in the gallery). The mark in the window is
//! recolored from the PNG the app already embeds, so the built-in choices need no more files; a
//! chosen picture is decoded with the `image` crate, which also reads `.ico`.
//!
//! The pictures and the window icons are made on a background thread when the choice changes;
//! until they arrive the previous icon stays. The notification area's icon follows the choice too,
//! and so does the exe's own icon (the one File Explorer shows for `arke.exe`): that one can only
//! be written when Arke isn't running, so it is saved now and written in as Arke quits.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock};

use gpui::{App, Image, ImageFormat};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};

use crate::platform::sys;

/// Arke's mark at the two sizes the interface draws it: the sidebar's 16 px (at 2x) and the About
/// page's 48 px (at 2x).
const BASE_SMALL_PNG: &[u8] = include_bytes!("../assets/brand/arke-32.png");
const BASE_LARGE_PNG: &[u8] = include_bytes!("../assets/brand/arke-96.png");

/// A size the window icons are made at: Windows' large icon (title bar, Alt+Tab) and its small one.
const BIG_EDGE: u32 = 32;
const SMALL_EDGE: u32 = 16;
/// The sizes the exe's own icon holds: the taskbar, Alt+Tab, the title bar and File Explorer at
/// 100%-300% scaling, plus large icons (the set `tools/genicon` makes `arke.ico` with).
const EXE_EDGES: [u32; 10] = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];
/// The gallery draws its tiles with pictures this size.
const THUMB_EDGE: u32 = 64;

/// The built-in colorways of Arke's mark, in the order Settings lists them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AppIconPreset {
    /// Arke's own terracotta.
    #[default]
    Arke,
    /// Blue.
    Ocean,
    /// Green.
    Forest,
    /// Purple.
    Grape,
    /// Gray, for whoever wants the mark to stay out of the way.
    Graphite,
}

/// Every built-in choice.
pub(crate) const PRESETS: [AppIconPreset; 5] = [
    AppIconPreset::Arke,
    AppIconPreset::Ocean,
    AppIconPreset::Forest,
    AppIconPreset::Grape,
    AppIconPreset::Graphite,
];

impl AppIconPreset {
    /// How far this colorway turns the mark's colors, in degrees, and how much of its saturation
    /// it keeps. The terracotta is about 14°.
    const fn hue_shift(self) -> f32 {
        match self {
            Self::Arke | Self::Graphite => 0.,
            Self::Ocean => 196.,
            Self::Forest => 108.,
            Self::Grape => 250.,
        }
    }

    const fn saturation(self) -> f32 {
        match self {
            Self::Graphite => 0.,
            _ => 1.,
        }
    }
}

/// What the settings hold: a built-in colorway, or the user's own picture (which wins when set).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AppIcon {
    pub(crate) preset: AppIconPreset,
    pub(crate) custom: Option<PathBuf>,
}

impl AppIcon {
    /// The picture this choice stands for: a built-in mark, or the file.
    fn source(&self) -> IconSource {
        match &self.custom {
            Some(path) => IconSource::File(path.clone()),
            None => IconSource::Preset(self.preset),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum IconSource {
    Preset(AppIconPreset),
    File(PathBuf),
}

/// The pictures and window icons in use. Kept for the process's lifetime, replaced on a change.
struct Chosen {
    small: Arc<Image>,
    large: Arc<Image>,
    /// `WM_SETICON` handles, when the system makes them.
    big_icon: Option<isize>,
    small_icon: Option<isize>,
    /// The notification area's icon, handed to the tray (which owns it from then on).
    tray_icon: Option<isize>,
}

impl Chosen {
    /// Frees the window icons; the tray's stays, as the tray owns it once installed.
    fn destroy_window_icons(&self) {
        for icon in [self.big_icon, self.small_icon].into_iter().flatten() {
            sys::destroy_window_icon(icon);
        }
    }

    /// Frees every icon, for a choice that is never installed.
    fn destroy_all(&self) {
        self.destroy_window_icons();
        if let Some(icon) = self.tray_icon {
            sys::destroy_window_icon(icon);
        }
    }
}

static CHOSEN: RwLock<Option<Chosen>> = RwLock::new(None);
/// The choice the pictures were made from, and the gallery that came with it, so the same choice
/// isn't loaded twice.
static LOADED: Mutex<Option<(IconSource, Vec<PathBuf>)>> = Mutex::new(None);
/// Generated once per process: the gallery of the built-in marks.
static PRESET_THUMBS: LazyLock<Vec<Arc<Image>>> = LazyLock::new(|| {
    PRESETS
        .iter()
        .map(|&preset| {
            let rgba = preset_rgba(preset, THUMB_EDGE);
            Arc::new(png_image(&rgba, THUMB_EDGE))
        })
        .collect()
});
/// The pictures of the user's own icons, by file: made with the chosen one, drawn in the gallery.
static CUSTOM_THUMBS: LazyLock<RwLock<HashMap<PathBuf, Arc<Image>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
/// What the loaded pictures are for.
static GENERATION: AtomicU32 = AtomicU32::new(0);

/// The sidebar mark (32 px) and the About page's (96 px), once made.
pub(crate) fn marks() -> Option<(Arc<Image>, Arc<Image>)> {
    CHOSEN
        .read()
        .as_ref()
        .map(|chosen| (Arc::clone(&chosen.small), Arc::clone(&chosen.large)))
}

/// The picture of built-in choice `ix`, for the gallery.
pub(crate) fn preset_thumb(ix: usize) -> Option<Arc<Image>> {
    PRESET_THUMBS.get(ix).cloned()
}

/// The picture of one of the user's own icons, once it was read with the chosen one.
pub(crate) fn custom_thumb(path: &Path) -> Option<Arc<Image>> {
    CUSTOM_THUMBS.read().get(path).cloned()
}

/// Shows the current app icon on `window` (a window that just opened).
pub(crate) fn apply_to(window: &gpui::Window) {
    // Test windows aren't the system's (as `label_app_window` says): nothing to show an icon on.
    if cfg!(test) {
        return;
    }
    let (Some(hwnd), Some(chosen)) = (
        crate::shell::window_ref(window),
        CHOSEN.read().as_ref().map(|c| (c.big_icon, c.small_icon)),
    ) else {
        return;
    };
    let (Some(big), Some(small)) = chosen else {
        return;
    };
    sys::apply_window_icon(hwnd, big, small);
}

/// Makes the pictures for `icon` if they aren't made yet, and shows them on every window. Called
/// whenever the look is applied; doing nothing when the choice didn't change.
pub(crate) fn refresh(icon: &AppIcon, gallery: &[PathBuf], cx: &mut App) {
    let source = icon.source();
    let source_for_done = source.clone();
    let gallery: Vec<PathBuf> = gallery.to_vec();
    let needs_load = {
        let loaded = LOADED.lock();
        loaded.as_ref() != Some(&(source.clone(), gallery.clone()))
    };
    if !needs_load {
        return;
    }
    *LOADED.lock() = Some((source.clone(), gallery.clone()));
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    // A built-in mark with no gallery is decoded in a moment and installed at once, so a window
    // opens with its icon already right and nothing has to be refreshed later.
    if matches!(source, IconSource::Preset(_)) && gallery.is_empty() {
        if let Some(loaded) = load(&source, &gallery) {
            // The settings observer redraws every window for a change made in Settings, and a
            // window being opened draws the mark with its first frame: no repaint of every
            // window is needed here (and it could come in the middle of opening one).
            install(loaded, cx, false);
        }
        return;
    }
    let (tx, rx) = flume::bounded(1);
    crate::platform::spawn_thread("app-icon", move || {
        let _ = tx.send(load(&source, &gallery));
    });
    cx.spawn(async move |cx| {
        let Ok(loaded) = rx.recv_async().await else {
            return;
        };
        // A newer choice was made while this one was being read.
        if GENERATION.load(Ordering::Relaxed) != generation {
            if let Some(stale) = loaded {
                stale.destroy_icons();
            }
            return;
        }
        let Some(loaded) = loaded else {
            log::warn!("the app icon {source_for_done:?} couldn't be read; keeping the old one");
            return;
        };
        cx.update(|cx| install(loaded, cx, true));
    })
    .detach();
}

/// Puts a finished read in use: the marks, the window icons, the tray's icon, and the gallery's
/// pictures.
fn install(loaded: Loaded, cx: &mut App, repaint: bool) {
    let mut thumbs = loaded.thumbs;
    if let Some(chosen) = loaded.chosen {
        let tray_icon = chosen.tray_icon;
        let old = CHOSEN.write().replace(chosen);
        let (big, small) = CHOSEN
            .read()
            .as_ref()
            .map_or((None, None), |c| (c.big_icon, c.small_icon));
        apply_icons_to_windows(cx, big, small);
        if let Some(old) = old {
            old.destroy_window_icons();
        }
        if let Some(icon) = tray_icon {
            crate::platform::tray::set_icon(icon);
        }
        if !loaded.exe_icon.is_empty() {
            sys::set_exe_icon(&loaded.exe_icon);
        }
    }
    CUSTOM_THUMBS.write().extend(thumbs.drain(..));
    if repaint && !cfg!(test) {
        cx.refresh_windows();
    }
}

/// Shows the icons on every window that is open.
fn apply_icons_to_windows(cx: &mut App, big: Option<isize>, small: Option<isize>) {
    if cfg!(test) {
        return;
    }
    let (Some(big), Some(small)) = (big, small) else {
        return;
    };
    for handle in cx.windows() {
        if let Ok(Some(hwnd)) = handle.update(cx, |_, window, _| crate::shell::window_ref(window)) {
            sys::apply_window_icon(hwnd, big, small);
        }
    }
}

/// What a background read produced.
struct Loaded {
    chosen: Option<Chosen>,
    /// Pictures of the user's own icons, for the gallery.
    thumbs: Vec<(PathBuf, Arc<Image>)>,
    /// The exe's own icon as an `.ico`, saved and written into the exe as Arke quits.
    exe_icon: Vec<u8>,
}

impl Loaded {
    /// Frees the window and tray icons a read made, when it turned out too late to use them.
    fn destroy_icons(&self) {
        if let Some(chosen) = &self.chosen {
            chosen.destroy_all();
        }
    }
}

fn load(source: &IconSource, gallery: &[PathBuf]) -> Option<Loaded> {
    let rgba = picture(source)?;
    let small = square(&rgba, SMALL_EDGE);
    let large = square(&rgba, 96);
    // Test windows have no taskbar or notification area icons.
    let (big_icon, small_icon, tray_icon) = if cfg!(test) {
        (None, None, None)
    } else {
        let tray_edge = sys::tray_icon_edge();
        (
            sys::create_window_icon(BIG_EDGE, &square(&rgba, BIG_EDGE)),
            sys::create_window_icon(SMALL_EDGE, &square(&rgba, SMALL_EDGE)),
            sys::create_window_icon(tray_edge, &square(&rgba, tray_edge)),
        )
    };
    let chosen = Some(Chosen {
        small: Arc::new(png_image(&small, SMALL_EDGE)),
        large: Arc::new(png_image(&large, 96)),
        big_icon,
        small_icon,
        tray_icon,
    });
    let mut thumbs = Vec::with_capacity(gallery.len());
    for path in gallery {
        if let Some(rgba) = picture(&IconSource::File(path.clone())) {
            let edge = THUMB_EDGE;
            thumbs.push((
                path.clone(),
                Arc::new(png_image(&square(&rgba, edge), edge)),
            ));
        }
    }
    // Test processes have no exe of their own to change. The default mark is already the exe's
    // icon, so it is only saved once a choice of the user's was (to put it back).
    let exe_icon = if cfg!(test)
        || (matches!(source, IconSource::Preset(AppIconPreset::Arke)) && !sys::exe_icon_saved())
    {
        Vec::new()
    } else {
        exe_pictures(source, &rgba)
    };
    Some(Loaded {
        chosen,
        thumbs,
        exe_icon,
    })
}

/// The exe's own icon as an `.ico`: every size Windows asks for, from the chosen picture.
fn exe_pictures(source: &IconSource, rgba: &image::RgbaImage) -> Vec<u8> {
    let pictures: Vec<(u32, Vec<u8>)> = EXE_EDGES
        .iter()
        .map(|&edge| {
            let picture = match source {
                IconSource::Preset(preset) => preset_rgba(*preset, edge).into_raw(),
                IconSource::File(_) => square(rgba, edge),
            };
            (edge, picture)
        })
        .collect();
    let frames: Vec<(u32, &[u8])> = pictures
        .iter()
        .map(|(edge, picture)| (*edge, picture.as_slice()))
        .collect();
    sys::encode_exe_icon(&frames)
}

/// The chosen picture as straight-alpha RGBA at its own size.
fn picture(source: &IconSource) -> Option<image::RgbaImage> {
    match source {
        IconSource::Preset(preset) => Some(preset_rgba(*preset, 96)),
        IconSource::File(path) => {
            let bytes = std::fs::read(path).ok()?;
            let decoded = image::load_from_memory(&bytes).ok()?;
            Some(decoded.to_rgba8())
        }
    }
}

/// Arke's own mark, recolored for `preset`, at `edge` x `edge`.
fn preset_rgba(preset: AppIconPreset, edge: u32) -> image::RgbaImage {
    let base = if edge <= 40 {
        BASE_SMALL_PNG
    } else {
        BASE_LARGE_PNG
    };
    let picture = image::load_from_memory(base).map_or_else(
        |_| image::RgbaImage::new(edge, edge),
        |picture| picture.to_rgba8(),
    );
    let mut picture = image::RgbaImage::from_raw(edge, edge, square(&picture, edge))
        .unwrap_or_else(|| image::RgbaImage::new(edge, edge));
    recolor(&mut picture, preset);
    picture
}

/// Turns every pixel's hue and saturation, keeping its lightness and alpha. Pure.
fn recolor(picture: &mut image::RgbaImage, preset: AppIconPreset) {
    let shift = preset.hue_shift();
    let saturation = preset.saturation();
    for pixel in picture.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let (h, s, l) = rgb_to_hsl(r, g, b);
        let (r, g, b) = hsl_to_rgb((h + shift) % 360., s * saturation, l);
        *pixel = image::Rgba([r, g, b, a]);
    }
}

/// The picture fitted into an `edge` x `edge` square: scaled down whole, centered, transparent
/// around it, so no picture is stretched out of shape.
fn square(picture: &image::RgbaImage, edge: u32) -> Vec<u8> {
    let (w, h) = picture.dimensions();
    if w == 0 || h == 0 {
        return vec![0; (edge * edge * 4) as usize];
    }
    let scale = (edge as f32 / w as f32).min(edge as f32 / h as f32);
    let to_w = ((w as f32 * scale).round() as u32).max(1);
    let to_h = ((h as f32 * scale).round() as u32).max(1);
    let resized =
        image::imageops::resize(picture, to_w, to_h, image::imageops::FilterType::Lanczos3);
    let mut out = image::RgbaImage::new(edge, edge);
    let x = (edge - to_w) / 2;
    let y = (edge - to_h) / 2;
    image::imageops::overlay(&mut out, &resized, i64::from(x), i64::from(y));
    out.into_raw()
}

/// Encodes straight-alpha RGBA as a PNG for GPUI to draw.
fn png_image(rgba: &[u8], edge: u32) -> Image {
    let mut bytes = Vec::new();
    let picture = image::RgbaImage::from_raw(edge, edge, rgba.to_vec())
        .unwrap_or_else(|| image::RgbaImage::new(edge, edge));
    if let Err(err) = image::DynamicImage::ImageRgba8(picture).write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    ) {
        log::warn!("couldn't encode the app icon: {err}");
        return Image::from_bytes(ImageFormat::Png, Vec::new());
    }
    Image::from_bytes(ImageFormat::Png, bytes)
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (r, g, b) = (
        f32::from(r) / 255.,
        f32::from(g) / 255.,
        f32::from(b) / 255.,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = max.midpoint(min);
    if (max - min).abs() < f32::EPSILON {
        return (0., 0., l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2. - max - min)
    } else {
        d / (max + min)
    };
    let h = if (max - r).abs() < f32::EPSILON {
        (g - b) / d + if g < b { 6. } else { 0. }
    } else if (max - g).abs() < f32::EPSILON {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    };
    (h * 60., s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    if s <= f32::EPSILON {
        let v = (l * 255.).round().clamp(0., 255.) as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 { l * (1. + s) } else { l + s - l * s };
    let p = 2. * l - q;
    let channel = |mut t: f32| {
        if t < 0. {
            t += 1.;
        }
        if t > 1. {
            t -= 1.;
        }
        let v = if t < 1. / 6. {
            p + (q - p) * 6. * t
        } else if t < 1. / 2. {
            q
        } else if t < 2. / 3. {
            p + (q - p) * (2. / 3. - t) * 6.
        } else {
            p
        };
        (v * 255.).round().clamp(0., 255.) as u8
    };
    let h = h / 360.;
    (channel(h + 1. / 3.), channel(h), channel(h - 1. / 3.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_marks_keep_their_size_and_alpha() {
        for preset in PRESETS {
            let mark = preset_rgba(preset, SMALL_EDGE);
            assert_eq!(mark.dimensions(), (SMALL_EDGE, SMALL_EDGE));
            assert!(mark.pixels().any(|p| p.0[3] > 0), "{preset:?} is empty");
        }
    }

    #[test]
    fn graphite_is_gray_and_ocean_is_blue() {
        let graphite = preset_rgba(AppIconPreset::Graphite, 32);
        let pixel = graphite
            .pixels()
            .find(|p| p.0[3] == 255)
            .expect("an opaque pixel");
        let (r, g, b) = (pixel.0[0], pixel.0[1], pixel.0[2]);
        assert!(
            r.abs_diff(g) < 3 && g.abs_diff(b) < 3,
            "graphite is {r},{g},{b}"
        );
        let ocean = preset_rgba(AppIconPreset::Ocean, 32);
        let blue = ocean
            .pixels()
            .filter(|p| p.0[3] == 255)
            .max_by_key(|p| u16::from(p.0[2]) - u16::from(p.0[0]))
            .expect("an opaque pixel");
        assert!(blue.0[2] > blue.0[0], "ocean has no blue: {blue:?}");
    }

    #[test]
    fn a_non_square_picture_is_centered_not_stretched() {
        let mut picture = image::RgbaImage::new(40, 20);
        for pixel in picture.pixels_mut() {
            *pixel = image::Rgba([255, 0, 0, 255]);
        }
        let square = square(&picture, 32);
        let at = |x: u32, y: u32| square[((y * 32 + x) * 4) as usize + 3];
        assert_eq!(at(16, 16), 255, "the middle is the picture");
        assert_eq!(at(0, 0), 0, "the corners are transparent");
    }

    #[test]
    fn graphites_gray_survives_the_round_trip() {
        for v in [0u8, 40, 128, 200, 255] {
            let (h, s, l) = rgb_to_hsl(v, v, v);
            assert_eq!(s, 0.);
            let (r, g, b) = hsl_to_rgb(h, s, l);
            assert_eq!((r, g, b), (v, v, v));
        }
    }

    #[test]
    fn no_choice_means_the_embedded_mark() {
        // Before any settings are read the app draws the mark it ships with: `marks` is `None`
        // then and `brand` falls back to its own copy.
        assert_eq!(
            AppIcon::default(),
            AppIcon {
                preset: AppIconPreset::Arke,
                custom: None
            }
        );
    }
}
