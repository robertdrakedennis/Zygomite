//! Named, opt-in IR→IR lowering passes (plan §6).
//!
//! Each pass is a typed transform over the [`Cs2Ir`] that bridges one 948→910
//! delta the target build cannot represent directly. They are declared once, as
//! book-level op-equivalences, and applied by name — the inversion of the old
//! blind text rewrites: a construct with no registered lowering fails loud at
//! encode time (plan §6) rather than crashing three frames into a render.
//!
//! The routine passes (plan §9 step 1):
//!  * [`sub_to_add`] — 910 has no `sub`; `a - N` (constant RHS) → `a + (-N)`
//!    zero-shift, `a - b` (variable RHS) → `a + (-1 * b)` (expands, renumbered);
//!  * [`tostring_drop_radix`] — 948's `tostring(v, radix)` → 910's `tostring(v)`;
//!    drop the redundant `push int:10` radix (shrinks, renumbered);
//!  * [`tostring_localised_long_neutralise`] — 948-only long→string localiser →
//!    drop int+long (stack-neutral `pop_int_discard; pop_long_discard`);
//!  * [`dbfind_drop_tuple`] — 948's `db_find(field,key,tuple)` → 910's
//!    `db_find(field,key)`; the dangling tuple-index push → a zero-shift branch;
//!  * [`enum_rename`] — bare `enum` → canonical `_enum`;
//!  * [`unmapped_pop1_neutralise`] — source-only single-int-pop component
//!    opcodes → stack-neutral `pop_int_discard`;
//!  * [`dbfield_repack`] — db-field constants re-pack through the target packing
//!    (handled structurally by the IR's [`crate::port::ir::cs2::Operand::DbFieldConst`]
//!    at encode; this records the pass for `represent`).
//!
//! The structural pass [`proc_alloc`] lives in [`crate::port::encode::cs2::ProcAllocator`].

pub mod interface;
pub mod renumber;

use crate::cache_bail as bail;
use crate::error::Result;
use crate::port::ir::cs2::{Cs2Ir, Insn, Operand};

use renumber::Rebuilder;

/// Source-only single-int-pop component opcodes for which the compatibility
/// client still has no handler. Keep this list restricted to genuine target
/// capability gaps: stylesheet, button-toggle, and check-state handlers now
/// have explicit 910 compatibility opcodes and must survive lowering.
pub const UNMAPPED_POP1_INT_OPS: &[&str] = &[];

/// `enum` → `_enum` (910 names the lookup `_enum`). Zero-shift, in place.
pub fn enum_rename(ir: &mut Cs2Ir) {
    for insn in &mut ir.code {
        if insn.op == "enum" {
            insn.op = "_enum".to_string();
        }
    }
}

/// 948 `db_getfield` SINGLE-ELEMENT read → 910 whole-tuple read + element select.
///
/// 948 and 910 encode the `db_getfield` field id differently AND differ in what
/// the opcode returns:
///  * 948: a field id of `table<<12 | col<<4 | tuple` where `tuple>0` selects ONE
///    tuple element (`elem = tuple-1`); `tuple==0` means "the whole tuple".
///    `db_getfield` pushes only the selected element(s).
///  * 910: a field id of `table<<8 | col` (no tuple bits); `db_getfield` ALWAYS
///    pushes the *whole* tuple — `elem0 … elemN-1`, with `elemN-1` on top (see
///    `client …/clientscript/DbOps.java::db_getfield`).
///
/// So a donor `tuple>0` read, naively re-packed to the bare 910 column, returns
/// the WHOLE tuple instead of the one wanted element — over-returning `N-1` extra
/// ints and corrupting the caller's stack. This pass restores the 948 contract on
/// 910: keep the bare-column read (it must read the whole tuple — 910 has no
/// selector), then immediately reduce the tuple to element `K = tuple-1` via the
/// pop sequence the client's stack order demands:
///   `pop_int_discard × (N-1-K)`   — discard elemK+1 … elemN-1 (above K)
///   if K>0: `pop_int_local S; pop_int_discard × K; push_int_local S`
///                                  — save elemK, discard elem0 … elemK-1, restore
/// (For K==0 the discards above already leave elem0 on top; no scratch needed.)
/// `S` is a fresh int local appended to the header (reused across all selects in a
/// script — each is consumed before the next runs).
///
/// `arity` maps `(table, column) → tuple length N`; a `tuple>0` read of a column
/// not in `arity` is a bug (the caller must pin every multi-element column it
/// touches). All ritual multi-element columns are int-typed, so every element
/// lives on the int stack — STRING elements are not handled (none occur).
///
/// `tuple==0` reads are left untouched: the bare-column repack already reads the
/// whole tuple, exactly as 948 did. Length-changing → renumbered.
pub fn dbfield_select_element(
    ir: &mut Cs2Ir,
    arity: &dyn Fn(u32, u32) -> Option<u32>,
) -> Result<()> {
    use crate::port::ir::cs2::DbField;

    // Does any select actually fire? (Avoid bumping the header / rebuilding when
    // there is nothing to do — keeps `tuple==0`-only scripts byte-identical.)
    let any_select = ir.code.iter().enumerate().any(|(i, insn)| {
        insn.op == "db_getfield" && matches!(field_two_before(&ir.code, i), Some(f) if f.tuple > 0)
    });
    if !any_select {
        return Ok(());
    }

    // A fresh int local for the K>0 save/restore. Allocate once; reused.
    let scratch = i32::from(ir.header.local_int);
    let mut scratch_used = false;

    let mut rb = Rebuilder::new();
    for (i, insn) in ir.code.iter().enumerate() {
        rb.begin();
        // Zero the tuple selector on the field-id push so it repacks to the bare
        // 910 column (the whole-tuple read).
        if let Operand::DbFieldConst(field) = &insn.operand
            && field.tuple > 0
        {
            rb.push(Insn {
                op: insn.op.clone(),
                operand: Operand::DbFieldConst(DbField {
                    table: field.table,
                    column: field.column,
                    tuple: 0,
                }),
            });
            continue;
        }
        rb.push(insn.clone());
        if insn.op != "db_getfield" {
            continue;
        }
        let Some(field) = field_two_before(&ir.code, i) else {
            continue;
        };
        if field.tuple == 0 {
            continue;
        }
        let n = arity(field.table, field.column).ok_or_else(|| {
            crate::error::CacheError::message(format!(
                "db_getfield single-element read of table {} column {} (tuple {}) has no pinned \
                 arity — cannot lower the element select",
                field.table, field.column, field.tuple
            ))
        })?;
        let k = field.tuple - 1; // 948 tuple bits are 1-based; element = tuple-1.
        if k >= n {
            bail!(
                "db_getfield element {} out of range for table {} column {} (arity {})",
                k,
                field.table,
                field.column,
                n
            );
        }
        // Discard the (N-1-K) elements above K (they sit on top).
        for _ in 0..(n - 1 - k) {
            rb.push(Insn::bare("pop_int_discard"));
        }
        if k > 0 {
            // Save elemK, discard the K elements below it, restore elemK.
            rb.push(Insn {
                op: "pop_int_local".to_string(),
                operand: Operand::LocalRef(scratch),
            });
            for _ in 0..k {
                rb.push(Insn::bare("pop_int_discard"));
            }
            rb.push(Insn {
                op: "push_int_local".to_string(),
                operand: Operand::LocalRef(scratch),
            });
            scratch_used = true;
        }
    }
    ir.code = rb.finish();
    if scratch_used {
        ir.header.local_int += 1;
    }
    Ok(())
}

/// The [`Operand::DbFieldConst`] of the instruction two before index `i` (the
/// `push field; push idx; db_getfield` shape), if present.
fn field_two_before(code: &[Insn], i: usize) -> Option<crate::port::ir::cs2::DbField> {
    let idx = i.checked_sub(2)?;
    match &code.get(idx)?.operand {
        Operand::DbFieldConst(f) => Some(*f),
        _ => None,
    }
}

/// Unsupported source-only single-int-pop opcodes → `pop_int_discard`.
/// Zero-shift, in place.
pub fn unmapped_pop1_neutralise(ir: &mut Cs2Ir) {
    for insn in &mut ir.code {
        if UNMAPPED_POP1_INT_OPS.contains(&insn.op.as_str()) {
            insn.op = "pop_int_discard".to_string();
            insn.operand = Operand::None;
        }
    }
}

/// 948-only `tostring_localised_long` → drop int + long (stack-neutral). The donor
/// sequence is `push str:"~"; push long:V; push int:1; tostring_localised_long`;
/// neutralising it to `pop_int_discard; pop_long_discard` leaves the separator
/// string as the degraded result (net effect `… string → string`). Replaces ONE
/// instruction with TWO → renumbered. Mirrors the Python `tostring_localised_long`
/// branch in `apply_common_rewrites`.
pub fn tostring_localised_long_neutralise(ir: &mut Cs2Ir) {
    let mut rb = Rebuilder::new();
    for insn in &ir.code {
        rb.begin();
        if insn.op == "tostring_localised_long" {
            rb.push(Insn::bare("pop_int_discard"));
            rb.push(Insn::bare("pop_long_discard"));
        } else {
            rb.push(insn.clone());
        }
    }
    ir.code = rb.finish();
}

/// The fused "common rewrites" rebuild pass: applies `sub`→`add`, the 948-only
/// single-int-pop neutralisations, `tostring_localised_long`, and `tostring`
/// radix-drop in ONE rebuild over a single old→new index map — byte-identical to
/// `build-ritual-scripts.py::apply_common_rewrites`'s rebuild loop (lines 491–546).
///
/// Fusing them (rather than running the individual passes in sequence) guarantees
/// the renumbering matches the Python exactly even where two triggers are adjacent.
/// The in-place, length-preserving rewrites (`enum`, db-field repack, `db_find`
/// arity) are applied by the caller BEFORE this, mirroring the Python order.
pub fn common_rebuild(ir: &mut Cs2Ir) -> Result<()> {
    let mut rb = Rebuilder::new();
    for (i, insn) in ir.code.iter().enumerate() {
        rb.begin();
        if insn.op == "sub" {
            // RHS is the just-emitted instruction (the original predecessor).
            let const_rhs = ir.code.get(i.wrapping_sub(1)).and_then(|p| {
                if i >= 1 {
                    typed_int_const_value(p)
                } else {
                    None
                }
            });
            if let Some(n) = const_rhs {
                rb.replace_last(Insn {
                    op: "push_constant_string".to_string(),
                    operand: Operand::TypedIntConst(n.wrapping_neg()),
                });
            } else {
                rb.push(Insn {
                    op: "push_constant_string".to_string(),
                    operand: Operand::TypedIntConst(-1),
                });
                rb.push(Insn::bare("multiply"));
            }
            // Both lowerings finish by replacing `sub` with `add`.
            rb.push(Insn::bare("add"));
        } else if UNMAPPED_POP1_INT_OPS.contains(&insn.op.as_str()) {
            rb.push(Insn::bare("pop_int_discard"));
        } else if insn.op == "tostring_localised_long" {
            rb.push(Insn::bare("pop_int_discard"));
            rb.push(Insn::bare("pop_long_discard"));
        } else if insn.op == "tostring" {
            match rb.last() {
                Some(prev) if is_typed_int_const(prev, 10) => {
                    rb.drop_prev_remap_current();
                    rb.push(insn.clone());
                }
                other => {
                    bail!(
                        "tostring not preceded by a `push int:10` radix: {:?}",
                        other.map(|p| p.op.clone())
                    );
                }
            }
        } else {
            rb.push(insn.clone());
        }
    }
    ir.code = rb.finish();
    Ok(())
}

/// `db_find` / `db_find_refine` arity: modern builds pop `(field, key, tuple)`;
/// 910 pops only `(field, key)`. The dangling tuple-index push
/// (`push_constant_string int:0`) immediately before either command becomes a
/// zero-shift `branch <find_index>` fall-through. Errors if a find command is not
/// preceded by the expected tuple selector.
pub fn dbfind_drop_tuple(ir: &mut Cs2Ir) -> Result<()> {
    let len = ir.code.len();
    for i in 0..len {
        if matches!(ir.code[i].op.as_str(), "db_find" | "db_find_refine") {
            let Some(prev) = i.checked_sub(1) else {
                bail!(
                    "{} at instr 0 has no tuple-index push to drop",
                    ir.code[i].op
                );
            };
            if !is_typed_int_const(&ir.code[prev], 0) {
                bail!(
                    "{} at instr {i} not preceded by a tuple-index `push int:0`: {:?}",
                    ir.code[i].op,
                    ir.code[prev].op,
                );
            }
            // Zero-shift: rewrite the push to a fall-through branch to the find.
            ir.code[prev] = Insn {
                op: "branch".to_string(),
                operand: Operand::Jump(i as i32),
            };
        }
    }
    Ok(())
}

/// `tostring` radix drop: 948's `tostring(value, radix)` → 910's `tostring(value)`
/// (assumes base 10). Every ritual call pushes `int:10` as the radix immediately
/// before; drop it. Removing one instruction shifts later targets → renumbered.
/// Mirrors the Python `tostring` branch. Errors if a `tostring` is not preceded by
/// the `int:10` radix push.
pub fn tostring_drop_radix(ir: &mut Cs2Ir) -> Result<()> {
    let mut rb = Rebuilder::new();
    for insn in &ir.code {
        rb.begin();
        if insn.op == "tostring" {
            match rb.last() {
                Some(prev) if is_typed_int_const(prev, 10) => {
                    rb.drop_prev_remap_current();
                    rb.push(insn.clone());
                }
                other => {
                    bail!(
                        "tostring not preceded by a `push int:10` radix: {:?}",
                        other.map(|p| p.op.clone())
                    );
                }
            }
        } else {
            rb.push(insn.clone());
        }
    }
    ir.code = rb.finish();
    Ok(())
}

/// `sub` → 910 (which has no `sub`). A constant RHS (`push int:N; sub`) becomes
/// `push int:-N; add` (zero-shift). A variable / computed RHS (`a - b`) expands to
/// `a + (-1 * b)` via `push int:-1; multiply; add` (+2 instructions → renumbered).
/// Mirrors the Python `sub` branch in `apply_common_rewrites`. Errors on a `sub`
/// form with no representable lowering.
pub fn sub_to_add(ir: &mut Cs2Ir) -> Result<()> {
    let mut rb = Rebuilder::new();
    for insn in &ir.code {
        rb.begin();
        if insn.op == "sub" {
            // Inspect the just-emitted instruction (the RHS operand source).
            let const_rhs = match rb.last() {
                Some(prev) => typed_int_const_value(prev),
                None => None,
            };
            if let Some(n) = const_rhs {
                // Constant RHS: negate the preceding push, sub → add (zero-shift).
                rb.replace_last(Insn {
                    op: "push_constant_string".to_string(),
                    operand: Operand::TypedIntConst(n.wrapping_neg()),
                });
            } else {
                // Variable / computed RHS: a - b → a + (-1 * b) (expands 1 → 3).
                rb.push(Insn {
                    op: "push_constant_string".to_string(),
                    operand: Operand::TypedIntConst(-1),
                });
                rb.push(Insn::bare("multiply"));
            }
            // Both lowerings finish by replacing `sub` with `add`.
            rb.push(Insn::bare("add"));
        } else {
            rb.push(insn.clone());
        }
    }
    ir.code = rb.finish();
    Ok(())
}

/// Whether `insn` is `push_constant_string` carrying the typed int constant `n`.
fn is_typed_int_const(insn: &Insn, n: i32) -> bool {
    typed_int_const_value(insn) == Some(n)
}

/// The typed-int value of a `push_constant_string int:N`, or `None`.
fn typed_int_const_value(insn: &Insn) -> Option<i32> {
    if insn.op != "push_constant_string" {
        return None;
    }
    match &insn.operand {
        Operand::TypedIntConst(v) => Some(*v),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::ir::cs2::Header;

    fn ir(code: Vec<Insn>) -> Cs2Ir {
        Cs2Ir {
            name: None,
            header: Header::default(),
            code,
        }
    }

    fn int_const(n: i32) -> Insn {
        Insn {
            op: "push_constant_string".into(),
            operand: Operand::TypedIntConst(n),
        }
    }

    #[test]
    fn enum_renames_in_place() {
        let mut x = ir(vec![Insn::bare("enum")]);
        enum_rename(&mut x);
        assert_eq!(x.code[0].op, "_enum");
    }

    #[test]
    fn supported_modern_ui_ops_survive_unmapped_neutralisation() {
        let mut x = ir(vec![
            Insn::bare("cc_setenabled"),
            Insn::bare("cc_setfeedbackmode"),
            Insn::bare("cc_setstylesheet"),
            Insn::bare("cc_button_setcantoggle"),
            Insn::bare("cc_button_settoggled"),
            Insn::bare("cc_check_set"),
        ]);
        unmapped_pop1_neutralise(&mut x);
        assert_eq!(
            x.code
                .iter()
                .map(|insn| insn.op.as_str())
                .collect::<Vec<_>>(),
            vec![
                "cc_setenabled",
                "cc_setfeedbackmode",
                "cc_setstylesheet",
                "cc_button_setcantoggle",
                "cc_button_settoggled",
                "cc_check_set",
            ]
        );
    }

    fn db_field_const(table: u32, column: u32, tuple: u32) -> Insn {
        use crate::port::ir::cs2::DbField;
        Insn {
            op: "push_constant_string".into(),
            operand: Operand::DbFieldConst(DbField {
                table,
                column,
                tuple,
            }),
        }
    }

    fn local(slot: i32) -> Insn {
        Insn {
            op: "push_int_local".into(),
            operand: Operand::LocalRef(slot),
        }
    }

    /// `tuple==0` (whole-tuple) reads are left byte-identical and the header is not
    /// bumped — the bare-column repack already matches 948.
    #[test]
    fn whole_tuple_read_is_untouched() -> Result<()> {
        let mut x = ir(vec![
            db_field_const(235, 5, 0), // (stat,int), whole tuple
            local(1),
            Insn::bare("db_getfield"),
            Insn::bare("return"),
        ]);
        let before = x.clone();
        dbfield_select_element(&mut x, &|_, _| Some(2))?;
        assert_eq!(x.code, before.code);
        assert_eq!(x.header.local_int, 0); // not bumped
        Ok(())
    }

    /// Keep element 0 of a 3-tuple (objId): discard the 2 elements above; no scratch.
    #[test]
    fn select_element_zero_discards_above_only() -> Result<()> {
        let mut x = ir(vec![
            db_field_const(235, 3, 1), // tuple bits 1 → element 0
            local(2),
            Insn::bare("db_getfield"),
            Insn::bare("return"),
        ]);
        dbfield_select_element(&mut x, &|t, c| (t == 235 && c == 3).then_some(3))?;
        // field const repacks to bare column (tuple zeroed).
        assert!(matches!(
            &x.code[0].operand,
            Operand::DbFieldConst(f) if f.tuple == 0 && f.column == 3
        ));
        // db_getfield then 2 discards (elem2, elem1), leaving elem0 on top.
        assert_eq!(x.code[2].op, "db_getfield");
        assert_eq!(x.code[3].op, "pop_int_discard");
        assert_eq!(x.code[4].op, "pop_int_discard");
        assert_eq!(x.code[5].op, "return");
        assert_eq!(x.header.local_int, 0); // K==0 needs no scratch
        Ok(())
    }

    /// Keep element 1 of a 3-tuple (qty): discard 1 above, save, discard 1 below,
    /// restore — uses a fresh scratch local (header bumped).
    #[test]
    fn select_element_one_uses_scratch_and_renumbers_branch() -> Result<()> {
        let mut x = ir(vec![
            db_field_const(235, 3, 2), // tuple bits 2 → element 1
            local(2),
            Insn::bare("db_getfield"),
            Insn {
                op: "branch".into(),
                operand: Operand::Jump(0), // a back-branch that must survive renumber
            },
        ]);
        x.header.local_int = 5; // existing locals 0..4 → scratch = slot 5
        dbfield_select_element(&mut x, &|_, _| Some(3))?;
        // [0 field][1 local][2 db_getfield][3 pop_discard][4 pop_local 5]
        // [5 pop_discard][6 push_local 5][7 branch->0]
        assert_eq!(x.code[2].op, "db_getfield");
        assert_eq!(x.code[3].op, "pop_int_discard"); // elem2 (above)
        assert_eq!(x.code[4].op, "pop_int_local");
        assert!(matches!(x.code[4].operand, Operand::LocalRef(5)));
        assert_eq!(x.code[5].op, "pop_int_discard"); // elem0 (below)
        assert_eq!(x.code[6].op, "push_int_local");
        assert_eq!(x.code[7].op, "branch");
        assert_eq!(x.code[7].operand, Operand::Jump(0)); // target 0 still valid
        assert_eq!(x.header.local_int, 6); // bumped once
        Ok(())
    }

    /// A `tuple>0` read of a column with no pinned arity is a hard error (no guess).
    #[test]
    fn select_element_without_arity_errors() {
        let mut x = ir(vec![
            db_field_const(999, 1, 2),
            local(0),
            Insn::bare("db_getfield"),
        ]);
        assert!(dbfield_select_element(&mut x, &|_, _| None).is_err());
    }

    #[test]
    fn sub_constant_rhs_is_zero_shift() -> Result<()> {
        // push int:5; sub → push int:-5; add. Length unchanged; later branch holds.
        let mut x = ir(vec![
            int_const(5),
            Insn::bare("sub"),
            Insn {
                op: "branch".into(),
                operand: Operand::Jump(2),
            },
        ]);
        sub_to_add(&mut x)?;
        assert_eq!(x.code.len(), 3);
        assert_eq!(x.code[0].operand, Operand::TypedIntConst(-5));
        assert_eq!(x.code[1].op, "add");
        // Branch target 2 unchanged (zero-shift).
        assert_eq!(x.code[2].operand, Operand::Jump(2));
        Ok(())
    }

    #[test]
    fn sub_variable_rhs_expands_and_renumbers_branch() -> Result<()> {
        // [0] push_int_local; [1] push_int_local; [2] sub; [3] branch 2 → after
        // expansion sub becomes 3 instrs at indices 2,3,4 and branch (now at 5)
        // retargets to instr 2.
        let mut x = ir(vec![
            Insn {
                op: "push_int_local".into(),
                operand: Operand::LocalRef(0),
            },
            Insn {
                op: "push_int_local".into(),
                operand: Operand::LocalRef(1),
            },
            Insn::bare("sub"),
            Insn {
                op: "branch".into(),
                operand: Operand::Jump(2),
            },
        ]);
        sub_to_add(&mut x)?;
        // 2 locals + (push -1, multiply, add) + branch = 6 instrs.
        assert_eq!(x.code.len(), 6);
        assert_eq!(x.code[2].operand, Operand::TypedIntConst(-1));
        assert_eq!(x.code[3].op, "multiply");
        assert_eq!(x.code[4].op, "add");
        // branch is now instr 5; its old target 2 maps to new index 2 (the start
        // of the expanded sub).
        assert_eq!(x.code[5].operand, Operand::Jump(2));
        Ok(())
    }

    #[test]
    fn tostring_drops_radix_and_renumbers() -> Result<()> {
        // [0] push value; [1] push int:10; [2] tostring; [3] branch 2 → after drop,
        // tostring is instr 1, branch (instr 2) retargets to 1.
        let mut x = ir(vec![
            Insn {
                op: "push_int_local".into(),
                operand: Operand::LocalRef(0),
            },
            int_const(10),
            Insn::bare("tostring"),
            Insn {
                op: "branch".into(),
                operand: Operand::Jump(2),
            },
        ]);
        tostring_drop_radix(&mut x)?;
        assert_eq!(x.code.len(), 3);
        assert_eq!(x.code[1].op, "tostring");
        assert_eq!(x.code[2].operand, Operand::Jump(1));
        Ok(())
    }

    #[test]
    fn dbfind_drops_tuple_push_zero_shift() -> Result<()> {
        let mut x = ir(vec![
            int_const(60163),
            Insn {
                op: "push_int_local".into(),
                operand: Operand::LocalRef(0),
            },
            int_const(0),
            Insn::bare("db_find"),
        ]);
        dbfind_drop_tuple(&mut x)?;
        assert_eq!(x.code.len(), 4);
        assert_eq!(x.code[2].op, "branch");
        assert_eq!(x.code[2].operand, Operand::Jump(3));
        Ok(())
    }

    #[test]
    fn tostring_localised_long_expands_to_two_discards() {
        let mut x = ir(vec![Insn::bare("tostring_localised_long")]);
        tostring_localised_long_neutralise(&mut x);
        assert_eq!(x.code.len(), 2);
        assert_eq!(x.code[0].op, "pop_int_discard");
        assert_eq!(x.code[1].op, "pop_long_discard");
    }
}
