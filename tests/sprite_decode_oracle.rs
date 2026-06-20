//! Regression-lock for the general `SpriteData` (archive 8) decoder
//! ([`rs3_cache_rs::sprite`]): a faithful port of the client
//! `SpriteDataProvider.decodeSprites`, covering BOTH the paletted (fmt-0) and
//! full-colour (fmt-1) sheets, plus the PNG export.
//!
//! Two layers (mirroring the other oracles):
//!   1. HERMETIC, unconditional: hand-built byte payloads exercise every branch
//!      of the decoder (full-colour RGB / RGBA / magenta-key / multi-sprite /
//!      sub-format rejection) and the paletted path is cross-checked against the
//!      committed font-atlas encoder ([`GlyphAtlasSprite::encode`]). The PNG
//!      export is round-tripped through the `image` crate.
//!   2. LIVE, pack-gated (skips cleanly when the sprite pack is absent): the
//!      948 UI chrome sprites named in the work order — the 8-state button strip
//!      15385 and the list/dropdown chrome 15460/15503 — decode to their
//!      documented shapes and export to PNG.

use std::path::{Path, PathBuf};

use rs3_cache_rs::decode::{self, DecodeOptions, Format};
use rs3_cache_rs::font::bitmap::GlyphAtlasSprite;
use rs3_cache_rs::sprite::{Sprite, SpriteSheet, write_png};

// ─────────────────────────────── hermetic ───────────────────────────────

/// Trailer (last 2 bytes): `fmt` in the high bit, `count` in the low 15.
fn trailer(fmt: u16, count: u16) -> [u8; 2] {
    let v = (fmt << 15) | (count & 0x7FFF);
    [(v >> 8) as u8, v as u8]
}

/// A full-colour (fmt-1) sheet with an explicit alpha plane decodes RGB + alpha
/// correctly, and an opaque-magenta source pixel keys to transparent BEFORE the
/// alpha plane is applied (matching `decodeSprites`).
#[test]
fn full_colour_rgba_with_magenta_key() {
    // 2x1, hasAlpha=1. px0 = (0x11,0x22,0x33); px1 = magenta (keyed). Alpha
    // plane: px0=0x80, px1=0x40.
    let mut bytes = vec![
        0x00, // subFormat 0
        0x01, // hasAlpha = 1
        0x00, 0x02, // width = 2
        0x00, 0x01, // height = 1
        // RGB plane (R,G,B per pixel):
        0x11, 0x22, 0x33, // px0
        0xFF, 0x00, 0xFF, // px1 = magenta → transparent
        // alpha plane:
        0x80, // px0
        0x40, // px1
    ];
    bytes.extend_from_slice(&trailer(1, 1));

    let sheet = SpriteSheet::decode(&bytes).expect("decode full-colour RGBA");
    assert!(!sheet.paletted, "trailer fmt-1 must decode as full-colour");
    assert_eq!(sheet.sprites.len(), 1);
    let s = &sheet.sprites[0];
    assert_eq!((s.width, s.height), (2, 1));
    // px0: rgb kept, alpha 0x80 → 0x80112233. px1: magenta keyed to 0, alpha
    // 0x40 applied over it → 0x40000000.
    assert_eq!(s.pixels, vec![0x8011_2233, 0x4000_0000]);
    assert!(s.is_translucent());
    assert_eq!(s.inked_px(), 2);
}

/// A full-colour sheet with NO alpha plane is fully opaque except for
/// magenta-keyed transparency.
#[test]
fn full_colour_opaque_magenta_key() {
    let mut bytes = vec![
        0x00, // subFormat 0
        0x00, // hasAlpha = 0
        0x00, 0x02, // width 2
        0x00, 0x01, // height 1
        0x0A, 0x0B, 0x0C, // px0 opaque
        0xFF, 0x00, 0xFF, // px1 magenta → transparent
    ];
    bytes.extend_from_slice(&trailer(1, 1));

    let s = &SpriteSheet::decode(&bytes)
        .expect("decode opaque full-colour")
        .sprites[0];
    assert_eq!(s.pixels, vec![0xFF0A_0B0C, 0x0000_0000]);
    // One transparent pixel makes the sheet translucent, with one inked pixel.
    assert!(s.is_translucent());
    assert_eq!(s.inked_px(), 1);
}

/// A multi-sprite full-colour sheet (`count > 1`) yields one [`Sprite`] per
/// image, sharing the header dimensions.
#[test]
fn full_colour_multi_sprite() {
    let mut bytes = vec![
        0x00, // subFormat 0
        0x00, // hasAlpha 0
        0x00, 0x01, // width 1
        0x00, 0x01, // height 1
        0x10, 0x20, 0x30, // sprite 0
        0x40, 0x50, 0x60, // sprite 1
    ];
    bytes.extend_from_slice(&trailer(1, 2));

    let sheet = SpriteSheet::decode(&bytes).expect("decode 2-sprite sheet");
    assert_eq!(sheet.sprites.len(), 2);
    assert_eq!(sheet.sprites[0].pixels, vec![0xFF10_2030]);
    assert_eq!(sheet.sprites[1].pixels, vec![0xFF40_5060]);
}

/// Sub-format 1 is unsupported by the client itself; the decoder rejects it
/// with a clear message rather than mis-decoding.
#[test]
fn full_colour_subformat_1_rejected() {
    let bytes = [0x01u8, 0x80, 0x01]; // subFormat 1, then trailer fmt-1/count-1
    let err = SpriteSheet::decode(&bytes).expect_err("sub-format 1 must be rejected");
    assert!(
        err.to_string().contains("sub-format 1"),
        "error must name the unsupported sub-format; got: {err}"
    );
}

/// Truncated / degenerate payloads are rejected, not silently mis-read.
#[test]
fn rejects_truncated_and_zero_count() {
    assert!(SpriteSheet::decode(&[0x00]).is_err(), "1 byte is too short");
    // A valid-looking trailer of fmt-0 / count-0 declares zero sprites.
    assert!(
        SpriteSheet::decode(&[0x00, 0x00]).is_err(),
        "zero sprite count must be rejected"
    );
}

/// The paletted (fmt-0) path is cross-checked against the committed font-atlas
/// encoder: a known translucent coverage buffer round-trips
/// `GlyphAtlasSprite::encode` → `SpriteSheet::decode` to the expected ARGB
/// (`alpha << 24 | white` where inked, transparent elsewhere). This locks the
/// paletted index → palette → alpha resolution against the oracle.
#[test]
fn paletted_matches_font_atlas_oracle() {
    // 2x2 coverage: one transparent texel + three inked at varying alpha.
    let atlas = GlyphAtlasSprite::from_alpha(2, 2, vec![0x00, 0x80, 0xFF, 0x20])
        .expect("build coverage sprite");
    let encoded = atlas.encode().expect("encode font-atlas sprite");

    let sheet = SpriteSheet::decode(&encoded).expect("decode font-atlas sprite as a sheet");
    assert!(sheet.paletted, "the font atlas is a paletted sheet");
    assert_eq!(sheet.sprites.len(), 1);
    let s = &sheet.sprites[0];
    assert_eq!((s.width, s.height), (2, 2));
    // palette[1] = 0xFFFFFF (white); index 0 is transparent. Ink texels carry
    // their coverage as alpha.
    assert_eq!(
        s.pixels,
        vec![0x0000_0000, 0x80FF_FFFF, 0xFFFF_FFFF, 0x20FF_FFFF]
    );
}

/// `write_png` produces a PNG that the `image` crate reads back at the right
/// dimensions and pixels — the offline-inspection contract.
#[test]
fn png_export_roundtrips_through_image_crate() {
    let sprite = Sprite {
        width: 2,
        height: 1,
        padding_left: 0,
        padding_top: 0,
        padding_right: 0,
        padding_bottom: 0,
        pixels: vec![0x8011_2233, 0x4000_0000],
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("sprite.png");
    write_png(&sprite, &path).expect("write PNG");

    let img = image::open(&path).expect("reopen PNG").to_rgba8();
    assert_eq!(img.dimensions(), (2, 1));
    // RGBA byte order: ARGB 0x80112233 → [R=0x11, G=0x22, B=0x33, A=0x80].
    assert_eq!(img.get_pixel(0, 0).0, [0x11, 0x22, 0x33, 0x80]);
    assert_eq!(img.get_pixel(1, 0).0, [0x00, 0x00, 0x00, 0x40]);
}

/// A zero-dimension sprite can't be exported (the `image` crate rejects empty
/// buffers); the decoder surfaces a clear error instead.
#[test]
fn png_export_rejects_empty_sprite() {
    let sprite = Sprite {
        width: 0,
        height: 0,
        padding_left: 0,
        padding_top: 0,
        padding_right: 0,
        padding_bottom: 0,
        pixels: vec![],
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let err = write_png(&sprite, &dir.path().join("empty.png")).expect_err("0x0 must error");
    assert!(err.to_string().contains("0x0"), "got: {err}");
}

// ──────────────────────────────── live ─────────────────────────────────

/// Crate-relative runtime overlay pack root (the default `--pack-root`).
fn runtime_pack_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../server/data/pack-910-base-948-overlay")
}

/// `true` when the runtime sprite pack is present, so the live tests can run.
fn sprite_pack_present() -> bool {
    runtime_pack_root().join("client.sprites.js5").is_file()
}

/// Decode sprite group `group` (archive 8) from the runtime pack into the
/// decoder's JSON view.
fn decode_sprite_json(group: u32, png: Option<&Path>) -> serde_json::Value {
    let root = runtime_pack_root();
    decode::decode(&DecodeOptions {
        archive: 8,
        group,
        format: Format::Sprite,
        pack_root: &root,
        png,
        json: true,
    })
    .unwrap_or_else(|e| panic!("decode sprite {group}: {e}"))
}

/// The 948 stylesheet button strip (15385) is the full-colour 24×192 / 8-state
/// strip the old decoder bailed on (`sprite fmt/count 1/1`). It now decodes as
/// a translucent full-colour sheet and exports to PNG at 24×192.
#[test]
fn live_button_strip_15385_decodes_and_exports() {
    if !sprite_pack_present() {
        eprintln!("SKIP live_button_strip_15385_decodes_and_exports: sprite pack absent");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let png = dir.path().join("15385.png");
    let out = decode_sprite_json(15385, Some(&png));
    let f = &out["files"][0];
    assert_eq!(f["fmt"], "full", "15385 is a full-colour sheet");
    assert_eq!(f["count"], 1);
    assert_eq!(f["width"], 24);
    assert_eq!(f["height"], 192, "8 states × 24px tall");
    assert_eq!(f["translucent"], true);

    // The exported PNG reads back at the strip dimensions.
    let img = image::open(&png).expect("reopen 15385 PNG").to_rgba8();
    assert_eq!(img.dimensions(), (24, 192));
}

/// The list/dropdown chrome (15460 = a 4-state arrow strip; 15503 = the larger
/// opaque panel) also decode as full-colour sheets.
#[test]
fn live_dropdown_chrome_decodes() {
    if !sprite_pack_present() {
        eprintln!("SKIP live_dropdown_chrome_decodes: sprite pack absent");
        return;
    }
    // 15460: a 13×52 strip — 4 stacked 13×13 dropdown-arrow states.
    let arrow = decode_sprite_json(15460, None);
    let af = &arrow["files"][0];
    assert_eq!(af["fmt"], "full");
    assert_eq!(
        (af["width"].as_u64(), af["height"].as_u64()),
        (Some(13), Some(52))
    );

    // 15503: the larger opaque chrome panel.
    let panel = decode_sprite_json(15503, None);
    let pf = &panel["files"][0];
    assert_eq!(pf["fmt"], "full");
    assert!(pf["width"].as_u64().unwrap_or(0) > 0 && pf["height"].as_u64().unwrap_or(0) > 0);
}
