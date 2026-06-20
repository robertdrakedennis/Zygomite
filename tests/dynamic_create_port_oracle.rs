//! Port-layer oracle for the Tier-1 dynamic-create opcode family (the `createchild`
//! family: `cc_createchild` / `if_createchild` / `if_createnested` / `ui_getdynid` /
//! `ui_getcategory` / `if_getnextcategorysubid` / `cc_findbycategory` /
//! `cc_deleteallnested` / `if_deleteallnested`).
//!
//! These nine opcodes are now implemented in the 910 client (handlers in
//! `CcOps`/`IfOps`, dispatch regenerated) and registered in
//! `data/cs2/registry-910.json` at 910 ids **1432..1440**. The 910 client decodes
//! ClientScript where the *wire* opcode == the 910 id, but the donor 948 cache
//! scripts carry the **948** wire ids (e.g. `cc_createchild` = 2160). So a real 948
//! createchild script only runs on 910 after the port layer re-encodes it to the
//! 910 wire ids.
//!
//! This oracle proves that re-encoding end to end on **real** 948 cache scripts:
//! decode the donor script with the 948 opcode book → typed `Cs2Ir` → the port
//! layer's validating `encode_ir` against the 910 `BuildDescriptor` (this runs the
//! intrinsic opcode-availability + stack-balance checks *and* a byte-fidelity
//! re-decode) → then decode the produced 910 bytes back with the **910** book and
//! assert every family op is now carried at its 910 wire id (1432..1440), with its
//! name preserved.
//!
//! It is the durable proof that the name-keyed 948→910 opcode remap (the port
//! layer resolves each IR op by canonical NAME against the target book) "picks up"
//! the newly-registered opcodes — no per-op map edit was needed because the names
//! are identical in `opcodes-948.txt` and `registry-910.json`.
//!
//! The donor (948) scripts are decoded from the flat 948 cache (`cache/unpacked/948`);
//! the test SKIPS cleanly when that cache is absent, exactly like the other
//! cache-gated port oracles (`ritual_port_oracle.rs`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rs3_cache_rs::cache::FlatCache;
use rs3_cache_rs::constants::ARCHIVE_CLIENTSCRIPTS;
use rs3_cache_rs::port::book::BuildDescriptor;
use rs3_cache_rs::port::encode::{ProcAllocator, encode_ir};
use rs3_cache_rs::port::ir::cs2::Cs2Ir;
use rs3_cache_rs::port::lower;
use rs3_cache_rs::script::{CompiledScript, OpcodeBook, decode_script};

/// The nine Tier-1 dynamic-create opcodes and their **910** ids (the contiguous
/// 1432..1440 block freshly assigned in `registry-910.json`). The remap is
/// name-keyed, so this table is the *expected* output of the port re-encode.
const FAMILY_910_IDS: &[(&str, u16)] = &[
    ("cc_createchild", 1432),
    ("if_createchild", 1433),
    ("if_createnested", 1434),
    ("ui_getdynid", 1435),
    ("ui_getcategory", 1436),
    ("if_getnextcategorysubid", 1437),
    ("cc_findbycategory", 1438),
    ("cc_deleteallnested", 1439),
    ("if_deleteallnested", 1440),
];

/// Real 948 cache clientscript group ids that exercise the family with
/// **primitive** child types only (text/sprite/rect/layer/line/model — the Tier-1
/// scope) and whose every other opcode is 910-representable. Hand-picked from
/// `cache/rs3-cache/948-all/cs2/` and verified primitive-clean (no
/// list/combo/grid/panel/carousel/radiogroup/pagedlayer worker ops, no 948-only
/// ops like `platformtype`). Each comment names the family op(s) it covers.
const PRIMITIVE_CLEAN_SCRIPTS: &[i32] = &[
    20556, // ui_getcategory + ui_getdynid + if_createchild + cc_findbycategory (type 4 text)
    18084, // cc_createchild (type 0 layer) + cc_findbycategory (BP3 missions reward panel)
    10485, // cc_createchild — cc_add_child_text (type 4)
    10033, // cc_createchild — cc_add_child_rect (type 3)
    15937, // cc_createchild — cc_add_child_layer (type 0)
    15956, // cc_createchild — cc_add_child_background
    15940, // if_createchild — if_add_child_line (type 9)
    15938, // if_createchild — if_add_child_layer (type 0)
    15941, // if_createchild — if_add_child_model (type 6)
    7920,  // if_createnested
    15939, // if_createnested
    16681, // if_getnextcategorysubid
    4264,  // if_getnextcategorysubid
    10451, // cc_findbycategory (+ cc_create dense)
    19058, // cc_deleteallnested
    16671, // if_deleteallnested
    16679, // if_deleteallnested
];

/// A composite (Tier-2) script the port layer must REJECT: `10032` creates a
/// type-11 *panel* via `if_createnested` and drives it with the panel worker ops
/// `cc_panel_setisvertical` / `cc_setchildspacing`, neither of which 910 has. The
/// family op itself remaps fine, but the composite worker ops are correctly
/// unrepresentable — proving the Tier-1/Tier-2 boundary is enforced by the same
/// name-availability check.
const COMPOSITE_REJECTED_SCRIPT: i32 = 10032;

fn data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("data")
}

/// The flat 948 donor cache, or `None` (skip) when absent. Mirrors the resolution
/// in `ritual_port_oracle.rs`.
fn donor_948_cache() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("RS3_CACHE_DIR_948") {
        let p = PathBuf::from(path);
        return p.join("255").is_dir().then_some(p);
    }
    let default = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cache/unpacked/948");
    default.join("255").is_dir().then_some(default)
}

/// Decode a single-file clientscript group from a flat cache with `book` at `build`.
fn decode_group(
    cache: &FlatCache,
    index: &rs3_cache_rs::js5::ArchiveIndex,
    book: &OpcodeBook,
    build: u32,
    group_id: i32,
) -> CompiledScript {
    let gid = u32::try_from(group_id).expect("non-negative group id");
    let files = cache
        .group_files_with_index(index, ARCHIVE_CLIENTSCRIPTS, gid)
        .unwrap_or_else(|e| panic!("read clientscript group {group_id}: {e}"));
    let (_, bytes) = files
        .into_iter()
        .min_by_key(|(file, _)| *file)
        .unwrap_or_else(|| panic!("clientscript group {group_id} is empty"));
    decode_script(&bytes, book, build)
        .unwrap_or_else(|e| panic!("decode clientscript group {group_id} (build {build}): {e}"))
}

/// THE proof: every primitive-clean 948 createchild script ports cleanly to 910 and
/// the produced bytecode carries the family ops at their 910 wire ids (1432..1440).
#[test]
fn dynamic_create_family_reencodes_to_910_ids_on_real_948_scripts() {
    let Some(cache_dir) = donor_948_cache() else {
        eprintln!(
            "skipping dynamic-create port oracle: flat 948 cache absent (set RS3_CACHE_DIR_948)"
        );
        return;
    };

    let cache = FlatCache::open(&cache_dir).expect("open 948 cache");
    let index = cache
        .archive_index(ARCHIVE_CLIENTSCRIPTS)
        .expect("clientscripts index");
    let book_948 = OpcodeBook::load(&data_dir(), 948, 1).expect("948 opcode book");
    let book_910 = OpcodeBook::load(&data_dir(), 910, 0).expect("910 opcode book");
    let d910 = BuildDescriptor::load(&data_dir(), 910).expect("910 descriptor");
    let id_for: BTreeMap<&str, u16> = FAMILY_910_IDS.iter().copied().collect();

    // The aggregate set of family opcodes our chosen scripts collectively cover —
    // every one of the nine must be exercised by at least one script.
    let mut covered: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut total_family_sites = 0usize;

    for &sid in PRIMITIVE_CLEAN_SCRIPTS {
        // 1) decode the donor with the 948 book — the family op carries its 948 name.
        let donor = decode_group(&cache, &index, &book_948, 948, sid);

        // Sanity: the donor really carries a family op, AND its decoded wire id is the
        // 948 id (NOT already the 910 id) — so the remap below is doing real work, not
        // a no-op on an already-910 script.
        let donor_has_family_at_948_id = donor.code.iter().any(|i| {
            id_for.contains_key(i.command.as_str()) && i.opcode != id_for[i.command.as_str()]
        });
        assert!(
            donor_has_family_at_948_id,
            "script {sid}: expected a family op decoded at its 948 wire id (the remap must \
             actually change the id); none found",
        );

        // 2) lift to typed IR and apply the SAME routine 948→910 lowerings the real
        //    `cs2 port` drivers apply (`apply_common_rewrites`): `enum`→`_enum`,
        //    `db_find` arity, and the fused `sub`→`add` / unmapped-pop / `tostring`
        //    radix-drop rebuild. The createchild family carries NO lowering — it is
        //    representable as-is — so this proves the new opcodes compose with the
        //    standard rewrites rather than needing a bespoke path.
        let mut ir = Cs2Ir::from_compiled(&donor, &|_| None);
        lower::enum_rename(&mut ir);
        lower::dbfind_drop_tuple(&mut ir)
            .unwrap_or_else(|e| panic!("dbfind_drop_tuple on script {sid}: {e}"));
        lower::common_rebuild(&mut ir)
            .unwrap_or_else(|e| panic!("common_rebuild on script {sid}: {e}"));

        // 3) port through the validating encoder against the 910 descriptor. This
        //    runs opcode-availability + net-stack checks AND a byte-fidelity re-decode.
        let bytes = encode_ir(&ir, &d910, &ProcAllocator::identity()).unwrap_or_else(|e| {
            panic!(
                "port re-encode of primitive-clean 948 script {sid} to 910 FAILED \
                 (every op should be representable): {e}"
            )
        });

        // 4) decode the produced bytes with the 910 book: the family op must now carry
        //    its 910 wire id, and resolve to the same name. `encode_ir`→`decode_script`
        //    is 1:1 on instructions, so the LOWERED IR's indices align with the
        //    re-decoded code (the lowerings above may have renumbered vs the donor).
        let reencoded = decode_script(&bytes, &book_910, 910)
            .unwrap_or_else(|e| panic!("re-decode ported 910 bytes for script {sid}: {e}"));

        // Pair up family sites positionally against the lowered IR. `name` is resolved
        // to the `&'static str` family key (which outlives the per-script `ir`), so
        // `covered` can aggregate across scripts.
        for (pos, insn) in ir.code.iter().enumerate() {
            let Some(&(name, expected)) = FAMILY_910_IDS.iter().find(|(k, _)| *k == insn.op) else {
                continue;
            };
            let out = &reencoded.code[pos];
            assert_eq!(
                out.command, name,
                "script {sid} instr {pos}: family op name changed across the port \
                 (was {name}, re-decoded {})",
                out.command,
            );
            assert_eq!(
                out.opcode, expected,
                "script {sid} instr {pos}: `{name}` did NOT re-encode to its 910 wire id \
                 (got {}, expected {expected}) — the 948→910 opcode remap did not pick it up",
                out.opcode,
            );
            covered.insert(name);
            total_family_sites += 1;
        }
    }

    // Every one of the nine opcodes must have been exercised by the corpus.
    let all: std::collections::BTreeSet<&str> = id_for.keys().copied().collect();
    assert_eq!(
        covered,
        all,
        "the chosen 948 scripts did not collectively cover all nine createchild-family opcodes; \
         missing: {:?}",
        all.difference(&covered).collect::<Vec<_>>(),
    );
    eprintln!(
        "dynamic-create port oracle: {} family op site(s) across {} real 948 scripts \
         re-encoded to 910 ids 1432..1440 (all 9 opcodes covered)",
        total_family_sites,
        PRIMITIVE_CLEAN_SCRIPTS.len(),
    );
}

/// The boundary: a composite (Tier-2) createchild script is REJECTED by the same
/// validating encoder — its panel worker ops are unrepresentable on 910. This
/// confirms the port is honest about what it can run, and that the family op itself
/// is not what blocks it (the block is the composite worker op).
#[test]
fn composite_create_script_is_rejected_with_missing_op() {
    let Some(cache_dir) = donor_948_cache() else {
        eprintln!(
            "skipping dynamic-create composite-rejection oracle: flat 948 cache absent \
             (set RS3_CACHE_DIR_948)"
        );
        return;
    };
    let cache = FlatCache::open(&cache_dir).expect("open 948 cache");
    let index = cache
        .archive_index(ARCHIVE_CLIENTSCRIPTS)
        .expect("clientscripts index");
    let book_948 = OpcodeBook::load(&data_dir(), 948, 1).expect("948 opcode book");
    let d910 = BuildDescriptor::load(&data_dir(), 910).expect("910 descriptor");

    let donor = decode_group(&cache, &index, &book_948, 948, COMPOSITE_REJECTED_SCRIPT);
    // The family op (if_createnested) IS present and would remap fine on its own…
    assert!(
        donor.code.iter().any(|i| i.command == "if_createnested"),
        "expected {COMPOSITE_REJECTED_SCRIPT} to use if_createnested",
    );
    // …but the panel worker ops are 910 gaps, so the whole port must refuse.
    let ir = Cs2Ir::from_compiled(&donor, &|_| None);
    let err = encode_ir(&ir, &d910, &ProcAllocator::identity())
        .expect_err("composite panel script must be rejected on 910");
    let msg = err.to_string();
    assert!(
        msg.contains("cc_panel_setisvertical") || msg.contains("cc_setchildspacing"),
        "rejection should name the unrepresentable composite worker op, got: {msg}",
    );
}
