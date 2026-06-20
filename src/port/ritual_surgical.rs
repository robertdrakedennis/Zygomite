// Surgical composite-opcode neutralisations for the ritual port (17785/17523/
// 17804). Included into `ritual.rs` (shares its imports + module scope). Each
// reproduces the corresponding branch of `build-ritual-scripts.py::
// apply_surgical_rewrites` (and `_fix_17785_focus_id_overreturn`) as a typed
// IR transform.

/// Whether `insn` is `push_constant_string` carrying the typed int `n`.
fn is_int_const(insn: &Insn, n: i32) -> bool {
    insn.op == "push_constant_string" && matches!(insn.operand, Operand::TypedIntConst(v) if v == n)
}

/// Whether `insn` is `push_constant_string str:"<s>"`.
fn is_str_const(insn: &Insn, s: &str) -> bool {
    insn.op == "push_constant_string" && matches!(&insn.operand, Operand::StrConst(v) if v == s)
}

/// Whether `insn` is `push_int_local <slot>`.
fn is_push_int_local(insn: &Insn, slot: i32) -> bool {
    insn.op == "push_int_local" && matches!(insn.operand, Operand::LocalRef(v) if v == slot)
}

/// 17785 — drop the per-row `cc_setonbuttonclick` (948-only). The focus-id
/// OVER-RETURN fix the Python carried (`_fix_17785_focus_id_overreturn`) is GONE:
/// it patched the CALLER to discard the two extra tuple ints that 17503 returned
/// when 17503 was mis-ported to a whole-tuple read. Now [`lower::dbfield_select_element`]
/// fixes 17503 at the READER (it returns exactly the focus id, as in 948), so the
/// caller is the faithful routine port — no over-return to undo. Mirrors only the
/// `cc_setonbuttonclick` half of the `sid == 17785` branch.
fn surgical_17785(ir: &mut Cs2Ir) -> Result<()> {
    // Neutralise the 5-instruction cc_setonbuttonclick callback block
    //     zero-shift to a stack-neutral no-op (push 0 / pop / push 0 / pop /
    //     branch-to-next), preserving the instruction count.
    let hits: Vec<usize> = ir
        .code
        .iter()
        .enumerate()
        .filter(|(_, l)| l.op == "cc_setonbuttonclick")
        .map(|(i, _)| i)
        .collect();
    if hits.len() != 1 {
        bail!(
            "script 17785: expected exactly one cc_setonbuttonclick, found {}",
            hits.len()
        );
    }
    let k = hits[0];
    if k < 4 {
        bail!("script 17785: cc_setonbuttonclick too early to carry its callback block");
    }
    // Expected shape (k-4 .. k):
    //   push int:17792; push_int_local 11; push_int_local 8; push str:"ii";
    //   cc_setonbuttonclick
    let shape_ok = is_int_const(&ir.code[k - 4], 17792)
        && is_push_int_local(&ir.code[k - 3], 11)
        && is_push_int_local(&ir.code[k - 2], 8)
        && is_str_const(&ir.code[k - 1], "ii")
        && ir.code[k].op == "cc_setonbuttonclick";
    if !shape_ok {
        bail!("script 17785: cc_setonbuttonclick block shape changed");
    }
    ir.code[k - 4] = Insn {
        op: "push_constant_string".into(),
        operand: Operand::TypedIntConst(0),
    };
    ir.code[k - 3] = Insn::bare("pop_int_discard");
    ir.code[k - 2] = Insn {
        op: "push_constant_string".into(),
        operand: Operand::TypedIntConst(0),
    };
    ir.code[k - 1] = Insn::bare("pop_int_discard");
    ir.code[k] = Insn {
        op: "branch".into(),
        operand: Operand::Jump((k + 1) as i32),
    };
    Ok(())
}

/// 17523 — show-locked bypass (list every ritual when varbit 53836 == 1). Mirrors
/// the `sid == 17523` branch. Inserts a 5-instruction bypass after the `recipe ==
/// -1` guard (instr 0..5), renumbering every later target by +5, then resolves the
/// bypass's own synthetic `branch_not` to the post-renumber gate position.
fn surgical_17523(ir: &mut Cs2Ir) -> Result<()> {
    const GUARD_END: usize = 6;
    const BYPASS: usize = 5;
    // Validate the recipe==-1 guard shape (instr 0..5).
    if ir.code.len() < GUARD_END {
        bail!("script 17523: too short to carry the recipe==-1 guard");
    }
    let guard_ok = is_push_int_local(&ir.code[0], 0)
        && is_int_const(&ir.code[1], -1)
        && ir.code[2].op == "branch_equals"
        && matches!(ir.code[2].operand, Operand::Jump(4))
        && ir.code[3].op == "branch"
        && matches!(ir.code[3].operand, Operand::Jump(6))
        && is_int_const(&ir.code[4], 0)
        && ir.code[5].op == "return";
    if !guard_ok {
        bail!("script 17523: unexpected recipe==-1 guard shape");
    }

    // Rebuild with the bypass spliced at GUARD_END. We track the old→new map
    // ourselves (mirroring the Python) so the synthetic branch can be resolved
    // after renumber. The bypass's `branch_not` target is a placeholder
    // (i32::MIN) excluded from renumbering, resolved at the end.
    const PLACEHOLDER: i32 = i32::MIN;
    let mut rebuilt: Vec<Insn> = Vec::new();
    let mut old_to_new: Vec<usize> = Vec::new();
    let mut gate_pos: Option<usize> = None;
    for (i, insn) in ir.code.iter().enumerate() {
        old_to_new.push(rebuilt.len());
        if i == GUARD_END {
            gate_pos = Some(rebuilt.len() + BYPASS);
            rebuilt.push(Insn {
                op: "push_varbit".into(),
                operand: Operand::VarBitRef(crate::script::VarBitRef {
                    id: 53836,
                    transmog: false,
                }),
            });
            rebuilt.push(Insn {
                op: "push_constant_string".into(),
                operand: Operand::TypedIntConst(1),
            });
            rebuilt.push(Insn {
                op: "branch_not".into(),
                operand: Operand::Jump(PLACEHOLDER),
            });
            rebuilt.push(Insn {
                op: "push_constant_string".into(),
                operand: Operand::TypedIntConst(1),
            });
            rebuilt.push(Insn::bare("return"));
        }
        rebuilt.push(insn.clone());
    }
    old_to_new.push(rebuilt.len()); // one-past-end sentinel.
    let gate_pos = gate_pos.context("script 17523: guard end not reached")? as i32;

    // Renumber every REAL target (skip our placeholder).
    renumber_skipping_placeholder(&mut rebuilt, &old_to_new, PLACEHOLDER);

    // Resolve the bypass placeholder to the (now-stable) gate position.
    for insn in &mut rebuilt {
        if insn.op == "branch_not" && matches!(insn.operand, Operand::Jump(PLACEHOLDER)) {
            insn.operand = Operand::Jump(gate_pos);
        }
    }
    ir.code = rebuilt;
    Ok(())
}

/// Renumber all `Jump`/switch targets through `old_to_new`, except a target equal
/// to `placeholder` (left for post-renumber resolution).
fn renumber_skipping_placeholder(code: &mut [Insn], old_to_new: &[usize], placeholder: i32) {
    // Temporarily neutralise placeholder jumps so the generic remap skips them by
    // range, then restore. Simpler: do the remap manually here.
    let map = |t: i32| -> i32 {
        if t == placeholder {
            t
        } else if t >= 0 && (t as usize) < old_to_new.len() {
            old_to_new[t as usize] as i32
        } else {
            t
        }
    };
    for insn in code.iter_mut() {
        // Renumber all jump families incl. long_branch_* (see renumber.rs::remap_targets
        // — the layer is the sole producer and emits the correct renumbering).
        match &mut insn.operand {
            Operand::Jump(t) => *t = map(*t),
            Operand::Switch(cases) => {
                for case in cases.iter_mut() {
                    case.target = map(case.target);
                }
            }
            _ => {}
        }
    }
    let _ = renumber_with_map; // keep the import used in the non-placeholder path.
}

/// 17804 — the multi-focus radiogroup branch (UN-STUBBED 2026-06-20). The 910
/// client gained the `cc_radiogroup_*` opcode family (component type 22 +
/// `cc_radiogroup_addoption` / `cc_radiogroup_setoptionselected`; see
/// reclass-data/docs/binary/cs2-ops/cc_if_radiogroup.md), so the real ops are now
/// registered 910 opcodes that survive the routine port untouched — the encoder
/// resolves them by name to the new 910 ids exactly like any other op. This is no
/// longer a surgical rewrite; the function is retained only as a STRUCTURAL GUARD
/// that asserts the donor still decodes the expected radiogroup op shape (1 addoption
/// + 2 setoptionselected), so a future donor-decode change is caught at port time.
/// Takes `&Cs2Ir` (read-only) — unlike 17785/17523 it performs no rewrite.
fn surgical_17804(ir: &Cs2Ir) -> Result<()> {
    let add = ir
        .code
        .iter()
        .filter(|l| l.op == "cc_radiogroup_addoption")
        .count();
    let sel = ir
        .code
        .iter()
        .filter(|l| l.op == "cc_radiogroup_setoptionselected")
        .count();
    if add != 1 || sel != 2 {
        bail!("script 17804: radiogroup op count changed (add={add}, sel={sel})");
    }
    // No rewrite: the radiogroup ops are emitted as real 910 ops by the encoder.
    Ok(())
}
