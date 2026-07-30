//! Milestone-1 driver (plan §9 steps 1–2 / §11): re-port the City of Um "Ritual
//! selection" (interface 1224) CS2 scripts through the port layer — the BYTE-EXACT
//! oracle against the 99 committed `server/cache-patches/ritual-pedestal-948/
//! scripts/*.asm.ts`.
//!
//! This reproduces `build-ritual-scripts.py` as a typed pipeline over the
//! [`crate::port`] layer: decode each donor (948) script to [`Cs2Ir`], apply the
//! routine 948→910 lowerings ([`crate::port::lower`]) + the three surgical
//! composite-opcode neutralisations (17785 / 17523 / 17804), resolve proc ids
//! through the pinned [`ProcAllocator`] (the oracle's free-id assignment, declared
//! here as data — plan §6 `proc_alloc`), and emit the reversible `@cs2` asm with
//! the ritual header. The output must equal the committed listings byte-for-byte.
//!
//! The closure (which scripts are spliced, which are skill-29-owned, the free-id
//! remap, the stylesheet/colour/runeday stubs, the type-4 override) is the same
//! data the Python carried — the layer makes the *transforms* typed and the
//! validation intrinsic; the *port-specific facts* (which db constants are field
//! ids, the pinned free-id assignment, the stub bodies) remain declared data, as
//! the plan prescribes.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::cache_bail as bail;
use crate::config::DbTableEntry;
use crate::error::{Context, Result};
use crate::port::book::BuildDescriptor;
use crate::port::encode::ProcAllocator;
use crate::port::ir::cs2::{Cs2Ir, DbField, Header, Insn, Operand};
use crate::port::lower;
use crate::port::lower::renumber::renumber_with_map;
use crate::script::script_to_asm;

// ── Port config (mirrors build-ritual-scripts.py) ────────────────────────────

/// 948-format db-field constants the ritual splice touches (dbtables 234/235/236).
/// A `push_constant_string int:N` equal to one of these is the donor
/// `table<<12|column<<4|tuple` packing → re-packed to the 910 `table<<8|column`
/// layout (the `>>4`). Exactly `RITUAL_DB_FIELDS` in the Python.
const RITUAL_DB_FIELDS: &[i32] = &[
    958_480, 958_545, 958_592, // table 234 (cols 1/5/8)
    962_560, 962_576, 962_592, 962_608, 962_609, 962_610, 962_611, 962_640, // table 235
    962_656, 962_672, 962_688, 962_704, 962_720, 962_736, 962_768, 962_784, // table 235
    962_800, 962_832, // table 235
    966_674, 966_704, 966_736, 966_768, 966_784, 966_800, 966_816, // table 236
];

/// The 12 closure scripts owned by `SKILL_29_GUIDE_CORE_SCRIPT_PATCHES` (a cache
/// group has one patch). Excluded from the ritual splice — the skills-29 copies
/// are the single source. Mirrors `SKILL_29_SHARED_IDS`.
const SKILL_29_SHARED_IDS: &[i32] = &[
    17495, 17498, 17503, 17504, 17505, 17507, 17510, 17511, 17512, 17513, 17522, 17527,
];

/// The full missing-from-910 transitive closure of interface 1224 (the SPLICE set,
/// before excluding the skill-29-shared ids), in the Python's order. Each is
/// re-emitted from its reversible transpile at its NATIVE id.
///
/// 17805 (the `cc_setonvartransmit(varp 11181)` Output-recompute callback that 17804
/// registers; body `push arg0; gosub 17806; return`) was MISSING from the Python's
/// list: its closure walk — like the old `script_callees` — followed only
/// `gosub_with_params` edges, not the hook-callback id pushed as a plain int constant
/// before the hook opcode. The closure walk now follows those edges (see
/// [`crate::explain_transitive::hook_callees`]); 17805 is its re-pinned output.
const SPLICE_IDS_RAW: &[i32] = &[
    14441, 14488, 16387, 17495, 17496, 17497, 17498, 17499, 17500, 17501, 17502, 17503, 17504,
    17505, 17506, 17507, 17508, 17509, 17510, 17511, 17512, 17513, 17514, 17515, 17516, 17517,
    17518, 17522, 17523, 17524, 17525, 17527, 17528, 17529, 17530, 17531, 17532, 17533, 17534,
    17535, 17536, 17537, 17538, 17539, 17540, 17541, 17542, 17634, 17784, 17785, 17786, 17787,
    17788, 17789, 17790, 17791, 17792, 17793, 17794, 17795, 17796, 17797, 17798, 17799, 17800,
    17801, 17802, 17803, 17804, 17805, 17806, 17807, 17808, 17809, 17810, 17811, 17812, 17816,
    17828, 17829, 17830, 17831, 18409, 18411, 18412, 18417, 18418, 18420, 18423, 18424, 18437,
    18520, 18985, 19066, 19657, 16851, 16861,
];

/// Proc-id COLLISION remap: `donor id → free 910 id`. The render helpers (and the
/// same-arity detail/render collisions, incl. `cc_add_graphic` 2994) are 948-only
/// procs colliding with unrelated — or same-named-but-differently-ordered — 910-base
/// ids; spliced at free ids absent from both books. Mirrors `RENDER_HELPER_REMAP`
/// exactly (the pinned free-id assignment the oracle defines).
const RENDER_HELPER_REMAP: &[(i32, i32)] = &[
    (1212, 20817),
    (1526, 20800),
    // `cc_add_graphic` (the ✓/✗ requirement-check icon builder, called by 17812):
    // donor 2994 is `(parent, subid, x, y, xmode, ymode, w, h, wmode, hmode, gfx)`
    // but 910-base 2994 (also `cc_add_graphic`) is `(parent, subid, w, h, x, y, gfx,
    // hflip, vflip, tiling, trans)` — SAME 11-int arity, DIFFERENT arg order, so the
    // collision slipped past the arity check (like the sibling 2995 → 20801 text
    // helper below). On the 910-base body the donor's `y` (the running line offset)
    // lands in the `h` slot and the donor's `w` (18) lands in the `gfx` slot; 17812
    // then `cc_getheight`s that mis-created graphic and folds the bogus height back
    // into the running offset, so EVERY subsequent requirement line (text + graphic)
    // gets a Y of ~`(1224<<16)+offset` and paints ~80M px off-screen. Spliced at free
    // id 20820 with the donor body so 17812 calls the correctly-ordered copy.
    (2994, 20820),
    (2995, 20801),
    (3686, 20802),
    (5360, 20803),
    (7775, 20804),
    (7852, 20805),
    (7853, 20806),
    (7872, 20807),
    (7886, 20808),
    (7889, 20809),
    (9731, 20810),
    (10643, 20811),
    (10644, 20812),
    (10684, 20813),
    (15709, 20814),
    (16748, 20815),
    (17063, 20816),
    (18419, 20818),
    (1296, 20819),
    (11205, 20821),
    (13033, 20822),
    // Sort/filter DROPDOWN subtree (17790, un-stubbed 2026-06-18 now that 910 has
    // the type-16 list + `cc_setondropdownselect`): the two CC-render helpers
    // `cc_add_dropdown` (7895, donor 11 int args vs 910-base 0) and the list
    // populate helper (7909, donor 4 vs 910-base 3) COLLIDE with unrelated 910-base
    // ids → spliced at free ids. 15961 (`cc_set_stylesheet_scrollbar`) is donor-NEW
    // (free in 910 base) but uses the 948-only `cc_scrollbar_setvisible`/`setup`
    // opcodes 910 has no handler for → spliced as a signature-matching stylesheet
    // STUB (see STYLESHEET_STUB_OLD_IDS); the type-16 list still decodes + renders
    // its own scrollbar from the 1224 component bytes, so only the 948-only dynamic
    // scrollbar re-skin is dropped (same treatment as the sibling stylesheet helpers).
    (7895, 20823),
    (7909, 20824),
    (15961, 20825),
    // 949 live skin-varbit callbacks registered by the two constant compatibility
    // style helpers. Both ids collide with unrelated 910 procedures.
    (10699, 20826),
    (10700, 20827),
];

/// Donor stylesheet helpers spliced as signature-matching no-op stubs (the
/// 948-only stylesheet db table NPEs on 910). Keyed by OLD donor id. Mirrors
/// `STYLESHEET_STUB_OLD_IDS`. 15961 (`cc_set_stylesheet_scrollbar`, the dropdown's
/// scrollbar styler) joins them: its `cc_scrollbar_setvisible`/`cc_scrollbar_setup`
/// opcodes are 948-only with no 910 handler, and the type-16 list draws its own
/// scrollbar from the cache bytes — so the dynamic re-skin is a stack-neutral no-op.
const STYLESHEET_STUB_OLD_IDS: &[i32] = &[5360, 10684, 16748];

/// 948-only Runeday/seasonal helper → `return 0` stub. Mirrors
/// `RUNEDAY_STUB_OLD_IDS`.
const RUNEDAY_STUB_OLD_IDS: &[i32] = &[11205];

/// Cross-check ONLY (the live source of truth is the dbtable schema — see
/// [`ColumnArity`]). The two ritual db-table columns historically read with a
/// SINGLE-ELEMENT selector (`tuple>0`) and their known tuple arity, verified
/// against the live dbrows:
///   * table 235 col 3 = `(obj, int, int)` → 3  (recipe focus: objId/qty/focusId)
///   * table 234 col 5 = `(loc, coord)`    → 2  (ritual site: pedestal loc/coord)
/// [`ColumnArity::resolve`] debug-asserts the schema-derived arity equals this pin
/// for these two columns, so a regression in the dbtable reader (or a donor-pack
/// schema change) trips a test rather than silently shipping. Any OTHER multi-
/// element column now auto-resolves from the schema with no entry here, and a
/// `tuple>0` read whose arity the schema can't yield is a hard error in
/// [`lower::dbfield_select_element`] — no hand-pin required, no silent guess.
#[cfg(debug_assertions)]
const RITUAL_COLUMN_ARITY: &[((u32, u32), u32)] = &[((235, 3), 3), ((234, 5), 2)];

/// The donor `text_body_default` colour (dbrow 344/2100): 0xE3D7CF.
const RITUAL_TEXT_COLOUR: i32 = 14_931_919;
/// The rasterized body font for the constant text defaults (non-dropdown rows/detail).
const RITUAL_TEXT_FONT: i32 = 58;
/// The sort dropdown's resolved stylesheet id, baked into `cc_set_stylesheet` (10643).
/// `interface_skin` dbrow 4487 (passed to `cc_add_dropdown`) → dbtable 132 col 0,
/// default skin (varbit 22875 = 0) → stylesheet 114 (inherits list.text.font=26 /
/// list.text.colour=0xE3D7CF / button+body sprites from parent 55). The 948 dbtable
/// resolution is baked here since table 132 is absent on 910. `cc_setstylesheet` only
/// styles type-16 components, so this is a no-op on any non-dropdown `cc_set_stylesheet`
/// caller (their constant defaults stand). Font 26 is rasterized into the overlay.
const RITUAL_DROPDOWN_STYLESHEET: i32 = 114;

// ── The driver ───────────────────────────────────────────────────────────────

/// A re-ported script ready to write: the export id it lands at, and the full
/// `.asm.ts` text (header comment + reversible asm body).
pub struct PortedScript {
    /// The id the listing is written under (`script<id>.asm.ts`).
    pub out_id: i32,
    /// The full file text.
    pub text: String,
}

/// Decodes a 948 clientscript group id to its [`Cs2Ir`]-ready [`CompiledScript`].
/// Both the CLI (cache-backed) and the oracle test supply one; the driver never
/// touches the filesystem directly, so it is fast (one cache load) and testable.
pub type ScriptSource<'a> = dyn Fn(i32) -> Result<crate::script::CompiledScript> + 'a;

/// Loads the donor (948) [`DbTableEntry`] for a dbtable id, or `None` when the
/// table is absent from the pack. The element-select lowering reads it to learn a
/// column's tuple arity directly from the live schema (no hand-maintained pin); a
/// unit test and the CLI supply a real cache-backed one, and `dbfield_select_element`
/// unit tests use a fixture, so the driver never touches the filesystem itself.
pub type DbTableSource<'a> = dyn Fn(u32) -> Result<Option<DbTableEntry>> + 'a;

/// Schema-aware tuple-arity resolver for [`lower::dbfield_select_element`]: given a
/// `(table, column)` it returns the column's tuple length straight from the donor
/// dbtable schema — `tuple_types[column].len()` — caching each parsed table since a
/// ritual script reads the same table repeatedly. This REPLACES the old
/// hand-maintained `RITUAL_COLUMN_ARITY` map: every multi-element column any UI
/// touches resolves automatically, and a column the schema can't yield stays a hard
/// error in the pass (a db-read mistranslation fails at PORT time, not by screenshot).
struct ColumnArity<'a> {
    tables: &'a DbTableSource<'a>,
    /// Parsed-table cache (`None` = table absent from the pack). Keyed by table id.
    cache: RefCell<HashMap<u32, Option<DbTableEntry>>>,
}

impl<'a> ColumnArity<'a> {
    fn new(tables: &'a DbTableSource<'a>) -> Self {
        Self {
            tables,
            cache: RefCell::new(HashMap::new()),
        }
    }

    /// The tuple arity of `(table, column)` from the donor schema, or `None` when
    /// the table, the column, or its type tuple is absent / the load errors.
    fn resolve(&self, table: u32, column: u32) -> Option<u32> {
        // Cache the parsed table (a script reads the same table many times). A load
        // error is treated as "absent" so the caller raises the precise port error.
        if !self.cache.borrow().contains_key(&table) {
            let parsed = (self.tables)(table).unwrap_or(None);
            self.cache.borrow_mut().insert(table, parsed);
        }
        let borrow = self.cache.borrow();
        let entry = borrow.get(&table)?.as_ref()?;
        let col = entry
            .columns
            .iter()
            .find(|c| u32::from(c.column) == column)?;
        if col.tuple_types.is_empty() {
            return None;
        }
        let arity = u32::try_from(col.tuple_types.len()).ok()?;
        // Cross-check against the historical pin for the two known ritual columns:
        // a divergence means the dbtable reader (or the donor pack) changed under us.
        #[cfg(debug_assertions)]
        if let Some((_, pinned)) = RITUAL_COLUMN_ARITY
            .iter()
            .find(|((t, c), _)| *t == table && *c == column)
        {
            debug_assert_eq!(
                arity, *pinned,
                "schema arity for table {table} column {column} ({arity}) disagrees with the \
                 pinned cross-check ({pinned}) — the dbtable reader or donor pack changed"
            );
        }
        Some(arity)
    }
}

/// Re-port the whole ritual closure through the port layer, producing the set of
/// `.asm.ts` listings. `source` decodes a 948 clientscript group id to its
/// `CompiledScript` (the donor side); `tables` loads the donor dbtable schema that
/// the `db_getfield` element-select lowering reads to learn each column's tuple
/// arity (replacing the old hand-maintained pin — see [`ColumnArity`]).
pub fn port_ritual_scripts(
    source: &ScriptSource<'_>,
    tables: &DbTableSource<'_>,
    descriptor_948: &BuildDescriptor,
    descriptor_910: &BuildDescriptor,
) -> Result<Vec<PortedScript>> {
    port_ritual_scripts_for_build(source, tables, descriptor_948, descriptor_910, 948)
}

/// Revision-explicit ritual port. Revision 949 retains the byte-identical 1224
/// interface but supplies the current VM scripts (enabled/style getters,
/// scrollbar setup, and the restored button/skin callbacks).
pub fn port_ritual_scripts_for_build(
    source: &ScriptSource<'_>,
    tables: &DbTableSource<'_>,
    descriptor_source: &BuildDescriptor,
    descriptor_910: &BuildDescriptor,
    source_build: u32,
) -> Result<Vec<PortedScript>> {
    let mut out = Vec::new();
    let alloc = ritual_allocator();
    let arity = ColumnArity::new(tables);
    let field_set: std::collections::HashSet<i32> = RITUAL_DB_FIELDS.iter().copied().collect();

    // The native-id splice set, skill-29-shared excluded.
    let splice_ids: Vec<i32> = SPLICE_IDS_RAW
        .iter()
        .copied()
        .filter(|id| !SKILL_29_SHARED_IDS.contains(id))
        .collect();

    for sid in splice_ids {
        let mut ir = decode_ritual_ir(source, sid, descriptor_source, &field_set)?;
        // (17785 no longer needs a hand-bumped SCRATCH local: its 17503 calls now
        // return a single focus id — fixed at the reader by dbfield_select_element —
        // so there is no per-call over-return to undo. Any scratch the element
        // selects in THIS script need is allocated by the pass itself.)
        apply_common_rewrites(sid, &mut ir, descriptor_910, &arity)?;
        apply_surgical_rewrites(sid, &mut ir)?;
        let body = render_asm(&ir, descriptor_910, &alloc)?;
        out.push(PortedScript {
            out_id: sid,
            text: format!("{}\n{}", faithful_header(source_build, sid), body),
        });
    }

    // The colliding render-helper closure, emitted at free ids.
    for &(old_id, new_id) in RENDER_HELPER_REMAP {
        let headers_ir = decode_ritual_ir(source, old_id, descriptor_source, &field_set)?;
        if STYLESHEET_STUB_OLD_IDS.contains(&old_id) {
            let body = build_stylesheet_stub(&headers_ir);
            out.push(PortedScript {
                out_id: new_id,
                text: format!(
                    "{}\n{}",
                    stylesheet_stub_header(source_build, old_id, new_id),
                    asm_from_header_and_lines(&headers_ir.header, &body)
                ),
            });
            continue;
        }
        if let Some(body) = colour_stub_listing(old_id) {
            out.push(PortedScript {
                out_id: new_id,
                text: format!(
                    "{}\n{}",
                    colour_helper_header(source_build, old_id, new_id),
                    asm_from_header_and_lines(&headers_ir.header, &body)
                ),
            });
            continue;
        }
        if RUNEDAY_STUB_OLD_IDS.contains(&old_id) {
            let body = vec![
                "// @cs2 push_constant_string int:0".to_string(),
                "// @cs2 return 0".to_string(),
            ];
            out.push(PortedScript {
                out_id: new_id,
                text: format!(
                    "{}\n{}",
                    runeday_stub_header(source_build, old_id, new_id),
                    asm_from_header_and_lines(&headers_ir.header, &body)
                ),
            });
            continue;
        }
        // Faithful helper: routine rewrites + remap. Helper 7852 keeps its native
        // type-10 Button now that the compatibility client decodes and executes the
        // complete button worker family.
        let mut ir = headers_ir;
        apply_common_rewrites(old_id, &mut ir, descriptor_910, &arity)?;
        let body = render_asm(&ir, descriptor_910, &alloc)?;
        out.push(PortedScript {
            out_id: new_id,
            text: format!("{}\n{}", helper_header(source_build, old_id, new_id), body),
        });
    }

    // 17790 (the dropdown onload) is now a FAITHFUL native-id splice in
    // SPLICE_IDS_RAW: it creates the type-16 list (gosub 7895 → free id), populates
    // it (gosub 7909 → free id), and registers `cc_setondropdownselect 17791` — all
    // representable on 910 since 2026-06-18. (Was a no-op mount stub while the
    // dropdown opcode family was 948-only.)

    Ok(out)
}

/// A [`ScriptSource`] backed by a flat 948 cache: decode the single-file
/// clientscript group at `group_id` with the 948 opcode book. Every ritual id is
/// a single-file group keyed by its id (file 0). The index is decoded once and
/// borrowed by the returned closure.
pub fn cache_source<'a>(
    cache: &'a crate::cache::FlatCache,
    index: &'a crate::js5::ArchiveIndex,
    book_948: &'a crate::script::OpcodeBook,
) -> impl Fn(i32) -> Result<crate::script::CompiledScript> + 'a {
    flat_cache_source(cache, index, book_948, 948)
}

/// A [`ScriptSource`] backed by a flat cache at an explicit `build` (948 donor or
/// 910 base). The single-file group's bytes are decoded with `book` at `build`.
pub fn flat_cache_source<'a>(
    cache: &'a crate::cache::FlatCache,
    index: &'a crate::js5::ArchiveIndex,
    book: &'a crate::script::OpcodeBook,
    build: u32,
) -> impl Fn(i32) -> Result<crate::script::CompiledScript> + 'a {
    move |group_id: i32| {
        let gid = u32::try_from(group_id)
            .with_context(|| format!("negative clientscript group id {group_id}"))?;
        let files =
            cache.group_files_with_index(index, crate::constants::ARCHIVE_CLIENTSCRIPTS, gid)?;
        let (_, bytes) = files
            .into_iter()
            .min_by_key(|(file, _)| *file)
            .with_context(|| format!("clientscript group {group_id} is empty"))?;
        crate::script::decode_script(&bytes, book, build)
            .with_context(|| format!("decode clientscript group {group_id} (build {build})"))
    }
}

/// A [`DbTableSource`] backed by a flat cache: load+parse the donor dbtable at
/// `table_id` (config archive 2, group [`crate::constants::CONFIG_GROUP_DBTABLE`],
/// file = table id — the `bits=0` split the server's `Js5ConfigGroup` uses for
/// DBTABLETYPE; see the `config-type-group-file-split` notes). Returns `None` when
/// the table file is absent from the pack so the arity resolver degrades to a hard
/// port error rather than a panic. The config index is decoded once and borrowed by
/// the returned closure (mirrors [`cache_source`]).
pub fn dbtable_cache_source<'a>(
    cache: &'a crate::cache::FlatCache,
    config_index: &'a crate::js5::ArchiveIndex,
) -> impl Fn(u32) -> Result<Option<DbTableEntry>> + 'a {
    move |table_id: u32| {
        let files = cache.group_files_with_index(
            config_index,
            crate::constants::ARCHIVE_CONFIG,
            crate::constants::CONFIG_GROUP_DBTABLE,
        )?;
        match files.get(&table_id) {
            Some(bytes) => crate::config::parse_dbtable(table_id, bytes)
                .map(Some)
                .with_context(|| format!("parse donor dbtable {table_id}")),
            None => Ok(None),
        }
    }
}

/// The pinned proc allocator: the oracle's free-id assignment (`RENDER_HELPER_REMAP`).
fn ritual_allocator() -> ProcAllocator {
    let mut remap = HashMap::new();
    for &(old, new) in RENDER_HELPER_REMAP {
        remap.insert(old, new);
    }
    ProcAllocator::with_remap(remap)
}

/// Decode one 948 clientscript group to [`Cs2Ir`], lifting the ritual db-field
/// constants through the 948 packing (recognising only the `RITUAL_DB_FIELDS`).
fn decode_ritual_ir(
    source: &ScriptSource<'_>,
    group_id: i32,
    descriptor_948: &BuildDescriptor,
    field_set: &std::collections::HashSet<i32>,
) -> Result<Cs2Ir> {
    let compiled = source(group_id)
        .with_context(|| format!("decode donor (948) clientscript group {group_id}"))?;
    let db_decode = |v: i32| -> Option<DbField> {
        if field_set.contains(&v) {
            Some(descriptor_948.decode_db_field(v))
        } else {
            None
        }
    };
    Ok(Cs2Ir::from_compiled(&compiled, &db_decode))
}

/// The routine 948→910 rewrites every faithful listing gets, in the Python order:
/// in-place length-preserving (enum, db-field repack, db_find arity) first, then
/// the fused `sub`/unmapped/tostring rebuild. `arity` resolves each `db_getfield`
/// column's tuple length from the live donor dbtable schema (see [`ColumnArity`]).
fn apply_common_rewrites(
    _sid: i32,
    ir: &mut Cs2Ir,
    _target: &BuildDescriptor,
    arity: &ColumnArity<'_>,
) -> Result<()> {
    // enum → _enum (in place).
    lower::enum_rename(ir);
    // db-field repack happens structurally at encode (the IR carries DbFieldConst).
    // db_find arity (in place, zero-shift).
    lower::dbfind_drop_tuple(ir)?;
    // db_getfield single-element read → whole-tuple read + element select
    // (length-changing, renumbered; only fires on `tuple>0` reads). The arity comes
    // straight from the dbtable schema, so any multi-element column auto-resolves and
    // an unresolvable one is a hard port error.
    lower::dbfield_select_element(ir, &|table, column| arity.resolve(table, column))?;
    // Fused sub/unmapped/tostring rebuild (renumbered).
    lower::common_rebuild(ir)?;
    Ok(())
}

/// Render the IR to the reversible `@cs2` asm body (header + instruction lines),
/// resolving db-field packing + call ids through the target descriptor/allocator.
/// This is the exact `script_to_asm` codepath, so the lines match byte-for-byte.
fn render_asm(ir: &Cs2Ir, target: &BuildDescriptor, alloc: &ProcAllocator) -> Result<String> {
    let compiled = ir.to_compiled(&|field| target.encode_db_field(field), &|identity| {
        Ok(alloc.resolve(identity))
    })?;
    Ok(script_to_asm(&compiled))
}

/// Build an asm body from a header and pre-formatted `// @cs2` lines (for stubs).
fn asm_from_header_and_lines(header: &Header, lines: &[String]) -> String {
    let mut out = format!(
        "// @cs2 locals int={} obj={} long={}\n// @cs2 args int={} obj={} long={}\n",
        header.local_int,
        header.local_obj,
        header.local_long,
        header.arg_int,
        header.arg_obj,
        header.arg_long,
    );
    for line in lines {
        out.push_str(line);
        out.push('\n');
    }
    out
}

// ── Header comment strings (verbatim from the Python) ────────────────────────

fn faithful_header(source_build: u32, sid: i32) -> String {
    format!(
        "// ritual-pedestal-{source_build}: {source_build} donor script {sid} re-emitted from its reversible transpile \
         for the \"Ritual selection\" interface (1224) recipe list/detail (modern-only id; routine \
         {source_build}->910 compatibility rewrites)."
    )
}

fn helper_header(source_build: u32, old_id: i32, new_id: i32) -> String {
    format!(
        "// ritual-pedestal-{source_build}: {source_build} donor render helper script {old_id} re-emitted at FREE 910 id \
         {new_id} (proc-id COLLISION remap — donor {old_id} and 910-base {old_id} are different \
         procs; see src/port/ritual.rs RENDER_HELPER_REMAP). routine \
         {source_build}->910 rewrites applied; internal gosubs remapped."
    )
}

fn stylesheet_stub_header(source_build: u32, old_id: i32, new_id: i32) -> String {
    format!(
        "// ritual-pedestal-{source_build}: {source_build} donor STYLESHEET helper script {old_id} spliced as a \
         signature-matching no-op STUB at FREE 910 id {new_id}. The stylesheet system \
         (cc_setstylesheet opcode + db table 132 / field 540672) is modern-only — on 910 the table is \
         absent (db_getfield NPEs 'columnTypes is null'). Components keep their cache-default \
         bounds/fonts. See build-ritual-scripts.py STYLESHEET_STUB_OLD_IDS."
    )
}

fn colour_helper_header(source_build: u32, old_id: i32, new_id: i32) -> String {
    format!(
        "// ritual-pedestal-{source_build}: {source_build} donor stylesheet TEXT helper script {old_id} spliced at FREE \
         910 id {new_id} as the donor's CONSTANT text defaults (font {RITUAL_TEXT_FONT} + colour \
         {RITUAL_TEXT_COLOUR}=0x{RITUAL_TEXT_COLOUR:06X}, dbrow 344/2100 `text_body_default`), \
         replacing the absent dbtable-132 lookup. The varbit-22875 live re-skin callback is retained."
    )
}

fn runeday_stub_header(source_build: u32, old_id: i32, new_id: i32) -> String {
    format!(
        "// ritual-pedestal-{source_build}: {source_build} donor Runeday/seasonal-bonus helper script {old_id} spliced as \
         a `return 0` STUB at FREE 910 id {new_id} (its 910-base namesake is an unrelated TIMER proc \
         — a SAME-ARITY collision that mis-ran and crashed 17812). The donor body reads a 948-only db \
         table (77, Runeday events; absent from 910) and only adds a cosmetic +20% soul-rate to the \
         Output panel. See build-ritual-scripts.py RUNEDAY_STUB_OLD_IDS."
    )
}

// ── Surgical rewrites + stubs (filled in next) ───────────────────────────────

/// The three composite-opcode blockers, neutralised zero-shift (17785/17523/17804).
fn apply_surgical_rewrites(sid: i32, ir: &mut Cs2Ir) -> Result<()> {
    match sid {
        17523 => surgical_17523(ir),
        17804 => surgical_17804(ir),
        _ => Ok(()),
    }
}

/// The stylesheet no-op stub body: returns the donor's int-return arity as the
/// "absent" sentinel (-1 then 0s).
fn build_stylesheet_stub(ir: &Cs2Ir) -> Vec<String> {
    let n = return_int_count(ir);
    let mut body = Vec::new();
    for k in 0..n {
        body.push(format!(
            "// @cs2 push_constant_string int:{}",
            if k == 0 { -1 } else { 0 }
        ));
    }
    body.push("// @cs2 return 0".to_string());
    body
}

/// The colour stub listings (10643/10644) — the donor's constant text defaults.
fn colour_stub_listing(old_id: i32) -> Option<Vec<String>> {
    match old_id {
        10644 => Some(vec![
            format!("// @cs2 push_constant_string int:{RITUAL_TEXT_FONT}"),
            "// @cs2 cc_settextfont 0".to_string(),
            "// @cs2 push_constant_string int:1".to_string(),
            "// @cs2 cc_settextshadow 0".to_string(),
            "// @cs2 push_int_local 1".to_string(),
            "// @cs2 push_constant_string int:1".to_string(),
            "// @cs2 branch_equals 8".to_string(),
            "// @cs2 branch 10".to_string(),
            format!("// @cs2 push_constant_string int:{RITUAL_TEXT_COLOUR}"),
            "// @cs2 cc_setcolour 0".to_string(),
            "// @cs2 push_int_local 2".to_string(),
            "// @cs2 push_constant_string int:1".to_string(),
            "// @cs2 branch_equals 14".to_string(),
            "// @cs2 branch 18".to_string(),
            "// @cs2 push_constant_string int:0".to_string(),
            "// @cs2 push_constant_string int:1".to_string(),
            "// @cs2 push_constant_string int:0".to_string(),
            "// @cs2 cc_settextalign 0".to_string(),
            // Preserve 949's live skin update callback. The two component identity
            // sentinels are filled by the hook runtime; current skin is stored in
            // both old/resolved slots because this compatibility helper resolves
            // the absent table-132 row to constant defaults.
            "// @cs2 push_constant_string int:20827".to_string(),
            "// @cs2 push_constant_string int:-2147483645".to_string(),
            "// @cs2 push_constant_string int:-2147483643".to_string(),
            "// @cs2 push_int_local 0".to_string(),
            "// @cs2 push_varbit 22875".to_string(),
            "// @cs2 push_varbit 22875".to_string(),
            "// @cs2 push_int_local 1".to_string(),
            "// @cs2 push_int_local 2".to_string(),
            "// @cs2 push_constant_string int:3814".to_string(),
            "// @cs2 push_constant_string int:1".to_string(),
            "// @cs2 push_constant_string str:\"iiiiiiiY\"".to_string(),
            "// @cs2 cc_setonvartransmit 0".to_string(),
            "// @cs2 return 0".to_string(),
        ]),
        10643 => Some(vec![
            format!("// @cs2 push_constant_string int:{RITUAL_TEXT_FONT}"),
            "// @cs2 cc_settextfont 0".to_string(),
            format!("// @cs2 push_constant_string int:{RITUAL_TEXT_COLOUR}"),
            "// @cs2 cc_setcolour 0".to_string(),
            // Resolve the two interface_skin rows used by ritual without importing
            // modern dbtable 132: dropdown row 4487 -> style 114; radio_default row
            // 7570 -> style 170.
            "// @cs2 push_int_local 0".to_string(),
            "// @cs2 push_constant_string int:7570".to_string(),
            "// @cs2 branch_equals 9".to_string(),
            format!("// @cs2 push_constant_string int:{RITUAL_DROPDOWN_STYLESHEET}"),
            "// @cs2 branch 10".to_string(),
            "// @cs2 push_constant_string int:170".to_string(),
            "// @cs2 cc_setstylesheet 0".to_string(),
            "// @cs2 push_constant_string int:20826".to_string(),
            "// @cs2 push_constant_string int:-2147483645".to_string(),
            "// @cs2 push_constant_string int:-2147483643".to_string(),
            "// @cs2 push_int_local 0".to_string(),
            "// @cs2 push_varbit 22875".to_string(),
            "// @cs2 push_varbit 22875".to_string(),
            "// @cs2 push_constant_string int:3814".to_string(),
            "// @cs2 push_constant_string int:1".to_string(),
            "// @cs2 push_constant_string str:\"iiiiiY\"".to_string(),
            "// @cs2 cc_setonvartransmit 0".to_string(),
            "// @cs2 return 0".to_string(),
        ]),
        _ => None,
    }
}

/// How many ints the donor body leaves on the stack at its first `return` (the
/// int-push run immediately preceding it). Mirrors `_return_int_count`.
fn return_int_count(ir: &Cs2Ir) -> usize {
    let Some(first_ret) = ir.code.iter().position(|i| i.op == "return") else {
        return 0;
    };
    let mut count = 0;
    let mut j = first_ret as isize - 1;
    while j >= 0 {
        let insn = &ir.code[j as usize];
        if insn.op == "push_constant_string"
            && matches!(
                insn.operand,
                Operand::TypedIntConst(_) | Operand::DbFieldConst(_)
            )
        {
            count += 1;
            j -= 1;
        } else {
            break;
        }
    }
    count
}

// Surgical-edit bodies (17785/17523/17804) are implemented in `surgical.rs`-style
// functions below.
include!("ritual_surgical.rs");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DbTableColumn, DbTableEntry};

    /// A real `DbTableEntry` round-tripped through the byte encoder + `parse_dbtable`
    /// (so the arity comes from the actual schema reader, not a hand-built struct):
    /// one column of the given tuple types, no defaults.
    fn schema_table(id: u32, column: u8, tuple_types: Vec<u16>) -> DbTableEntry {
        let entry = DbTableEntry {
            id,
            columns: vec![DbTableColumn {
                column,
                tuple_types,
                defaults: Vec::new(),
            }],
        };
        let bytes =
            crate::config_transcode::encode_dbtable_schema(&entry).expect("encode dbtable schema");
        crate::config::parse_dbtable(id, &bytes).expect("parse dbtable schema")
    }

    /// A multi-element column's arity is taken straight from the dbtable schema with
    /// NO entry in any hand-maintained pin — including a column wider than the two
    /// historically-pinned ritual columns — and an absent table stays a hard error in
    /// the element-select pass (a db-read mistranslation fails at PORT time).
    #[test]
    fn column_arity_resolves_from_schema_without_a_pin() -> Result<()> {
        // A 4-tuple column on a table that appears in NO pin (proves auto-resolution
        // beyond the 2 known ritual columns), plus the pinned 235/3 as a sanity peg.
        let tables = |table: u32| {
            Ok(match table {
                7777 => Some(schema_table(7777, 2, vec![33, 0, 0, 0])), // (obj,int,int,int) → 4
                235 => Some(schema_table(235, 3, vec![33, 0, 0])),      // (obj,int,int)     → 3
                _ => None,                                              // every other table absent
            })
        };
        let arity = ColumnArity::new(&tables);
        assert_eq!(arity.resolve(7777, 2), Some(4), "schema-derived 4-tuple");
        assert_eq!(arity.resolve(235, 3), Some(3), "schema-derived 3-tuple");
        assert_eq!(arity.resolve(7777, 9), None, "absent column → None");
        assert_eq!(arity.resolve(99_999, 0), None, "absent table → None");

        // The resolver actually drives the lowering: a `tuple>0` read of the 4-tuple
        // column lowers correctly (keep element 2 of 4: discard 1 above, save, discard
        // 2 below, restore) — proving a NEW multi-element column needs no manual pin.
        use crate::port::ir::cs2::{DbField, Header, Insn, Operand};
        let mut ir = Cs2Ir {
            name: None,
            header: Header::default(),
            code: vec![
                Insn {
                    op: "push_constant_string".into(),
                    operand: Operand::DbFieldConst(DbField {
                        table: 7777,
                        column: 2,
                        tuple: 3, // 1-based tuple bits → element 2
                    }),
                },
                Insn {
                    op: "push_int_local".into(),
                    operand: Operand::LocalRef(0),
                },
                Insn::bare("db_getfield"),
                Insn::bare("return"),
            ],
        };
        lower::dbfield_select_element(&mut ir, &|t, c| arity.resolve(t, c))?;
        // bare-column read, then: discard elem3 (above), save elem2, discard elem0/elem1
        // (below), restore elem2.
        assert!(matches!(
            &ir.code[0].operand,
            Operand::DbFieldConst(f) if f.tuple == 0 && f.column == 2
        ));
        assert_eq!(ir.code[2].op, "db_getfield");
        assert_eq!(ir.code[3].op, "pop_int_discard"); // elem3
        assert_eq!(ir.code[4].op, "pop_int_local"); // save elem2
        assert_eq!(ir.code[5].op, "pop_int_discard"); // elem1
        assert_eq!(ir.code[6].op, "pop_int_discard"); // elem0
        assert_eq!(ir.code[7].op, "push_int_local"); // restore elem2
        assert_eq!(ir.code[8].op, "return");

        // An unresolvable column (absent table) is a HARD ERROR, not a silent guess.
        let mut bad = Cs2Ir {
            name: None,
            header: Header::default(),
            code: vec![
                Insn {
                    op: "push_constant_string".into(),
                    operand: Operand::DbFieldConst(DbField {
                        table: 99_999,
                        column: 0,
                        tuple: 1,
                    }),
                },
                Insn {
                    op: "push_int_local".into(),
                    operand: Operand::LocalRef(0),
                },
                Insn::bare("db_getfield"),
            ],
        };
        assert!(
            lower::dbfield_select_element(&mut bad, &|t, c| arity.resolve(t, c)).is_err(),
            "a tuple>0 read of a column with no schema arity must error at port time"
        );
        Ok(())
    }

    #[test]
    fn ritual_db_field_set_repacks_to_shift() {
        let d948 = BuildDescriptor::load(
            &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data"),
            948,
        )
        .unwrap();
        let d910 = BuildDescriptor::load(
            &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data"),
            910,
        )
        .unwrap();
        for &v in RITUAL_DB_FIELDS {
            let f = d948.decode_db_field(v);
            assert_eq!(d910.encode_db_field(&f), v >> 4);
        }
    }
}
