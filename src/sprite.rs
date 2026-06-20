//! General `SpriteData` (archive 8) decoder — a faithful port of the live client
//! `com.jagex.graphics.SpriteDataProvider.decodeSprites`, covering BOTH sprite
//! sheets the client understands, plus a PNG export for offline inspection.
//!
//!   * **fmt-0 paletted** (`PalettedSpriteData`) — the legacy indexed-colour
//!     sheet (shared palette + per-pixel index, optional per-pixel alpha). The
//!     bitmap-font glyph atlas is the `count == 1` / `flags == 0x02` special
//!     case of this, and keeps its own byte-exact round-trip in
//!     [`crate::font::bitmap::GlyphAtlasSprite`] (the relic-font oracle); this
//!     module is the read-only superset used for inspection.
//!   * **fmt-1 full-colour** (`FullSpriteData`) — the modern 24-bit RGB (+ an
//!     optional 8-bit alpha plane) sheet the 948 UI chrome uses (e.g. the
//!     stylesheet button strip 15385 and the list/dropdown chrome
//!     15458/15460/15503). The old font-only decoder bailed on these (`sprite
//!     fmt/count 1/1`); closing that gap is the point of this module.
//!
//! Which sheet a group is decodes from the 2-byte trailer's high bit (`fmt`),
//! exactly as the client does. Decoded sprites carry ARGB pixels
//! (`0xAARRGGBB`, the layout of `SpriteData.getPixels`) and can be written to
//! PNG via [`write_png`] — the offline substitute for instrumenting the client
//! with `SpriteData.getPixels(false)` → `BufferedImage` → `ImageIO.write`.

use std::path::Path;

use crate::cache_bail;
use crate::error::{CacheError, Result};
use crate::packet::Packet;

/// One decoded sprite (one sub-image of a sheet), pixels in ARGB.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sprite {
    /// Stored sub-image width / height in pixels (excluding padding).
    pub width: u16,
    pub height: u16,
    /// Padding around the image within the sheet canvas. Always zero for
    /// full-colour sheets (the client's `FullSpriteData` carries no padding);
    /// for paletted sheets it is derived from the shared canvas + per-sprite
    /// offsets, exactly as `SpriteDataProvider` computes `paddingRight` /
    /// `paddingBottom`.
    pub padding_left: u16,
    pub padding_top: u16,
    pub padding_right: u16,
    pub padding_bottom: u16,
    /// ARGB pixels (`0xAARRGGBB`), `width * height`, row-major. `0x0000_0000`
    /// is fully transparent.
    pub pixels: Vec<u32>,
}

impl Sprite {
    /// `true` when any pixel is not fully opaque — mirrors `SpriteData
    /// .isTranslucent`.
    #[must_use]
    pub fn is_translucent(&self) -> bool {
        self.pixels.iter().any(|&p| (p >> 24) != 0xFF)
    }

    /// Count of pixels with a non-zero alpha (any visible ink). Used as a quick
    /// "is this sprite blank?" signal in the decode dump.
    #[must_use]
    pub fn inked_px(&self) -> usize {
        self.pixels.iter().filter(|&&p| (p >> 24) != 0).count()
    }

    /// RGBA8 bytes (`[R, G, B, A]` per pixel, row-major) — the `image` crate's
    /// `RgbaImage` layout. This is the stored image, equivalent to the client's
    /// `getPixels(false)`.
    #[must_use]
    pub fn rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for &p in &self.pixels {
            out.push((p >> 16) as u8); // R
            out.push((p >> 8) as u8); // G
            out.push(p as u8); // B
            out.push((p >> 24) as u8); // A
        }
        out
    }
}

/// A decoded sprite sheet — one or more sprites packed into one archive group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpriteSheet {
    /// `true` for a paletted (fmt-0) sheet, `false` for full-colour (fmt-1).
    pub paletted: bool,
    /// Shared sheet canvas. For paletted sheets this is the padded canvas every
    /// sprite is placed within; for full-colour sheets it is the (shared) image
    /// size.
    pub canvas_width: u16,
    pub canvas_height: u16,
    /// The decoded sprites, in archive order. Always non-empty.
    pub sprites: Vec<Sprite>,
}

/// The magenta colour key: a fully-opaque magenta (`0xFFFF_00FF`) source pixel
/// in a full-colour sheet decodes to transparent — the RuneScape sprite
/// convention (`var41[i] == -65281` in `decodeSprites`).
const MAGENTA_KEY_ARGB: u32 = 0xFFFF_00FF;

impl SpriteSheet {
    /// Decode a sprite-sheet archive group, dispatching on the trailer's `fmt`
    /// bit exactly like `SpriteDataProvider.decodeSprites`.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 2 {
            cache_bail!("sprite payload too short ({} bytes)", bytes.len());
        }
        // Trailer (last 2 bytes): fmt = high bit, count = low 15 bits.
        let mut tail = Packet::with_pos(bytes, bytes.len() - 2)?;
        let last2 = tail.g2()?;
        let fmt = last2 >> 15;
        let count = usize::from(last2 & 0x7FFF);
        if count == 0 {
            cache_bail!("sprite sheet declares zero sprites");
        }
        if fmt == 0 {
            Self::decode_paletted(bytes, count)
        } else {
            Self::decode_full(bytes, count)
        }
    }

    /// Decode the fmt-0 paletted branch of `decodeSprites`: a trailing dims
    /// block + shared palette, with the per-sprite index (and optional alpha)
    /// pixel data at offset 0.
    fn decode_paletted(bytes: &[u8], count: usize) -> Result<Self> {
        // Dims block sits `7 + count*8` bytes before the trailer:
        //   canvasW(2) canvasH(2) paletteCount-1(1) then, for each sprite,
        //   paddingLeft(2), paddingTop(2), width(2), height(2) (planar).
        let dim_pos = bytes
            .len()
            .checked_sub(7 + count * 8)
            .ok_or_else(|| CacheError::message("paletted sprite dims underflow"))?;
        let mut d = Packet::with_pos(bytes, dim_pos)?;
        let canvas_w = d.g2()?;
        let canvas_h = d.g2()?;
        let palette_count = usize::from(d.g1()?) + 1;
        let pad_left = read_u16_plane(&mut d, count)?;
        let pad_top = read_u16_plane(&mut d, count)?;
        let widths = read_u16_plane(&mut d, count)?;
        let heights = read_u16_plane(&mut d, count)?;

        // Palette: `paletteCount-1` 3-byte RGB entries immediately before the
        // dims block (index 0 is the implicit transparent slot). A zero entry is
        // forced to 1 so it stays distinct from transparent, as the client does.
        let pal_pos = dim_pos
            .checked_sub((palette_count - 1) * 3)
            .ok_or_else(|| CacheError::message("paletted sprite palette underflow"))?;
        let mut pp = Packet::with_pos(bytes, pal_pos)?;
        let mut palette = vec![0u32; palette_count];
        for slot in palette.iter_mut().skip(1) {
            let rgb = pp.g3()?;
            *slot = if rgb == 0 { 1 } else { rgb };
        }

        // Pixel data from offset 0: one block per sprite, each prefixed by a
        // flags byte (bit1 = has-alpha plane, bit0 = column-major order).
        let mut px = Packet::new(bytes);
        let mut sprites = Vec::with_capacity(count);
        for i in 0..count {
            let w = usize::from(widths[i]);
            let h = usize::from(heights[i]);
            let size = w * h;
            let flags = px.g1()?;
            let column_major = (flags & 0x1) != 0;
            let colour = read_index_plane(&mut px, w, h, column_major)?;
            let alpha = if (flags & 0x2) != 0 {
                let a = read_index_plane(&mut px, w, h, column_major)?;
                // An all-opaque alpha plane is dropped (the sprite is opaque),
                // matching `decodeSprites` (`var26`).
                if a.iter().all(|&v| v == 0xFF) {
                    None
                } else {
                    Some(a)
                }
            } else {
                None
            };

            // Resolve to ARGB via the palette — the `getPixels(false)` mapping.
            // `colour` and `alpha` are parallel planes, so a single index walks
            // both.
            let mut pixels = vec![0u32; size];
            for (j, &idx) in colour.iter().enumerate() {
                let rgb = *palette.get(usize::from(idx)).ok_or_else(|| {
                    CacheError::message(format!(
                        "paletted sprite colour index {idx} out of palette range {palette_count}"
                    ))
                })?;
                pixels[j] = match &alpha {
                    Some(a) => (u32::from(a[j]) << 24) | rgb,
                    None if rgb == 0 => 0,
                    None => 0xFF00_0000 | rgb,
                };
            }

            let pl = pad_left[i];
            let pt = pad_top[i];
            sprites.push(Sprite {
                width: widths[i],
                height: heights[i],
                padding_left: pl,
                padding_top: pt,
                padding_right: canvas_w.saturating_sub(widths[i]).saturating_sub(pl),
                padding_bottom: canvas_h.saturating_sub(heights[i]).saturating_sub(pt),
                pixels,
            });
        }
        Ok(Self {
            paletted: true,
            canvas_width: canvas_w,
            canvas_height: canvas_h,
            sprites,
        })
    }

    /// Decode the fmt-1 full-colour branch of `decodeSprites`: a shared header
    /// (`subFormat`, `hasAlpha`, `width`, `height`) at offset 0 followed by
    /// `count` planar RGB(+alpha) images. `subFormat 1` is unsupported by the
    /// client itself, so it is rejected here too.
    fn decode_full(bytes: &[u8], count: usize) -> Result<Self> {
        let mut p = Packet::new(bytes);
        let sub_format = p.g1()?;
        match sub_format {
            0 => {}
            1 => cache_bail!(
                "full-colour sprite sub-format 1 is unsupported (the client's \
                 SpriteDataProvider throws UnsupportedOperationException for it)"
            ),
            other => cache_bail!("unknown full-colour sprite sub-format {other}"),
        }
        let has_alpha = p.g1()? == 1;
        let width = p.g2()?;
        let height = p.g2()?;
        let size = usize::from(width) * usize::from(height);

        let mut sprites = Vec::with_capacity(count);
        for _ in 0..count {
            let mut pixels = vec![0u32; size];
            // RGB plane: opaque by default; opaque-magenta keys to transparent.
            for px in &mut pixels {
                let argb = 0xFF00_0000 | p.g3()?;
                *px = if argb == MAGENTA_KEY_ARGB { 0 } else { argb };
            }
            // Optional alpha plane overwrites the (forced-opaque) alpha byte.
            if has_alpha {
                for px in &mut pixels {
                    let a = u32::from(p.g1()?);
                    *px = (*px & 0x00FF_FFFF) | (a << 24);
                }
            }
            sprites.push(Sprite {
                width,
                height,
                padding_left: 0,
                padding_top: 0,
                padding_right: 0,
                padding_bottom: 0,
                pixels,
            });
        }
        Ok(Self {
            paletted: false,
            canvas_width: width,
            canvas_height: height,
            sprites,
        })
    }
}

/// Read `count` big-endian `u16`s as one planar column (the dims block stores
/// each field — paddingLeft / paddingTop / width / height — as a full plane).
fn read_u16_plane(p: &mut Packet<'_>, count: usize) -> Result<Vec<u16>> {
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(p.g2()?);
    }
    Ok(out)
}

/// Read a `w * h` byte plane (palette index OR alpha) in row-major or
/// column-major order, normalising to row-major. Mirrors the two index/alpha
/// read loops in `decodeSprites`.
fn read_index_plane(p: &mut Packet<'_>, w: usize, h: usize, column_major: bool) -> Result<Vec<u8>> {
    let mut plane = vec![0u8; w * h];
    if column_major {
        for x in 0..w {
            for y in 0..h {
                plane[w * y + x] = p.g1()?;
            }
        }
    } else {
        for slot in &mut plane {
            *slot = p.g1()?;
        }
    }
    Ok(plane)
}

/// Write one sprite to a PNG at `path` (creating parent directories). The image
/// is the stored sub-image (`width × height`, RGBA8) — the offline equivalent
/// of the client's `getPixels(false)` → `ImageIO.write`.
pub fn write_png(sprite: &Sprite, path: &Path) -> Result<()> {
    if sprite.width == 0 || sprite.height == 0 {
        cache_bail!(
            "cannot export a {}x{} sprite to PNG",
            sprite.width,
            sprite.height
        );
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let buf: image::RgbaImage = image::ImageBuffer::from_raw(
        u32::from(sprite.width),
        u32::from(sprite.height),
        sprite.rgba8(),
    )
    .ok_or_else(|| CacheError::message("RGBA buffer size mismatch for PNG"))?;
    buf.save(path)
        .map_err(|e| CacheError::message(format!("save {}: {e}", path.display())))?;
    Ok(())
}
