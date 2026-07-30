//! Generic `decode --archive A --group G --format F` — pretty-print any group
//! in any known cache format, reading the runtime single-file `.js5` packs.
//!
//! This replaces the ad-hoc `bun -e` byte-probes the relic work leaned on. Every
//! format routes to an EXISTING decoder: the font toolkit
//! ([`crate::font::bitmap`] / [`crate::font::modern`]), the interface component
//! port ([`crate::interface`]), or the config parsers ([`crate::config`]). New
//! group formats are a single arm in [`Format`] + [`decode_payload`].
//!
//! ## How `--group` is interpreted
//!
//! Most formats key `--group` as a **literal pack group** and dump every file in
//! it (sprite/interface/font, and the block-browsed npc/obj/struct/dbtable/param).
//! The two big **id-addressed config types** — `enum` and `dbrow` — instead take
//! `--group` as the **config entity id** and decode that single entity, resolving
//! it to a `(pack group, file)` exactly as the client/server `Js5ConfigGroup`
//! mapping does (see [`Format::entity_split`]):
//!   * `enum N`  → archive `ConfigEnum`, group `N >> 8`, file `N & 0xff`
//!     (mirrors `EnumType.list`: `js5[ConfigEnum].readFile(id >>> 8, id & 0xff)`).
//!   * `dbrow N` → archive `Config`, group `41` (`DBROWTYPE`), file `N`
//!     (mirrors `DBRowType.list`: `config.readFile(DBROWTYPE.id, id)`).
//!
//! Before this, the generic decoder treated `--group` as a literal pack group for
//! these too, so `decode --format enum --group 16993` looked for a non-existent
//! pack group 16993 (the real group is `16993 >> 8 = 66`) and `--format dbrow`
//! dumped the whole 2.8k-row group 41 ignoring the requested id — the exact
//! "group absent" / wrong-output failures this module's tests now lock down.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::Serialize;
use serde_json::{Value, json};

use crate::error::{Context, Result};
use crate::font::bitmap::FontMetrics;
use crate::font::modern::{ExtractedFace, FaceKind, ModernFontRef};
use crate::js5pack::PackArchive;
use crate::sprite::{self, SpriteSheet};

/// Default runtime pack root, mirroring [`crate::explain::DEFAULT_PACK_ROOT`].
pub const DEFAULT_PACK_ROOT: &str = "../../server/data/pack-910-base-948-overlay";

/// The list of concrete `--format` values, for help text + error suggestions.
/// Order mirrors [`Format::from_str`].
pub const FORMAT_NAMES: &[&str] = &[
    "auto",
    "sprite",
    "fontmetrics",
    "fontmetrics2",
    "ttf",
    "interface",
    "dbtable",
    "dbrow",
    "enum",
    "struct",
    "param",
    "npc",
    "obj",
];

/// Known group formats the generic decoder can pretty-print.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    /// Infer the format from the archive id.
    Auto,
    /// Glyph-atlas sprite (archive 8).
    Sprite,
    /// 910 bitmap `FontMetrics` (archive 13).
    FontMetrics,
    /// 948 modern font reference (archive 58).
    FontMetrics2,
    /// Extracted TTF/OTF face header (archive 59).
    Ttf,
    /// Interface component group (archive 3).
    Interface,
    /// `DbTable` config (flat archive 40 / config archive-2 group 40).
    DbTable,
    /// `DbRow` config (flat archive 41 / config archive-2 group 41).
    DbRow,
    /// Enum config (archive 17).
    Enum,
    /// Struct config (archive 22).
    Struct,
    /// Param config (config archive-2 group 11).
    Param,
    /// NPC config (archive 18).
    Npc,
    /// Obj/item config (archive 19).
    Obj,
}

impl FromStr for Format {
    type Err = crate::error::CacheError;

    fn from_str(s: &str) -> Result<Self> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "auto" => Self::Auto,
            "sprite" => Self::Sprite,
            "fontmetrics" => Self::FontMetrics,
            "fontmetrics2" => Self::FontMetrics2,
            "ttf" => Self::Ttf,
            "interface" => Self::Interface,
            "dbtable" => Self::DbTable,
            "dbrow" => Self::DbRow,
            "enum" => Self::Enum,
            "struct" => Self::Struct,
            "param" => Self::Param,
            "npc" => Self::Npc,
            "obj" | "item" => Self::Obj,
            other => {
                return Err(crate::error::CacheError::message(format!(
                    "unknown decode format '{other}' (use {})",
                    FORMAT_NAMES.join("|")
                )));
            }
        })
    }
}

impl Format {
    /// Resolve `auto` to a concrete format from the archive id, else identity.
    ///
    /// The archive id is the **948 flat-cache archive number** (the same number
    /// the `--cache-dir` flat tree uses), mapped here to the concrete format /
    /// `.js5` pack the group lives in. On a genuine unknown, the error lists the
    /// archive's likely type (when known) plus the full set of valid `--format`
    /// values to pass, instead of a bare "cannot infer".
    fn resolve(self, archive: u32) -> Result<Self> {
        if self != Self::Auto {
            return Ok(self);
        }
        if let Some(format) = Self::auto_for_archive(archive) {
            return Ok(format);
        }
        Err(crate::error::CacheError::message(format!(
            "decode --format auto cannot infer a format for archive {archive}{}; \
             pass --format <{}>",
            archive_hint(archive),
            FORMAT_NAMES
                .iter()
                .filter(|&&n| n != "auto")
                .copied()
                .collect::<Vec<_>>()
                .join("|"),
        )))
    }

    /// The default concrete format for a 948 flat-cache archive id, or `None`
    /// when the archive has no generic decoder yet. Centralised so `auto`
    /// inference and the help text stay in sync.
    #[must_use]
    pub fn auto_for_archive(archive: u32) -> Option<Self> {
        Some(match archive {
            8 => Self::Sprite,
            13 => Self::FontMetrics,
            58 => Self::FontMetrics2,
            59 => Self::Ttf,
            3 => Self::Interface,
            17 => Self::Enum,
            22 => Self::Struct,
            18 => Self::Npc,
            19 => Self::Obj,
            40 => Self::DbTable,
            41 => Self::DbRow,
            _ => return None,
        })
    }

    /// The `.js5` pack file (under a pack root) holding this format's groups.
    /// Distinct from the flat-cache archive id: e.g. dbtable/dbrow/param all
    /// live inside `client.config.js5` (as config groups 40/41/11), while npc
    /// and obj have their own `client.{npc,obj}.config.js5` packs.
    fn pack_file_name(self) -> Result<&'static str> {
        Ok(match self {
            Self::Sprite => "client.sprites.js5",
            Self::FontMetrics => "client.fontmetrics.js5",
            Self::FontMetrics2 => "client.fontmetrics2.js5",
            Self::Ttf => "client.ttf.js5",
            Self::Interface => "client.interfaces.js5",
            Self::DbTable | Self::DbRow | Self::Param => "client.config.js5",
            Self::Enum => "client.enum.config.js5",
            Self::Struct => "client.struct.config.js5",
            Self::Npc => "client.npc.config.js5",
            Self::Obj => "client.obj.config.js5",
            Self::Auto => {
                return Err(crate::error::CacheError::message(
                    "decode: format must be resolved before selecting a pack file",
                ));
            }
        })
    }

    /// For config formats packed inside `client.config.js5` and browsed as a
    /// whole config group (dbtable/param), the canonical group id to read
    /// regardless of what the user passed as `--group` (so `--archive 40 --group
    /// 40` and `--archive 40` both dump the dbtables). Other formats key by
    /// `--group` directly, so this returns `None` and the caller uses the
    /// requested group. (`dbrow` is NOT here: it is id-addressed via
    /// [`Self::entity_split`], decoding the single requested row.)
    #[must_use]
    fn fixed_config_group(self) -> Option<u32> {
        match self {
            Self::DbTable => Some(crate::constants::CONFIG_GROUP_DBTABLE),
            Self::Param => Some(crate::constants::CONFIG_GROUP_PARAM),
            _ => None,
        }
    }

    /// For the **id-addressed** config formats, split the user's `--group`
    /// argument (read as the config entity id) into the `(pack group, file)` it
    /// lives at, mirroring the client/server `Js5ConfigGroup` mapping. Returns
    /// `None` for every format whose `--group` is a literal pack group dumped
    /// whole (sprite/interface/font/npc/obj/struct/dbtable/param).
    ///
    /// * `enum`  → group `id >> 8`, file `id & 0xff` (`ENUMTYPE`, 256 per group),
    ///   read from the `ConfigEnum` archive (`client.enum.config.js5`). Mirrors
    ///   `EnumType.list`'s `js5[ConfigEnum].readFile(id >>> 8, id & 0xff)`.
    /// * `dbrow` → group `41` (`DBROWTYPE`), file `id` (whole id space in one
    ///   group), read from the `Config` archive (`client.config.js5`). Mirrors
    ///   `DBRowType.list`'s `config.readFile(DBROWTYPE.id, id)`.
    #[must_use]
    pub fn entity_split(self, id: u32) -> Option<EntitySplit> {
        match self {
            Self::Enum => Some(EntitySplit {
                group: id >> 8,
                file: id & 0xff,
            }),
            Self::DbRow => Some(EntitySplit {
                group: crate::constants::CONFIG_GROUP_DBROW,
                file: id,
            }),
            _ => None,
        }
    }

    /// The cache archive id to report (and resolve `auto` against) for this
    /// concrete format when `--archive` is omitted — the inverse of
    /// [`Self::auto_for_archive`], plus `param → 2` (the Config archive). `None`
    /// for `Auto`, which has no archive of its own and so requires `--archive`.
    #[must_use]
    pub fn canonical_archive(self) -> Option<u32> {
        Some(match self {
            Self::Sprite => 8,
            Self::FontMetrics => 13,
            Self::FontMetrics2 => 58,
            Self::Ttf => 59,
            Self::Interface => 3,
            Self::Enum => 17,
            Self::Struct => 22,
            Self::Npc => 18,
            Self::Obj => 19,
            Self::DbTable => 40,
            Self::DbRow => 41,
            Self::Param => crate::constants::ARCHIVE_CONFIG,
            Self::Auto => return None,
        })
    }

    /// Bit-shift packing an entity id into `(group, file)` for archives whose
    /// `.js5` packs split ids across groups (npc/obj/struct). The real entity id
    /// is `group << shift | file`; `0` means the file id IS the id (flat group).
    #[must_use]
    const fn id_shift(self) -> u32 {
        match self {
            Self::Npc => 7,    // 128 files/group
            Self::Obj => 8,    // 256 files/group
            Self::Struct => 5, // 32 files/group
            _ => 0,
        }
    }
}

/// The `(pack group, file)` an id-addressed config entity (`enum` / `dbrow`)
/// lives at within its archive, as produced by [`Format::entity_split`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EntitySplit {
    /// The pack group id holding the entity (`id >> bits`).
    pub group: u32,
    /// The file id within that group (`id & (2^bits - 1)`).
    pub file: u32,
}

/// A human hint for a 948 flat-cache archive id with no generic decoder,
/// appended to the `auto` failure so the user knows what the archive holds (and
/// thus whether a format exists / is worth adding). Empty for truly unknown ids.
fn archive_hint(archive: u32) -> String {
    let kind = match archive {
        2 => Some("config (use --group <config group: 40 dbtable / 41 dbrow / 11 param / …>)"),
        16 => Some("loc config (no generic decoder yet)"),
        20 => Some("seq config (no generic decoder yet)"),
        21 => Some("spot config (no generic decoder yet)"),
        12 => Some("clientscripts (use the `cs2` / `explain-interface` tooling)"),
        5 => Some("map squares (use the `unpack` map tooling)"),
        _ => None,
    };
    kind.map_or_else(String::new, |k| format!(" (archive {archive} is {k})"))
}

/// Options for [`run`].
pub struct DecodeOptions<'a> {
    /// Cache archive id (used for `auto` inference and reporting).
    pub archive: u32,
    /// Group id within the archive.
    pub group: u32,
    /// Requested format (or `auto`).
    pub format: Format,
    /// Runtime pack root.
    pub pack_root: &'a Path,
    /// When set, export decoded sprites to PNG at this path (sprite format
    /// only). For a multi-sprite sheet (or multi-file group) the sprite index
    /// (and file id) is inserted before the extension.
    pub png: Option<&'a Path>,
    /// Emit JSON instead of the human dump.
    pub json: bool,
}

/// Decode a group and print either a JSON value or a human dump. Any donor
/// pack-root fallback note is printed to stderr first (so JSON stdout stays
/// clean for piping).
pub fn run(opts: &DecodeOptions<'_>) -> Result<()> {
    let DecodeOutput { value, pack_note } = decode_with_note(opts)?;
    if let Some(note) = pack_note {
        eprintln!("{note}");
    }
    if opts.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&value).context("encode decode JSON")?
        );
    } else {
        print!("{}", render_human(opts, &value));
    }
    Ok(())
}

/// The decoded group value plus any pack-root fallback note (for the CLI to
/// surface). Returned by [`decode_with_note`]; [`decode`] drops the note.
pub struct DecodeOutput {
    /// The decoded group as a JSON value.
    pub value: Value,
    /// `Some` when the donor pack served the group (the requested root lacked
    /// it). Already a complete human-readable message.
    pub pack_note: Option<String>,
}

/// Decode the requested group to a JSON value, discarding any fallback note.
/// Thin wrapper over [`decode_with_note`] for callers that don't need the note.
pub fn decode(opts: &DecodeOptions<'_>) -> Result<Value> {
    Ok(decode_with_note(opts)?.value)
}

/// Decode the requested group, routing on the resolved format and falling back
/// to the donor pack when the requested `--pack-root` lacks the group.
pub fn decode_with_note(opts: &DecodeOptions<'_>) -> Result<DecodeOutput> {
    let format = opts.format.resolve(opts.archive)?;
    if opts.png.is_some() && format != Format::Sprite {
        return Err(crate::error::CacheError::message(format!(
            "--png is only valid for --format sprite (got {})",
            format_label(format)
        )));
    }
    let pack_file = format.pack_file_name()?;

    // The id-addressed config formats (enum/dbrow) read `--group` as the config
    // entity id: split it into (pack group, file) and decode the single entity.
    if let Some(split) = format.entity_split(opts.group) {
        return decode_entity(opts, format, pack_file, split);
    }

    // Whole-group formats: dbtable/param read their canonical config group
    // regardless of `--group`; everything else keys by `--group` directly.
    let read_group = format.fixed_config_group().unwrap_or(opts.group);

    let resolved = crate::pack_root::resolve(opts.pack_root, pack_file, read_group)?;
    // Open with the sibling `.patch.js5` merged so a group present only in the
    // patch (e.g. an overlay-added enum group) decodes the same way it loads at
    // runtime, rather than reading as absent.
    let pack = PackArchive::open_with_patch(&resolved.path)
        .with_context(|| format!("open pack {}", resolved.path.display()))?;
    let files = pack.group_files(read_group)?.ok_or_else(|| {
        crate::error::CacheError::message(format!(
            "archive {} group {read_group} absent in {}",
            opts.archive,
            resolved.path.display()
        ))
    })?;

    let shift = format.id_shift();
    let multi_file = files.len() > 1;
    let mut entries = Vec::with_capacity(files.len());
    for (&file_id, bytes) in &files {
        // Reconstruct the real entity id for split archives (npc/obj/struct);
        // for flat groups the file id IS the id.
        let entity_id = if shift == 0 {
            file_id
        } else {
            (read_group << shift) | file_id
        };
        let decoded = decode_payload(format, entity_id, file_id, bytes, opts.png, multi_file)
            .with_context(|| format!("decode group {read_group} file {file_id}"))?;
        entries.push(decoded);
    }

    let value = json!({
        "archive": opts.archive,
        "group": read_group,
        "format": format_label(format),
        "pack": resolved.path.display().to_string(),
        "file_count": files.len(),
        "files": entries,
    });
    Ok(DecodeOutput {
        value,
        pack_note: resolved.note,
    })
}

/// Decode a single id-addressed config entity (`enum` / `dbrow`): resolve the
/// `(group, file)` to the pack that actually holds that FILE (runtime root, else
/// donor), decode it, and report the entity id + the resolved group/file so the
/// id→(group, file) split is visible. Group-level fallback is too coarse here —
/// e.g. Config group 41 (`DBROWTYPE`) always exists in the runtime pack, yet a
/// specific dbrow row may live only in the donor.
fn decode_entity(
    opts: &DecodeOptions<'_>,
    format: Format,
    pack_file: &str,
    split: EntitySplit,
) -> Result<DecodeOutput> {
    let resolved =
        crate::pack_root::resolve_file(opts.pack_root, pack_file, split.group, split.file)?;
    // `--group` IS the entity id for these formats.
    let entity_id = opts.group;
    let decoded = decode_payload(format, entity_id, split.file, &resolved.bytes, None, false)
        .with_context(|| {
            format!(
                "decode {} {entity_id} (archive {} group {} file {})",
                format_label(format),
                opts.archive,
                split.group,
                split.file
            )
        })?;
    let value = json!({
        "archive": opts.archive,
        "group": split.group,
        "file": split.file,
        "id": entity_id,
        "format": format_label(format),
        "pack": resolved.path.display().to_string(),
        "file_count": 1,
        "files": [decoded],
    });
    Ok(DecodeOutput {
        value,
        pack_note: resolved.note,
    })
}

/// Decode one file payload under a concrete (non-auto) format into JSON.
/// `entity_id` is the reconstructed real id (for split archives), `file_id` the
/// raw per-group file id (reported on font/sprite outputs that key by file).
///
/// For `Format::Sprite`, when `png` is set this ALSO writes the decoded
/// sprite(s) to PNG (a side effect) and records the written path(s) in the
/// returned JSON; `multi_file` disambiguates the file id in the PNG name when
/// the group holds more than one file.
fn decode_payload(
    format: Format,
    entity_id: u32,
    file_id: u32,
    bytes: &[u8],
    png: Option<&Path>,
    multi_file: bool,
) -> Result<Value> {
    match format {
        Format::Sprite => decode_sprite(file_id, bytes, png, multi_file),
        Format::FontMetrics => {
            let m = FontMetrics::decode(bytes)?;
            let ink = m.glyph_height.iter().filter(|&&h| h > 0).count();
            Ok(json!({
                "file": file_id,
                "version": m.version,
                "has_kerning": m.has_kerning,
                "atlas_w": m.atlas_w,
                "atlas_h": m.atlas_h,
                "ascent": m.ascent,
                "descent": m.descent,
                "line_height": m.line_height,
                "divisor": m.divisor,
                "ink_glyphs": ink,
            }))
        }
        Format::FontMetrics2 => {
            let r = ModernFontRef::decode(bytes)?;
            Ok(match r {
                ModernFontRef::TtfRef { face, size_px } => json!({
                    "file": file_id,
                    "fmt": 2,
                    "face": face,
                    "size_px": size_px,
                }),
                ModernFontRef::Fmt1Bitmap {
                    target_ascent,
                    ascent,
                    descent,
                    divisor,
                    line_height,
                } => json!({
                    "file": file_id,
                    "fmt": 1,
                    "target_ascent": target_ascent,
                    "ascent": ascent,
                    "descent": descent,
                    "divisor": divisor,
                    "line_height": line_height,
                }),
            })
        }
        Format::Ttf => {
            let face = ExtractedFace::from_payload(bytes.to_vec())?;
            let kind = match face.kind {
                FaceKind::TrueType => "truetype",
                FaceKind::OpenTypeCff => "opentype-cff",
            };
            Ok(json!({
                "file": file_id,
                "kind": kind,
                "bytes": face.bytes.len(),
            }))
        }
        Format::Interface => {
            // Build 947 is the donor numbering the runtime base decodes with.
            let lines = crate::interface::parse_component(file_id, bytes, crate::constants::BUILD)
                .unwrap_or_else(|e| {
                    vec![
                        format!("[com{}]", file_id & 0xFFFF),
                        format!("parse_error={e}"),
                    ]
                });
            Ok(json!({ "component": file_id, "fields": lines }))
        }
        Format::DbTable => to_json(&crate::config::parse_dbtable(entity_id, bytes)?),
        Format::DbRow => Ok(dbrow_to_typed_json(&crate::config::parse_dbrow(
            entity_id, bytes,
        )?)),
        Format::Enum => to_json(&crate::config::parse_enum(entity_id, bytes)?),
        Format::Struct => to_json(&crate::config::parse_struct(entity_id, bytes)?),
        Format::Param => to_json(&crate::config::parse_param(entity_id, bytes)?),
        Format::Npc => to_json(&crate::config::parse_npc(entity_id, bytes)?),
        Format::Obj => to_json(&crate::config::parse_obj(entity_id, bytes)?),
        Format::Auto => Err(crate::error::CacheError::message(
            "decode: auto format must be resolved before decode_payload",
        )),
    }
}

/// Serialize an existing `Serialize` config entry into a `serde_json::Value`.
fn to_json<T: Serialize>(entry: &T) -> Result<Value> {
    serde_json::to_value(entry).context("serialize config entry")
}

/// Build the **typed** JSON for a dbrow: each column carries its `ScriptVarType`
/// tuple as both names (`types`) and raw ids (`type_ids`), and its rows as raw
/// value tuples. Surfacing the per-column tuple makes a multi-element column's
/// element indices explicit — e.g. the table-235 recipe column 3 is an
/// `(obj, int, int)` 3-tuple whose element index 2 (NOT the column index 3) is
/// the focus component id, which the bare `[33, 0, 0]` type ids hide.
fn dbrow_to_typed_json(entry: &crate::config::DbRowEntry) -> Value {
    let columns: Vec<Value> = entry
        .columns
        .iter()
        .map(|c| {
            let types: Vec<String> = c
                .tuple_types
                .iter()
                .map(|&t| {
                    crate::config::script_var_type_name(t)
                        .map_or_else(|| format!("type{t}"), str::to_string)
                })
                .collect();
            let rows: Vec<Value> = c
                .rows
                .iter()
                .map(|row| Value::Array(row.iter().map(scalar_raw).collect()))
                .collect();
            json!({
                "column": c.column,
                "types": types,
                "type_ids": c.tuple_types,
                "rows": rows,
            })
        })
        .collect();
    json!({
        "id": entry.id,
        "table": entry.table,
        "columns": columns,
    })
}

/// A dbrow scalar as a raw JSON value (number/string), dropping the
/// `ScalarValue` kind tag — the column's `types` already names the type, so the
/// values stay terse (`[55243, 1, 1]`).
fn scalar_raw(v: &crate::config::ScalarValue) -> Value {
    match v {
        crate::config::ScalarValue::Int(i) => json!(i),
        crate::config::ScalarValue::Long(l) => json!(l),
        crate::config::ScalarValue::Str(s) => json!(s),
    }
}

/// Decode a sprite-sheet group ([`SpriteSheet`]) to JSON, optionally exporting
/// each sprite to PNG. Handles both the paletted (fmt-0) and full-colour
/// (fmt-1) sheets via the shared decoder.
fn decode_sprite(
    file_id: u32,
    bytes: &[u8],
    png: Option<&Path>,
    multi_file: bool,
) -> Result<Value> {
    let sheet = SpriteSheet::decode(bytes)?;
    let multi_sprite = sheet.sprites.len() > 1;
    let mut png_written = Vec::new();
    let mut sub = Vec::with_capacity(sheet.sprites.len());
    for (i, s) in sheet.sprites.iter().enumerate() {
        if let Some(base) = png {
            let path = sprite_png_path(base, file_id, multi_file, i, multi_sprite);
            sprite::write_png(s, &path)?;
            png_written.push(path.display().to_string());
        }
        sub.push(json!({
            "index": i,
            "width": s.width,
            "height": s.height,
            "translucent": s.is_translucent(),
            "inked_px": s.inked_px(),
            "padding": [s.padding_left, s.padding_top, s.padding_right, s.padding_bottom],
        }));
    }
    // `sheet.sprites` is always non-empty (the decoder rejects a zero count).
    let first = &sheet.sprites[0];
    let mut out = json!({
        "file": file_id,
        "fmt": if sheet.paletted { "paletted" } else { "full" },
        "count": sheet.sprites.len(),
        "canvas_w": sheet.canvas_width,
        "canvas_h": sheet.canvas_height,
        "width": first.width,
        "height": first.height,
        "translucent": first.is_translucent(),
        "inked_px": first.inked_px(),
    });
    if multi_sprite {
        out["sprites"] = Value::Array(sub);
    }
    if !png_written.is_empty() {
        out["png"] = json!(png_written);
    }
    Ok(out)
}

/// Build the PNG output path for one sprite. The base `path` is used as-is for a
/// single sprite in a single-file group; otherwise the sprite index (`.N`) and,
/// for multi-file groups, the file id (`.fN`) are inserted before the
/// extension so nothing collides.
fn sprite_png_path(
    base: &Path,
    file_id: u32,
    multi_file: bool,
    sprite_idx: usize,
    multi_sprite: bool,
) -> PathBuf {
    if !multi_file && !multi_sprite {
        return base.to_path_buf();
    }
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("sprite");
    let ext = base.extension().and_then(|s| s.to_str()).unwrap_or("png");
    let parent = base.parent().unwrap_or_else(|| Path::new("."));
    let file_tag = if multi_file {
        format!(".f{file_id}")
    } else {
        String::new()
    };
    let sprite_tag = if multi_sprite {
        format!(".{sprite_idx}")
    } else {
        String::new()
    };
    parent.join(format!("{stem}{file_tag}{sprite_tag}.{ext}"))
}

/// Human label for a resolved format.
const fn format_label(format: Format) -> &'static str {
    match format {
        Format::Auto => "auto",
        Format::Sprite => "sprite",
        Format::FontMetrics => "fontmetrics",
        Format::FontMetrics2 => "fontmetrics2",
        Format::Ttf => "ttf",
        Format::Interface => "interface",
        Format::DbTable => "dbtable",
        Format::DbRow => "dbrow",
        Format::Enum => "enum",
        Format::Struct => "struct",
        Format::Param => "param",
        Format::Npc => "npc",
        Format::Obj => "obj",
    }
}

/// Render a decoded value as a compact human dump, dispatching on the format so
/// the id-addressed typed config formats (`dbrow` / `enum`) print their tuples
/// and key/value pairs readably; everything else uses the generic dump.
fn render_human(opts: &DecodeOptions<'_>, value: &Value) -> String {
    match value.get("format").and_then(Value::as_str) {
        Some("dbrow") => render_dbrow(opts, value),
        Some("enum") => render_enum(opts, value),
        _ => render_generic(opts, value),
    }
}

/// The generic compact dump: a header line then one line of `key=value` scalars
/// per file (with interface field-lines indented under their component).
fn render_generic(opts: &DecodeOptions<'_>, value: &Value) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let format = value.get("format").and_then(Value::as_str).unwrap_or("?");
    let count = value.get("file_count").and_then(Value::as_u64).unwrap_or(0);
    // Prefer the group actually read (config formats override `--group` with
    // their canonical config group, e.g. dbtable → 40).
    let group = value
        .get("group")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| u64::from(opts.group));
    let _ = writeln!(
        out,
        "archive {} group {group} — format {format}, {count} file(s)",
        opts.archive
    );
    if let Some(files) = value.get("files").and_then(Value::as_array) {
        for f in files {
            // One compact line per file: its key/value scalars.
            let mut parts = Vec::new();
            if let Some(map) = f.as_object() {
                for (k, v) in map {
                    if k == "fields" {
                        // Interface components: print each field line indented.
                        continue;
                    }
                    parts.push(format!("{k}={}", scalar(v)));
                }
            }
            let _ = writeln!(out, "  {}", parts.join(" "));
            if let Some(fields) = f.get("fields").and_then(Value::as_array) {
                for line in fields {
                    if let Some(s) = line.as_str() {
                        let _ = writeln!(out, "      {s}");
                    }
                }
            }
        }
    }
    out
}

/// Render a typed dbrow: a header (id / archive / group / file / table / name)
/// then one line per column showing the `ScriptVarType` tuple signature and the
/// row tuple(s) — e.g. `col  3  (obj, int, int) = [55243, 1, 1]`.
fn render_dbrow(opts: &DecodeOptions<'_>, value: &Value) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let (group, file, id) = entity_coords(value);
    let dbrow = value
        .get("files")
        .and_then(Value::as_array)
        .and_then(|a| a.first());
    let _ = write!(
        out,
        "dbrow {id} (archive {} group {group} file {file})",
        opts.archive
    );
    if let Some(table) = dbrow.and_then(|d| d.get("table")).and_then(Value::as_u64) {
        let _ = write!(out, " table {table}");
    }
    if let Some(name) = dbrow.and_then(dbrow_name) {
        let _ = write!(out, "  \"{name}\"");
    }
    let _ = writeln!(out);
    if let Some(cols) = dbrow
        .and_then(|d| d.get("columns"))
        .and_then(Value::as_array)
    {
        for col in cols {
            let cnum = col.get("column").and_then(Value::as_u64).unwrap_or(0);
            let types: Vec<&str> = col
                .get("types")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            // arity 1 → bare type name; arity >1 → `(t0, t1, …)`.
            let sig = if types.len() == 1 {
                types[0].to_string()
            } else {
                format!("({})", types.join(", "))
            };
            let empty = Vec::new();
            let rows = col.get("rows").and_then(Value::as_array).unwrap_or(&empty);
            let mult = if rows.len() > 1 {
                format!(" ×{}", rows.len())
            } else {
                String::new()
            };
            let vals = rows
                .iter()
                .map(render_row_tuple)
                .collect::<Vec<_>>()
                .join(" ");
            let _ = writeln!(out, "  col {cnum:>3}  {sig}{mult} = {vals}");
        }
    }
    out
}

/// Render an enum: a header then the input/output `ScriptVarType` names and the
/// key→value pairs (10 per line) — readable proof of e.g. an `int → dbrow` sort
/// enum's 25 entries.
fn render_enum(opts: &DecodeOptions<'_>, value: &Value) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let (group, file, id) = entity_coords(value);
    let _ = writeln!(
        out,
        "enum {id} (archive {} group {group} file {file})",
        opts.archive
    );
    if let Some(e) = value
        .get("files")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        let in_t = type_name_opt(e.get("input_type_id"));
        let out_t = type_name_opt(e.get("output_type_id"));
        let values = e.get("values").and_then(Value::as_array);
        let n = values.map_or(0, Vec::len);
        let _ = writeln!(out, "  input={in_t} output={out_t}  {n} value(s)");
        if let Some(values) = values {
            let pairs: Vec<String> = values
                .iter()
                .map(|p| {
                    let k = p.get("key").map(scalar).unwrap_or_default();
                    let v = p.get("value").map(render_enum_value).unwrap_or_default();
                    format!("{k}={v}")
                })
                .collect();
            for chunk in pairs.chunks(10) {
                let _ = writeln!(out, "    {}", chunk.join(" "));
            }
        }
    }
    out
}

/// The `(group, file, id)` of an id-addressed entity output (0 when absent).
fn entity_coords(value: &Value) -> (u64, u64, u64) {
    let get = |k: &str| value.get(k).and_then(Value::as_u64).unwrap_or(0);
    (get("group"), get("file"), get("id"))
}

/// The dbrow's display name — the first string value of column 0 (the
/// convention table-235 and friends follow), if present.
fn dbrow_name(dbrow: &Value) -> Option<String> {
    let name_col = dbrow
        .get("columns")?
        .as_array()?
        .iter()
        .find(|c| c.get("column").and_then(Value::as_u64) == Some(0))?;
    name_col
        .get("rows")?
        .as_array()?
        .first()?
        .as_array()?
        .first()?
        .as_str()
        .map(str::to_string)
}

/// One dbrow row tuple: a bare value for arity 1, else `[v0, v1, …]`.
fn render_row_tuple(row: &Value) -> String {
    let elems: Vec<String> = row
        .as_array()
        .map(|a| a.iter().map(render_value).collect())
        .unwrap_or_default();
    if elems.len() == 1 {
        elems.into_iter().next().unwrap_or_default()
    } else {
        format!("[{}]", elems.join(", "))
    }
}

/// An enum value's inner scalar (it serialises as a `{kind, value}` tag).
fn render_enum_value(v: &Value) -> String {
    render_value(v.get("value").unwrap_or(v))
}

/// `name(id)` for an optional `ScriptVarType` id field, or `none` when absent.
fn type_name_opt(v: Option<&Value>) -> String {
    v.and_then(Value::as_u64).map_or_else(
        || "none".to_string(),
        |id| {
            let name = u16::try_from(id)
                .ok()
                .and_then(crate::config::script_var_type_name)
                .unwrap_or("?");
            format!("{name}({id})")
        },
    )
}

/// Render a JSON value compactly, quoting strings so they read as values.
fn render_value(v: &Value) -> String {
    match v {
        Value::String(s) => format!("\"{s}\""),
        other => scalar(other),
    }
}

/// Render a JSON scalar compactly (arrays/objects fall back to JSON).
fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

/// Convenience default pack root path for the CLI dispatch.
#[must_use]
pub fn default_pack_root() -> PathBuf {
    PathBuf::from(DEFAULT_PACK_ROOT)
}

#[cfg(test)]
mod tests {
    use super::sprite_png_path;
    use std::path::Path;

    #[test]
    fn png_path_single_sprite_single_file_is_verbatim() {
        let p = sprite_png_path(Path::new("/tmp/15385.png"), 0, false, 0, false);
        assert_eq!(p, Path::new("/tmp/15385.png"));
    }

    #[test]
    fn png_path_multi_sprite_inserts_index() {
        let p = sprite_png_path(Path::new("/tmp/sheet.png"), 0, false, 2, true);
        assert_eq!(p, Path::new("/tmp/sheet.2.png"));
    }

    #[test]
    fn png_path_multi_file_inserts_file_id() {
        let p = sprite_png_path(Path::new("/tmp/s.png"), 7, true, 0, false);
        assert_eq!(p, Path::new("/tmp/s.f7.png"));
    }

    #[test]
    fn png_path_multi_file_and_multi_sprite_inserts_both() {
        let p = sprite_png_path(Path::new("img.png"), 7, true, 3, true);
        assert_eq!(p, Path::new("img.f7.3.png"));
    }
}
