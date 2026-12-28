//! Device frames ("skins") from the Android SDK: parse `<skin>/layout`, decode the frame art
//! (`back.webp` / `back.png` / bezel PNGs), composite a live screen frame into the frame and map
//! pointer coordinates back to device pixels.

use std::path::{Path, PathBuf};

use image::RgbaImage;
use image::imageops::FilterType;

use crate::device::RawFrame;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkinLayout {
    pub dir: PathBuf,
    pub layout_width: u32,
    pub layout_height: u32,
    pub display_width: u32,
    pub display_height: u32,
    pub offset_x: u32,
    pub offset_y: u32,
    pub corner_radius: u32,
    pub background: PathBuf,
    pub foreground: Option<PathBuf>,
}

#[derive(Debug)]
enum Entry {
    Value(String),
    Block(Vec<(String, Entry)>),
}

type Block = Vec<(String, Entry)>;

fn tokenize(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == '{' || c == '}' {
            tokens.push(if c == '{' { "{" } else { "}" });
            i += 1;
        } else {
            let start = i;
            while i < bytes.len() {
                let ch = bytes[i] as char;
                if ch.is_ascii_whitespace() || ch == '{' || ch == '}' {
                    break;
                }
                i += 1;
            }
            tokens.push(&text[start..i]);
        }
    }
    tokens
}

fn parse_block(tokens: &[&str], pos: &mut usize) -> Block {
    let mut entries = Vec::new();
    while *pos < tokens.len() {
        let key = tokens[*pos];
        *pos += 1;
        if key == "}" {
            break;
        }
        if key == "{" {
            let _ = parse_block(tokens, pos);
            continue;
        }
        if *pos < tokens.len() && tokens[*pos] == "{" {
            *pos += 1;
            let block = parse_block(tokens, pos);
            entries.push((key.to_string(), Entry::Block(block)));
        } else if *pos < tokens.len() {
            let value = tokens[*pos];
            *pos += 1;
            entries.push((key.to_string(), Entry::Value(value.to_string())));
        }
    }
    entries
}

fn block<'a>(entries: &'a [(String, Entry)], key: &str) -> Option<&'a Block> {
    entries.iter().find_map(|(name, entry)| match entry {
        Entry::Block(b) if name == key => Some(b),
        _ => None,
    })
}

fn value<'a>(entries: &'a [(String, Entry)], key: &str) -> Option<&'a str> {
    entries.iter().find_map(|(name, entry)| match entry {
        Entry::Value(v) if name == key => Some(v.as_str()),
        _ => None,
    })
}

fn number(entries: &[(String, Entry)], key: &str) -> Option<u32> {
    value(entries, key)?.parse().ok()
}

fn child_blocks(entries: &[(String, Entry)]) -> Vec<(&str, &Block)> {
    entries
        .iter()
        .filter_map(|(name, entry)| match entry {
            Entry::Block(b) => Some((name.as_str(), b)),
            _ => None,
        })
        .collect()
}

impl SkinLayout {
    /// Parse `<dir>/layout`. When the file has several `layouts` blocks, pick one matching the
    /// device orientation (`landscape` when `device_landscape`), otherwise the only/first one.
    pub fn parse(dir: &Path, device_landscape: bool) -> Result<SkinLayout, String> {
        let layout_path = dir.join("layout");
        let text = std::fs::read_to_string(&layout_path)
            .map_err(|e| format!("cannot read {}: {e}", layout_path.display()))?;
        let tokens = tokenize(&text);
        let mut pos = 0;
        let root = parse_block(&tokens, &mut pos);
        let parts = block(&root, "parts").ok_or("skin layout has no `parts` block")?;
        let device = block(parts, "device").ok_or("skin layout has no `device` part")?;
        let display =
            block(device, "display").ok_or("skin layout has no `device.display` block")?;
        let display_width = number(display, "width").ok_or("skin display has no width")?;
        let display_height = number(display, "height").ok_or("skin display has no height")?;
        let corner_radius = number(display, "corner_radius").unwrap_or(0);
        let layouts = block(&root, "layouts").ok_or("skin layout has no `layouts` block")?;
        let candidates = child_blocks(layouts);
        if candidates.is_empty() {
            return Err("skin layout has no layout entries".into());
        }
        let chosen = candidates
            .iter()
            .find(|(_, b)| {
                let w = number(b, "width").unwrap_or(0);
                let h = number(b, "height").unwrap_or(0);
                (w > h) == device_landscape && w != h
            })
            .or_else(|| candidates.first())
            .ok_or("skin layout has no usable layout")?;
        let layout_name = chosen.0;
        let layout = chosen.1;
        let layout_width = number(layout, "width").ok_or("skin layout has no width")?;
        let layout_height = number(layout, "height").ok_or("skin layout has no height")?;
        let part1 = block(layout, "part1").ok_or("skin layout has no part1")?;
        let part2 = block(layout, "part2").ok_or("skin layout has no part2")?;
        let part1_name = value(part1, "name").unwrap_or(layout_name);
        let offset_x = number(part2, "x").unwrap_or(0);
        let offset_y = number(part2, "y").unwrap_or(0);
        let part1_block = block(parts, part1_name)
            .or_else(|| block(parts, layout_name))
            .ok_or_else(|| format!("skin layout has no `parts.{part1_name}` block"))?;
        let background_block =
            block(part1_block, "background").ok_or("skin part has no background")?;
        let background_name =
            value(background_block, "image").ok_or("skin background has no image")?;
        let foreground = block(part1_block, "foreground")
            .and_then(|fg| value(fg, "mask"))
            .map(|name| dir.join(name));
        Ok(SkinLayout {
            dir: dir.to_path_buf(),
            layout_width,
            layout_height,
            display_width,
            display_height,
            offset_x,
            offset_y,
            corner_radius,
            background: dir.join(background_name),
            foreground,
        })
    }
}

pub struct Skin {
    pub layout: SkinLayout,
    background: RgbaImage,
    foreground: Option<RgbaImage>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComposedFrame {
    pub width: u32,
    pub height: u32,
    /// Straight RGBA8, `width * height * 4` bytes, in the device's orientation.
    pub rgba: Vec<u8>,
    /// Screen area inside the composited preview, as fractions (x, y, w, h) of the image.
    pub screen_rect: (f32, f32, f32, f32),
    /// Device screen size in pixels (the coordinates `pointer_to_device` returns).
    pub device: (u32, u32),
    /// True when the skin had to be rotated to match the device orientation.
    pub rotated: bool,
}

impl ComposedFrame {
    /// Map a pointer position (normalized 0..1 over the preview image) to device pixels.
    /// Returns `None` when the pointer is on the bezel outside the screen.
    pub fn pointer_to_device(&self, nx: f32, ny: f32) -> Option<(i32, i32)> {
        let (rx, ry, rw, rh) = self.screen_rect;
        if rw <= 0.0 || rh <= 0.0 || self.device.0 == 0 || self.device.1 == 0 {
            return None;
        }
        let u = (nx - rx) / rw;
        let v = (ny - ry) / rh;
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return None;
        }
        let (dw, dh) = self.device;
        Some((
            (u * (dw - 1) as f32).round() as i32,
            (v * (dh - 1) as f32).round() as i32,
        ))
    }
}

/// Number of pixels to skip at the start and end of each row of a `dw x dh` rectangle so the
/// drawn area is clipped to a rounded rectangle of `radius` pixels. The skin layout's
/// `display.corner_radius` describes the physical display's rounded corners; without this clip
/// the square screen corners peek out past the bezel artwork.
fn corner_insets(dw: usize, dh: usize, radius: f32) -> Vec<u32> {
    let r = radius.max(0.0).min(dw as f32 / 2.0).min(dh as f32 / 2.0);
    let mut insets = vec![0u32; dh];
    if r <= 0.0 {
        return insets;
    }
    for (y, inset) in insets.iter_mut().enumerate() {
        let py = y as f32 + 0.5;
        let dy = if py < r {
            r - py
        } else if py > dh as f32 - r {
            py - (dh as f32 - r)
        } else {
            continue;
        };
        let inside = (r * r - dy * dy).max(0.0).sqrt();
        *inset = ((r - inside).ceil() as u32).min(dw as u32 / 2);
    }
    insets
}

/// Reusable renderer for live frames of one skin: caches the resized background and foreground
/// overlay and scales each screen frame with a box filter, so repeated frames are fast enough
/// for live preview (the one-shot `Skin::compose` re-resizes the whole bezel every time).
pub struct SkinRenderer {
    skin: Skin,
    cached_height: Option<u32>,
    prepared: Option<PreparedSkin>,
}

struct PreparedSkin {
    cw: u32,
    ch: u32,
    dx: i32,
    dy: i32,
    dw: u32,
    dh: u32,
    background: Vec<u8>,
    /// Non-transparent foreground pixels as (canvas byte offset, RGBA).
    foreground: Vec<(usize, [u8; 4])>,
    /// Per-row horizontal inset (in destination pixels) for the rounded display corners.
    insets: Vec<u32>,
    screen_rect: (f32, f32, f32, f32),
}

impl SkinRenderer {
    pub fn new(skin: Skin) -> Self {
        SkinRenderer {
            skin,
            cached_height: None,
            prepared: None,
        }
    }

    pub fn skin(&self) -> &Skin {
        &self.skin
    }

    fn prepare(&mut self, target_height: u32) {
        let layout = &self.skin.layout;
        let scale = target_height as f32 / layout.layout_height.max(1) as f32;
        let cw = ((layout.layout_width as f32 * scale).round() as u32).max(1);
        let ch = target_height;
        let dx = (layout.offset_x as f32 * scale).round() as i32;
        let dy = (layout.offset_y as f32 * scale).round() as i32;
        let dw = ((layout.display_width as f32 * scale).round() as u32).max(1);
        let dh = ((layout.display_height as f32 * scale).round() as u32).max(1);
        let background =
            image::imageops::resize(&self.skin.background, cw, ch, FilterType::Triangle).into_raw();
        let radius = layout.corner_radius as f32 * (dw as f32 / layout.display_width.max(1) as f32);
        let insets = corner_insets(dw as usize, dh as usize, radius);
        let mut foreground = Vec::new();
        if let Some(fg) = &self.skin.foreground {
            let resized = if fg.dimensions() == (dw, dh) {
                fg.clone()
            } else {
                image::imageops::resize(fg, dw, dh, FilterType::Triangle)
            };
            let raw = resized.as_raw();
            for y in 0..dh as i32 {
                let cy = dy + y;
                if cy < 0 || cy >= ch as i32 {
                    continue;
                }
                // Clip the mask to the rounded display: outside it the background frame
                // already has the correct bezel art, and drawing the mask's own slightly
                // different bezel ring over it leaves seams in the corners.
                let inset = insets.get(y as usize).copied().unwrap_or(0) as i32;
                for x in inset..(dw as i32 - inset).max(0) {
                    let cx = dx + x;
                    if cx < 0 || cx >= cw as i32 {
                        continue;
                    }
                    let s = ((y as u32 * dw + x as u32) * 4) as usize;
                    let alpha = raw[s + 3];
                    if alpha != 0 {
                        let d = ((cy as u32 * cw + cx as u32) * 4) as usize;
                        foreground.push((d, [raw[s], raw[s + 1], raw[s + 2], alpha]));
                    }
                }
            }
        }
        let screen_rect = (
            dx as f32 / cw as f32,
            dy as f32 / ch as f32,
            dw as f32 / cw as f32,
            dh as f32 / ch as f32,
        );
        self.prepared = Some(PreparedSkin {
            cw,
            ch,
            dx,
            dy,
            dw,
            dh,
            background,
            foreground,
            insets,
            screen_rect,
        });
        self.cached_height = Some(target_height);
    }

    /// Compose a live frame into the skin at `target_height`. Portrait frames take the fast
    /// cached path; frames that need rotating fall back to `Skin::compose`.
    pub fn render(
        &mut self,
        frame: &RawFrame,
        target_height: u32,
    ) -> Result<ComposedFrame, String> {
        let target_height = target_height.clamp(120, 4096);
        let display_landscape = self.skin.layout.display_width > self.skin.layout.display_height;
        let device_landscape = frame.width > frame.height;
        let square = frame.width == frame.height
            || self.skin.layout.display_width == self.skin.layout.display_height;
        let k: u8 = if square || device_landscape == display_landscape {
            0
        } else if !display_landscape {
            1
        } else {
            3
        };
        if k != 0 {
            return self.skin.compose(frame, target_height);
        }
        if self.cached_height != Some(target_height) {
            self.prepare(target_height);
        }
        let prepared = self.prepared.as_ref().ok_or("skin is not prepared")?;
        let mut canvas = prepared.background.clone();
        blit_downscale(
            &frame.rgba,
            frame.width as usize,
            frame.height as usize,
            &mut canvas,
            prepared.cw as usize,
            prepared.ch as usize,
            prepared.dx,
            prepared.dy,
            prepared.dw as usize,
            prepared.dh as usize,
            &prepared.insets,
        );
        for (offset, rgba) in &prepared.foreground {
            blend_pixel(&mut canvas, *offset, *rgba);
        }
        Ok(ComposedFrame {
            width: prepared.cw,
            height: prepared.ch,
            rgba: canvas,
            screen_rect: prepared.screen_rect,
            device: (frame.width, frame.height),
            rotated: false,
        })
    }
}

/// Box-filter downscale `src` (sw x sh RGBA) into the `dw x dh` rectangle at (`dx`, `dy`) of
/// `dst` (cw x ch RGBA). Averages all covered source pixels, which keeps text crisp when the
/// preview is several times smaller than the device screen.
#[allow(clippy::too_many_arguments)]
fn blit_downscale(
    src: &[u8],
    sw: usize,
    sh: usize,
    dst: &mut [u8],
    cw: usize,
    ch: usize,
    dx: i32,
    dy: i32,
    dw: usize,
    dh: usize,
    insets: &[u32],
) {
    if dw == 0 || dh == 0 || sw == 0 || sh == 0 {
        return;
    }
    if src.len() < sw * sh * 4 || dst.len() < cw * ch * 4 {
        return;
    }
    let spans = |dst_len: usize, src_len: usize| -> Vec<(usize, usize)> {
        (0..dst_len)
            .map(|i| {
                let a = ((i as u64 * src_len as u64) / dst_len as u64) as usize;
                let b = ((((i as u64 + 1) * src_len as u64).saturating_sub(1)) / dst_len as u64 + 1)
                    as usize;
                (a.min(src_len - 1), b.clamp(a + 1, src_len))
            })
            .collect()
    };
    let xs = spans(dw, sw);
    let ys = spans(dh, sh);
    for (yi, &(y0, y1)) in ys.iter().enumerate() {
        let cy = dy + yi as i32;
        if cy < 0 || cy >= ch as i32 {
            continue;
        }
        let ny = (y1 - y0) as u32;
        let row_base = cy as usize * cw * 4;
        let inset = insets.get(yi).copied().unwrap_or(0) as usize;
        for (xi, &(x0, x1)) in xs.iter().enumerate() {
            if xi < inset || xi >= dw.saturating_sub(inset) {
                continue;
            }
            let cx = dx + xi as i32;
            if cx < 0 || cx >= cw as i32 {
                continue;
            }
            let nx = (x1 - x0) as u32;
            let count = nx * ny;
            let (mut r, mut g, mut b, mut a) = (0u32, 0u32, 0u32, 0u32);
            for sy in y0..y1 {
                let mut i = (sy * sw + x0) * 4;
                for _ in x0..x1 {
                    r += src[i] as u32;
                    g += src[i + 1] as u32;
                    b += src[i + 2] as u32;
                    a += src[i + 3] as u32;
                    i += 4;
                }
            }
            let half = count / 2;
            let d = row_base + cx as usize * 4;
            dst[d] = ((r + half) / count).min(255) as u8;
            dst[d + 1] = ((g + half) / count).min(255) as u8;
            dst[d + 2] = ((b + half) / count).min(255) as u8;
            dst[d + 3] = ((a + half) / count).min(255) as u8;
        }
    }
}

/// Blend a foreground-mask RGBA pixel over a canvas pixel without changing the canvas alpha.
/// The existing alpha is the phone silhouette (background or screen); a mask sample that lies
/// outside it must not add new opaque pixels (which would show as square corner artefacts).
fn blend_pixel(canvas: &mut [u8], offset: usize, rgba: [u8; 4]) {
    let sa = rgba[3] as u32;
    let da = canvas[offset + 3] as u32;
    if sa == 0 || da == 0 {
        return;
    }
    if sa == 255 {
        canvas[offset] = rgba[0];
        canvas[offset + 1] = rgba[1];
        canvas[offset + 2] = rgba[2];
        return;
    }
    let inv = 255 - sa;
    for c in 0..3 {
        canvas[offset + c] =
            ((rgba[c] as u32 * sa + canvas[offset + c] as u32 * inv + 127) / 255) as u8;
    }
}

/// Some Wear OS round skins ship a square plate of dark background pixels around the circular
/// watch bezel (e.g. `wearos_small_round/device_bezel.png`). In the emulator that plate is just
/// the window backdrop; trim it to the circular watch so previews show a round watch instead of
/// a large dark square.
fn has_round_watch_plate(background: &RgbaImage) -> bool {
    let (w, h) = background.dimensions();
    if w != h || w == 0 {
        return false;
    }
    let corners = [
        background.get_pixel(0, 0),
        background.get_pixel(w - 1, 0),
        background.get_pixel(0, h - 1),
        background.get_pixel(w - 1, h - 1),
    ];
    let base = corners[0].0;
    corners.iter().all(|c| {
        let [r, g, b, a] = c.0;
        a > 200
            && r.max(g).max(b) <= 90
            && r.abs_diff(base[0]) <= 6
            && g.abs_diff(base[1]) <= 6
            && b.abs_diff(base[2]) <= 6
    })
}

fn trim_round_watch_plate(background: &mut RgbaImage) {
    let (w, h) = background.dimensions();
    let base = background.get_pixel(0, 0).0;
    let cx = (w as f32 - 1.0) / 2.0;
    let cy = (h as f32 - 1.0) / 2.0;
    let mut r_outer = 0.0f32;
    for y in 0..h {
        for x in 0..w {
            let p = background.get_pixel(x, y).0;
            if p[3] < 10 {
                continue;
            }
            let diff = p[0]
                .abs_diff(base[0])
                .max(p[1].abs_diff(base[1]))
                .max(p[2].abs_diff(base[2]));
            if diff > 4 {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let r = (dx * dx + dy * dy).sqrt();
                if r > r_outer {
                    r_outer = r;
                }
            }
        }
    }
    if r_outer <= 0.0 {
        return;
    }
    let cutoff = r_outer + 1.0;
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let r = (dx * dx + dy * dy).sqrt();
            if r >= cutoff {
                background.get_pixel_mut(x, y).0 = [0, 0, 0, 0];
            } else if r > cutoff - 1.0 {
                let p = background.get_pixel_mut(x, y);
                let fade = (cutoff - r).clamp(0.0, 1.0);
                p.0[3] = (p.0[3] as f32 * fade).round() as u8;
            }
        }
    }
}

fn load_rgba(path: &Path) -> Result<RgbaImage, String> {
    let image = image::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(image.to_rgba8())
}

impl Skin {
    /// Load a skin directory for a screen of `device_size`. Layouts with several orientations
    /// prefer the block matching the device orientation.
    pub fn load(dir: &Path, device_size: (u32, u32)) -> Result<Skin, String> {
        let mut layout = SkinLayout::parse(dir, device_size.0 > device_size.1)?;
        let background = load_rgba(&layout.background)?;
        let mut background =
            if background.dimensions() != (layout.layout_width, layout.layout_height) {
                image::imageops::resize(
                    &background,
                    layout.layout_width,
                    layout.layout_height,
                    FilterType::Triangle,
                )
            } else {
                background
            };
        let foreground = match &layout.foreground {
            Some(path) if path.is_file() => {
                let mask = load_rgba(path)?;
                Some(
                    if mask.dimensions() != (layout.display_width, layout.display_height) {
                        image::imageops::resize(
                            &mask,
                            layout.display_width,
                            layout.display_height,
                            FilterType::Triangle,
                        )
                    } else {
                        mask
                    },
                )
            }
            _ => None,
        };
        let round_watch = layout.display_width == layout.display_height
            && foreground.is_some()
            && has_round_watch_plate(&background);
        if round_watch {
            layout.corner_radius = layout.display_width / 2;
            trim_round_watch_plate(&mut background);
        }
        Ok(Skin {
            layout,
            background,
            foreground,
        })
    }

    /// Rotate `rgba` (w x h) clockwise by `steps` quarter turns.
    fn rotate_cw(rgba: &[u8], w: u32, h: u32, steps: u8) -> (Vec<u8>, u32, u32) {
        let steps = steps % 4;
        if steps == 0 || w == 0 || h == 0 {
            return (rgba.to_vec(), w, h);
        }
        let (dw, dh) = if steps % 2 == 1 { (h, w) } else { (w, h) };
        let mut out = vec![0u8; rgba.len()];
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = match steps {
                    1 => (h - 1 - y, x),
                    2 => (w - 1 - x, h - 1 - y),
                    _ => (y, w - 1 - x),
                };
                let src = ((y * w + x) * 4) as usize;
                let dst = ((dy * dw + dx) * 4) as usize;
                out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
            }
        }
        (out, dw, dh)
    }

    #[allow(clippy::too_many_arguments)]
    fn over(
        canvas: &mut [u8],
        cw: u32,
        ch: u32,
        src: &RgbaImage,
        x0: i32,
        y0: i32,
        only_over_existing: bool,
        clip_insets: Option<&[u32]>,
    ) {
        let (sw, sh) = src.dimensions();
        let raw = src.as_raw();
        for y in 0..sh as i32 {
            let cy = y0 + y;
            if cy < 0 || cy >= ch as i32 {
                continue;
            }
            let inset = clip_insets
                .and_then(|insets| insets.get(y as usize).copied())
                .unwrap_or(0);
            for x in inset as i32..(sw as i32 - inset as i32).max(0) {
                let cx = x0 + x;
                if cx < 0 || cx >= cw as i32 {
                    continue;
                }
                let s = ((y as u32 * sw + x as u32) * 4) as usize;
                let sa = raw[s + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let d = ((cy as u32 * cw + cx as u32) * 4) as usize;
                if only_over_existing {
                    let da = canvas[d + 3] as u32;
                    if da == 0 {
                        continue;
                    }
                    // Blend the mask colour into the existing silhouette without changing its
                    // alpha, so mask pixels outside the bezel artwork cannot add opacity.
                    let inv = 255 - sa;
                    for c in 0..3 {
                        canvas[d + c] =
                            ((raw[s + c] as u32 * sa + canvas[d + c] as u32 * inv + 127) / 255)
                                as u8;
                    }
                    continue;
                }
                if sa == 255 {
                    canvas[d..d + 4].copy_from_slice(&raw[s..s + 4]);
                } else {
                    let da = canvas[d + 3] as u32;
                    let inv = 255 - sa;
                    let out_a = sa * 255 + da * inv;
                    if out_a == 0 {
                        canvas[d..d + 4].copy_from_slice(&[0, 0, 0, 0]);
                        continue;
                    }
                    for c in 0..3 {
                        let v = (raw[s + c] as u32 * sa * 255 + canvas[d + c] as u32 * da * inv)
                            / out_a;
                        canvas[d + c] = v.min(255) as u8;
                    }
                    canvas[d + 3] = ((out_a + 127) / 255) as u8;
                }
            }
        }
    }

    /// Compose a device frame `frame` into this skin so the final preview is `target_height`
    /// points tall (the width follows the frame aspect ratio).
    pub fn compose(&self, frame: &RawFrame, target_height: u32) -> Result<ComposedFrame, String> {
        let target_height = target_height.clamp(120, 4096);
        let display_landscape = self.layout.display_width > self.layout.display_height;
        let device_landscape = frame.width > frame.height;
        let square =
            frame.width == frame.height || self.layout.display_width == self.layout.display_height;
        // Quarter turns (clockwise) to rotate the screenshot into the skin's display orientation.
        let k: u8 = if square || device_landscape == display_landscape {
            0
        } else if !display_landscape {
            1
        } else {
            3
        };
        let (rotated_rgba, rw, rh) = Self::rotate_cw(&frame.rgba, frame.width, frame.height, k);
        let scale = if k == 0 {
            target_height as f32 / self.layout.layout_height as f32
        } else {
            target_height as f32 / self.layout.layout_width as f32
        };
        let (cw, ch) = if k == 0 {
            (
                ((self.layout.layout_width as f32 * scale).round() as u32).max(1),
                target_height,
            )
        } else {
            (
                target_height,
                ((self.layout.layout_height as f32 * scale).round() as u32).max(1),
            )
        };
        let dx = (self.layout.offset_x as f32 * scale).round() as i32;
        let dy = (self.layout.offset_y as f32 * scale).round() as i32;
        let dw = ((self.layout.display_width as f32 * scale).round() as u32).max(1);
        let dh = ((self.layout.display_height as f32 * scale).round() as u32).max(1);

        let screen_img = RgbaImage::from_raw(rw, rh, rotated_rgba)
            .ok_or("rotated frame buffer has an invalid size")?;
        let screen_scaled = image::imageops::resize(&screen_img, dw, dh, FilterType::Triangle);
        let mut canvas = vec![0u8; (cw * ch * 4) as usize];
        let radius = self.layout.corner_radius as f32
            * (dw as f32 / self.layout.display_width.max(1) as f32);
        let insets = corner_insets(dw as usize, dh as usize, radius);
        for y in 0..dh {
            let cy = dy + y as i32;
            if cy < 0 || cy >= ch as i32 {
                continue;
            }
            let inset = insets[y as usize];
            for x in inset..dw.saturating_sub(inset) {
                let cx = dx + x as i32;
                if cx < 0 || cx >= cw as i32 {
                    continue;
                }
                let s = ((y * dw + x) * 4) as usize;
                let d = ((cy as u32 * cw + cx as u32) * 4) as usize;
                canvas[d..d + 4].copy_from_slice(&screen_scaled.as_raw()[s..s + 4]);
            }
        }
        let bg = image::imageops::resize(&self.background, cw, ch, FilterType::Triangle);
        Self::over(&mut canvas, cw, ch, &bg, 0, 0, false, None);
        if let Some(foreground) = &self.foreground {
            let fg = if foreground.dimensions() == (dw, dh) {
                foreground.clone()
            } else {
                image::imageops::resize(foreground, dw, dh, FilterType::Triangle)
            };
            // The foreground mask covers the camera cutout and rounded screen corners inside
            // the display; clip it to the rounded display so its own bezel ring is not drawn
            // over the background frame.
            Self::over(&mut canvas, cw, ch, &fg, dx, dy, true, Some(&insets));
        }
        // Screen rectangle in the pre-rotation composite, as floats.
        let mut rect = (dx as f32, dy as f32, dw as f32, dh as f32);
        let (mut final_w, mut final_h) = (cw, ch);
        let mut final_rgba = canvas;
        let rotated = k != 0;
        if rotated {
            let m = (4 - k) % 4;
            let (rotated_canvas, nw, nh) = Self::rotate_cw(&final_rgba, cw, ch, m);
            // Transform the screen rectangle through the same clockwise rotation.
            let (x, y, w, h) = rect;
            rect = match m {
                1 => ((ch as f32) - (y + h), x, h, w),
                2 => ((cw as f32) - (x + w), (ch as f32) - (y + h), w, h),
                _ => (y, (cw as f32) - (x + w), h, w),
            };
            final_rgba = rotated_canvas;
            final_w = nw;
            final_h = nh;
        }
        let screen_rect = (
            rect.0 / final_w as f32,
            rect.1 / final_h as f32,
            rect.2 / final_w as f32,
            rect.3 / final_h as f32,
        );
        Ok(ComposedFrame {
            width: final_w,
            height: final_h,
            rgba: final_rgba,
            screen_rect,
            device: (frame.width, frame.height),
            rotated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_skin(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("avd-core-skin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_png(path: &Path, w: u32, h: u32, thickness: u32, hole: (u32, u32, u32, u32)) {
        let mut img = RgbaImage::from_pixel(w, h, image::Rgba([20, 40, 200, 255]));
        for y in 0..h {
            for x in 0..w {
                let in_hole =
                    x >= hole.0 && x < hole.0 + hole.2 && y >= hole.1 && y < hole.1 + hole.3;
                if in_hole {
                    img.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
                } else if x < thickness || y < thickness || x >= w - thickness || y >= h - thickness
                {
                    img.put_pixel(x, y, image::Rgba([20, 40, 200, 255]));
                }
            }
        }
        img.save(path).unwrap();
    }

    #[test]
    fn parses_a_layout_and_composes_frame_over_screen() {
        let dir = temp_skin("basic");
        write_png(&dir.join("back.png"), 10, 10, 2, (2, 2, 6, 6));
        std::fs::write(
            dir.join("layout"),
            r#"parts {
  device {
    display {
      width 6
      height 6
      x 0
      y 0
    }
  }
  portrait {
    background {
      image back.png
    }
  }
}
layouts {
  portrait {
    width 10
    height 10
    part1 {
      name portrait
      x 0
      y 0
    }
    part2 {
      name device
      x 2
      y 2
    }
  }
}
"#,
        )
        .unwrap();
        let layout = SkinLayout::parse(&dir, false).unwrap();
        assert_eq!((layout.layout_width, layout.layout_height), (10, 10));
        assert_eq!((layout.display_width, layout.display_height), (6, 6));
        assert_eq!((layout.offset_x, layout.offset_y), (2, 2));
        let skin = Skin::load(&dir, (6, 6)).unwrap();
        let frame = RawFrame {
            width: 6,
            height: 6,
            rgba: [10u8, 200, 30, 255].repeat(36),
        };
        let composed = skin.compose(&frame, 120).unwrap();
        assert_eq!((composed.width, composed.height), (120, 120));
        assert!(!composed.rotated);
        // Border pixel stays frame blue (20,40,200); screen pixel is the frame green.
        let border = &composed.rgba[0..4];
        assert_eq!(&border[..3], &[20, 40, 200]);
        let center = ((60 * 120 + 60) * 4) as usize;
        assert_eq!(&composed.rgba[center..center + 3], &[10, 200, 30]);
        // Pointer mapping: screen rect is 20%..80%; center maps to the middle, border is ignored.
        let (rx, ry, rw, rh) = composed.screen_rect;
        assert!(
            (rx - 0.2).abs() < 0.02 && (rw - 0.6).abs() < 0.02,
            "{composed:?}"
        );
        assert!((ry - 0.2).abs() < 0.02 && (rh - 0.6).abs() < 0.02);
        assert_eq!(composed.pointer_to_device(0.5, 0.5), Some((3, 3)));
        assert_eq!(composed.pointer_to_device(rx, ry), Some((0, 0)));
        assert_eq!(composed.pointer_to_device(0.05, 0.5), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotates_a_landscape_device_frame_into_a_portrait_skin() {
        let dir = temp_skin("rot");
        // Portrait display 4x6 inside an 8x10 layout; the screenshot is landscape (6x4).
        write_png(&dir.join("back.png"), 8, 10, 2, (2, 2, 4, 6));
        std::fs::write(
            dir.join("layout"),
            r#"parts {
  device { display { width 4 height 6 } }
  portrait { background { image back.png } }
}
layouts {
  portrait {
    width 8
    height 10
    part1 { name portrait x 0 y 0 }
    part2 { name device x 2 y 2 }
  }
}
"#,
        )
        .unwrap();
        let skin = Skin::load(&dir, (4, 6)).unwrap();
        let frame = RawFrame {
            width: 6,
            height: 4,
            rgba: [250u8, 10, 10, 255].repeat(24),
        };
        let composed = skin.compose(&frame, 100).unwrap();
        assert!(composed.rotated);
        assert_eq!(composed.device, (6, 4));
        // Target 100 is clamped to the 120 minimum -> scale = 120/8 = 15, portrait composite
        // 120x150 rotated to a 150x120 landscape frame.
        assert_eq!((composed.width, composed.height), (150, 120));
        let (rx, ry, rw, rh) = composed.screen_rect;
        let cx = ((rx + rw / 2.0) * composed.width as f32) as usize;
        let cy = ((ry + rh / 2.0) * composed.height as f32) as usize;
        let idx = (cy * composed.width as usize + cx) * 4;
        assert_eq!(&composed.rgba[idx..idx + 3], &[250, 10, 10]);
        assert_eq!(composed.pointer_to_device(0.5, 0.5), Some((3, 2)));
        assert_eq!(
            composed.pointer_to_device(rx + 0.01, ry + 0.01),
            Some((0, 0))
        );
        // A border pixel (outside the screen rect) is the frame blue, not the screenshot.
        assert!(composed.pointer_to_device(0.005, 0.5).is_none());
        assert_eq!(&composed.rgba[0..3], &[20, 40, 200]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "needs a running emulator in AVD_TEST_SERIAL and SDK skins; writes /tmp/opencode/live_bezel.png"]
    fn composes_a_live_screenshot_with_the_sdk_skin() {
        let serial = std::env::var("AVD_TEST_SERIAL").expect("set AVD_TEST_SERIAL");
        let sdk = crate::sdk::Sdk::discover().expect("Android SDK");
        let raw = crate::device::screenshot_raw(&sdk, &serial).expect("raw screenshot");
        let dir = sdk.root.join("skins/pixel_10");
        let skin = Skin::load(&dir, (raw.width, raw.height)).expect("load Pixel 10 skin");
        let composed = skin.compose(&raw, 640).expect("compose live frame");
        assert!(composed.width > 0 && composed.height == 640);
        assert!(
            composed.screen_rect.2 < 0.95,
            "bezel takes some width: {:?}",
            composed.screen_rect
        );
        assert!(composed.pointer_to_device(0.5, 0.5).is_some());
        assert!(composed.pointer_to_device(0.002, 0.5).is_none());
        let image = RgbaImage::from_raw(composed.width, composed.height, composed.rgba).unwrap();
        image.save("/tmp/opencode/live_bezel.png").unwrap();
    }

    #[test]
    fn rotates_pixels_clockwise_and_counterclockwise() {
        // 2x1 image: left red, right blue.
        let px = [255u8, 0, 0, 255, 0, 0, 255, 255];
        let (cw, w, h) = Skin::rotate_cw(&px, 2, 1, 1);
        assert_eq!((w, h), (1, 2));
        // After cw rotation: top is red, bottom is blue.
        assert_eq!(&cw[0..4], &[255, 0, 0, 255]);
        assert_eq!(&cw[4..8], &[0, 0, 255, 255]);
        let (ccw, w, h) = Skin::rotate_cw(&px, 2, 1, 3);
        assert_eq!((w, h), (1, 2));
        // After ccw rotation: top is blue, bottom is red.
        assert_eq!(&ccw[0..4], &[0, 0, 255, 255]);
        assert_eq!(&ccw[4..8], &[255, 0, 0, 255]);
        // Rotating by 4 quarter turns is the identity.
        assert_eq!(Skin::rotate_cw(&px, 2, 1, 4), (px.to_vec(), 2, 1));
    }

    #[test]
    fn picks_a_layout_matching_orientation_when_several_exist() {
        let dir = temp_skin("multi");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("layout"),
            r#"parts {
  device { display { width 4 height 2 } }
  portrait { background { image p.png } }
  landscape { background { image l.png } }
}
layouts {
  portrait {
    width 6
    height 8
    part1 { name portrait x 0 y 0 }
    part2 { name device x 1 y 1 }
  }
  landscape {
    width 8
    height 6
    part1 { name landscape x 0 y 0 }
    part2 { name device x 1 y 1 }
  }
}
"#,
        )
        .unwrap();
        let portrait = SkinLayout::parse(&dir, false).unwrap();
        assert_eq!((portrait.layout_width, portrait.layout_height), (6, 8));
        assert_eq!(portrait.background, dir.join("p.png"));
        let landscape = SkinLayout::parse(&dir, true).unwrap();
        assert_eq!((landscape.layout_width, landscape.layout_height), (8, 6));
        assert_eq!(landscape.background, dir.join("l.png"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renderer_matches_compose_geometry_and_reuses_cached_layers() {
        let dir = temp_skin("render");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("layout"),
            r#"parts {
  device { display { width 4 height 6 } }
  portrait { background { image back.png } }
}
layouts {
  portrait {
    width 8
    height 10
    part1 { name portrait x 0 y 0 }
    part2 { name device x 2 y 2 }
  }
}
"#,
        )
        .unwrap();
        image::RgbaImage::from_pixel(8, 10, image::Rgba([20, 40, 200, 255]))
            .save(dir.join("back.png"))
            .unwrap();
        let skin = Skin::load(&dir, (4, 6)).unwrap();
        let mut renderer = SkinRenderer::new(skin);
        let raw = RawFrame {
            width: 4,
            height: 6,
            rgba: [250, 10, 10, 255].repeat(24),
        };
        let fast = renderer.render(&raw, 300).unwrap();
        assert_eq!((fast.width, fast.height), (240, 300));
        assert_eq!(fast.device, (4, 6));
        // Display rect: 4/8 * 240 = 120 wide, 6/10 * 300 = 180 tall, offset (60, 60).
        assert_eq!(fast.screen_rect, (0.25, 0.2, 0.5, 0.6));
        assert_eq!(fast.pointer_to_device(0.5, 0.5), Some((2, 3)));
        assert!(fast.pointer_to_device(0.01, 0.5).is_none());
        let cx = (0.5 * fast.width as f32) as usize;
        let cy = (0.5 * fast.height as f32) as usize;
        let idx = (cy * fast.width as usize + cx) * 4;
        assert_eq!(&fast.rgba[idx..idx + 3], &[250, 10, 10]);
        assert_eq!(&fast.rgba[0..3], &[20, 40, 200]);
        // Changing the preview height rebuilds the cache and keeps the geometry right.
        let resized = renderer.render(&raw, 200).unwrap();
        assert_eq!((resized.width, resized.height), (160, 200));
        assert_eq!(resized.screen_rect, (0.25, 0.2, 0.5, 0.6));
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    #[ignore = "needs a running emulator started by AVD Manager; reads its gRPC screenshot"]
    fn live_grpc_screenshot_renders_with_the_sdk_skin() {
        let avd = std::env::var("AVD_TEST_AVD").unwrap_or_else(|_| "Pixel_10".to_string());
        let serial = std::env::var("AVD_TEST_SERIAL").expect("set AVD_TEST_SERIAL");
        let sdk = crate::sdk::Sdk::discover().expect("Android SDK");
        let client = crate::emulator_grpc::EmulatorClient::connect(&sdk, &avd, &serial)
            .expect("gRPC emulator client");
        let raw = client.screenshot().expect("gRPC screenshot");
        assert!(raw.width > 0 && raw.height > 0);
        assert_eq!(raw.rgba.len(), raw.width as usize * raw.height as usize * 4);
        let skin_name = std::env::var("AVD_TEST_SKIN").unwrap_or_else(|_| "pixel_10".to_string());
        let skin = Skin::load(
            &sdk.root.join("skins").join(&skin_name),
            (raw.width, raw.height),
        )
        .unwrap();
        let mut renderer = SkinRenderer::new(skin);
        let height = std::env::var("AVD_TEST_HEIGHT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1322);
        let composed = renderer.render(&raw, height).expect("render live frame");
        assert_eq!(composed.height, height);
        assert!(composed.pointer_to_device(0.5, 0.5).is_some());
        image::RgbaImage::from_raw(composed.width, composed.height, composed.rgba.clone())
            .unwrap()
            .save("/tmp/opencode/live_grpc.png")
            .unwrap();
    }

    #[test]
    fn display_corner_radius_is_clipped_in_composition() {
        let _ = corner_insets(0, 0, 0.0);
        let insets = corner_insets(10, 10, 4.0);
        assert!(insets[0] > 0, "top row is clipped");
        assert_eq!(insets[5], 0, "middle rows are unclipped");
        assert!(insets[9] > 0, "bottom row is clipped");
        let dir = temp_skin("rounded");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("layout"),
            r#"parts {
  device { display { width 4 height 6 corner_radius 2 } }
  portrait { background { image back.png } }
}
layouts {
  portrait {
    width 8
    height 10
    part1 { name portrait x 0 y 0 }
    part2 { name device x 2 y 2 }
  }
}
"#,
        )
        .unwrap();
        image::RgbaImage::from_pixel(8, 10, image::Rgba([20, 40, 200, 0]))
            .save(dir.join("back.png"))
            .unwrap();
        let skin = Skin::load(&dir, (4, 6)).unwrap();
        let raw = RawFrame {
            width: 4,
            height: 6,
            rgba: [250, 10, 10, 255].repeat(24),
        };
        let composed = skin.compose(&raw, 300).unwrap();
        let mut renderer = SkinRenderer::new(skin);
        let fast = renderer.render(&raw, 300).unwrap();
        for frame in [&composed, &fast] {
            let (rx, ry, rw, rh) = frame.screen_rect;
            let x0 = (rx * frame.width as f32) as usize;
            let y0 = (ry * frame.height as f32) as usize;
            let corner = (y0 * frame.width as usize + x0) * 4;
            assert_eq!(
                frame.rgba[corner + 3],
                0,
                "display corner is clipped out of the screen"
            );
            let cx = ((rx + rw * 0.5) * frame.width as f32) as usize;
            let cy = ((ry + rh * 0.5) * frame.height as f32) as usize;
            let idx = (cy * frame.width as usize + cx) * 4;
            assert_eq!(&frame.rgba[idx..idx + 3], &[250, 10, 10]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn foreground_mask_cannot_add_opacity_outside_the_silhouette() {
        let mut canvas = vec![0u8; 16 * 4];
        // Completely transparent pixel stays transparent under an opaque mask sample.
        blend_pixel(&mut canvas, 0, [10, 20, 30, 255]);
        assert_eq!(&canvas[0..4], &[0, 0, 0, 0]);
        // Semi-transparent silhouette keeps its alpha, only its colour blends.
        canvas[4..8].copy_from_slice(&[100, 100, 100, 128]);
        blend_pixel(&mut canvas, 4, [200, 0, 0, 255]);
        assert_eq!(&canvas[4..8], &[200, 0, 0, 128]);
        // Opaque screen pixel is fully recoloured by an opaque mask sample.
        canvas[8..12].copy_from_slice(&[100, 100, 100, 255]);
        blend_pixel(&mut canvas, 8, [50, 60, 70, 255]);
        assert_eq!(&canvas[8..12], &[50, 60, 70, 255]);
        // Half-transparent mask blends colour and leaves alpha alone.
        canvas[12..16].copy_from_slice(&[0, 0, 0, 255]);
        blend_pixel(&mut canvas, 12, [255, 0, 0, 128]);
        assert_eq!(canvas[12], 128);
        assert_eq!(canvas[13], 0);
        assert_eq!(canvas[15], 255);
    }

    #[test]
    fn round_watch_plate_is_trimmed_to_a_circle() {
        let mut img = image::RgbaImage::from_pixel(80, 80, image::Rgba([32, 32, 32, 255]));
        for y in 0..80 {
            for x in 0..80 {
                let dx = x as f32 - 39.5;
                let dy = y as f32 - 39.5;
                let r = (dx * dx + dy * dy).sqrt();
                if r < 20.0 {
                    img.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
                } else if r < 34.0 {
                    img.put_pixel(x, y, image::Rgba([70, 70, 70, 255]));
                }
            }
        }
        assert!(has_round_watch_plate(&img));
        trim_round_watch_plate(&mut img);
        assert_eq!(img.get_pixel(0, 0).0[3], 0, "corner plate is removed");
        assert_eq!(
            img.get_pixel(40, 40).0[3],
            0,
            "screen hole stays transparent"
        );
        assert_eq!(img.get_pixel(40, 10).0[3], 255, "bezel ring is kept");
        let square = image::RgbaImage::from_pixel(80, 80, image::Rgba([32, 32, 32, 255]));
        assert!(has_round_watch_plate(&square));
        let transparent_corner = image::RgbaImage::from_pixel(80, 80, image::Rgba([0, 0, 0, 0]));
        assert!(!has_round_watch_plate(&transparent_corner));
    }
}
