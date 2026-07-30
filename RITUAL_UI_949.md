# Revision-949 ritual UI and CS2 VM audit

This audit answers two different questions that must not be collapsed into one
percentage:

| Surface | Measured coverage | What it proves |
| --- | ---: | --- |
| 949 script decoding | 20,901 / 20,901 scripts, 0 decode errors | The bytecode and operand stream can be decoded. |
| Reversible script editing | 20,127 / 20,901 scripts (96.30%) | These scripts transpile and reproduce their input bytes. |
| Opcode naming by occurrence | 1,419,117 / 1,420,032 instructions (99.9356%) | Almost every executed instruction has a stable mnemonic. |
| Ritual port slice naming | 112 / 112 used opcodes (100%) | The opcode vocabulary used by the current 122-script ritual source slice is named. |
| Native dispatch semantics | 189 / 2,281 direct handlers (8.29%) | Only this fraction of the 949 native dispatch slots has a direct semantic handler name in Ghidra. |

The useful answer is therefore: **the CS2 bytecode format is almost completely
catalogued, but the native behavior behind the full modern opcode surface is
not**. The narrower ritual UI slice is now implemented end to end: its opcode
vocabulary, imported script bundle, native composite state, exact 949 widget
sprites, stylesheet inheritance, rendering, input, callbacks, and server
handoff all run in the 910 compatibility client.

The deployed compatibility pack provides a second, stricter runtime measure:
14,514 / 14,514 scripts decode with zero failures and use 1,074 distinct
opcodes. It has zero unknown-opcode findings. Six known unassigned occurrences
remain across four opcode identities (`79`, `247`, `250`, and `393`) in scripts
1258, 2581, and 2582; none belongs to the ritual closure.

The machine-readable evidence ledger is
[`data/ritual-ui-949-evidence.json`](data/ritual-ui-949-evidence.json).

## Pinned provenance

- `reclass-data`: `a2afc4c6b9f7566f77d40b486572212e7d6cd7a3`
- `cs2-dumps`: `506df04a00af646be52874acf6516d6057977905`
- gamevals: revision 949, dated 2026-07-27
- cache: revision 949
- binary and updater export: 949-1
- Ghidra target: `/target/rs2client.949-1`
- Ghidra comparison program: `/reference/rs2client.948-5`

Do not apply the numeric ids in this document directly to revision 910. They
are source-revision provenance and must pass through the compatibility
registry.

## The interface archive is not the source of the drift

Revision-949 interface 1224 (`necro_ritual_recipe_selection`) contains 50
components and is 882 bytes. Its SHA-256 is:

```text
80f0da3a6c2baf6226c312e626609435092a5b875ca0e5a1a5f856e734c3788e
```

The committed 948 ritual patch at
`server/cache-patches/ritual-pedestal-948/interfaces/1224.dat` has the same
size and hash. The two files are byte-for-byte identical. The current fidelity
gap is therefore downstream of the static component archive: CS2 translation,
runtime widget state, layout, rendering, input, and event behavior.

The direct static dependencies of interface 1224 are:

- scripts: 29, 8420, 10496, 10642, 13968, 14111, 16387, 17784, 17786,
  17787, 17788, 17789, 17790
- graphics: 24449 (`rs3_icon_filter_3`), 30605
  (`ui_necromancy_ritual_candle_1`), 30606
  (`ui_necromancy_ritual_candle_2`), 30616
  (`ui_necromancy_ritual_glyphs`)
- fonts: 58 (`cinzel_18pt_bold`), 167 (`notosans_bold_12`)
- stylesheets: 1 (`background_default`), 96 (`button_default`), 125
  (`checkbox_default_left_aligned`)
- cursor: 46 (`cursor_use`)
- varplayer: 11112 (`necro_ritual_perm_1`)

Important components include the four scroll layers and scrollbars at
17/18, 24/25, 31/32, and 34/35; the filter layer at 39; the sort/filter
graphic at 47; and the locked filter checkbox at 49.

## Dependency closure

The dependency tool now resolves the packed modern script-cache key and treats
literal callback ids in `cc_seton*` and `if_seton*` argument blocks as script
edges. With those omissions fixed, the exact 949 run reports:

- 13 scripts directly attached to interface 1224
- 4,797 scripts in the shared transitive static closure
- 119 scripts missing from the 910 base pack
- 19 source-id collisions with different 910 signatures
- 0 unresolved script ids

The 4,797-script number is not a sensible import list. It includes shared UI
and platform helpers reached from the ritual roots. The audit isolated an
actionable 122-script source slice; the deployed compatibility bundle is a
minimized 113-script assembly set after proven base-helper reuse and lowering.
Script 17792, the per-recipe-row click callback formerly removed by the
surgical rewrite, is now restored.

Two latent skin-change callbacks remain deliberately absent:

- 10699: reapplies a component stylesheet after active skinset changes
- 10700: reapplies a component text style after active skinset changes

They are registered by 10643 and 10644 for source varbit 22875. The fixed 910
compatibility skin does not switch that source skinset at runtime.

The full data-reference closure is also recorded in the JSON ledger. It is an
upper bound because 4,797 shared scripts expose thousands of dynamic ids and
common platform references. A deployable ritual bundle should be derived from
the actionable slice and validated from runtime traces, not created by blindly
copying the full closure.

The closure can be reproduced with:

```sh
target/release/rs3-cache-rs \
  --cache-dir ../../cache/unpacked/949 \
  --data-dir data \
  --build 949 \
  --subbuild 1 \
  explain-interface 1224 \
  --raw-dat ../../cache/unpacked/949/3/1224.dat \
  --decode-build 949 \
  --transitive \
  --data-closure \
  --scripts-cache ../../cache/unpacked/949 \
  --scripts-build 949 \
  --base-pack-root ../../server/data/pack-910-base \
  --json
```

## Concrete 949 script drift

### Script 7909: style and enabled state

The 949 script resolves or inherits a stylesheet, applies it with
`cc_setstylesheet`, and then calls `cc_setenabled` before populating the list.
The old compatibility script 20824 discarded the enabled argument and omitted
the entire stylesheet prefix; the deployed bundle now preserves both.

The opcode formerly catalogued as `unk11174` is native opcode 565,
`cc_getstylesheet`. Its handler at `0x003a9c70` pushes the signed 16-bit
stylesheet id from the active component. The 949 opcode book now uses the
canonical name.

### Script 15961: scrollbar setup

The source script calls:

```text
cc_scrollbar_setvisible(1)
cc_scrollbar_setup(16, 16, 1)
```

Compatibility script 20825 was a `return` stub. It is now restored together
with both generated scrollbar operations and shared component state.

### Scripts 17785 and 17792: recipe-row clicks

Script 17785 registers 17792 through `cc_setonbuttonclick` for every runtime
recipe row. Script 17792 highlights the clicked row, walks dbtable 235 to
deselect the other rows, then invokes 17793 with the selected recipe. Both the
callback registration and callback body now run in the compatibility VM.

### Scripts 10643/10699 and 10644/10700: skin refresh

10643 applies a stylesheet and registers 10699 on varbit 22875
(`toplevel_v2_active_skinset`). 10644 applies font, shadow, colour, and
alignment from a text style and registers 10700. The callbacks refind their
captured component and reapply the style when the active skin changes.

## Native widget behavior recovered from the live 949 program

### List/dropdown

The 949 list implementation is not just a vector of labels:

- rows have text, id, and hidden/disabled/selected flags;
- selection changes enqueue `{entry id, state}` and honor the opcode's
  fire-events argument;
- rendering covers icons, hover and selected states, clipping, dropdown
  opening, a scrollbar, and animated scrolling;
- input tracks the first visible row, pixel scroll, inertia, press state, and
  dropdown state;
- disabling the component clears press/hover state and closes an open
  dropdown.

The compatibility client now captures entries and flags, selected state,
stylesheet chrome and typography, the collapsed header, a top-most full popup,
hover feedback, click selection, callback firing, sorting, clipping, and the
shared modern scrollbar setup/visibility state. Native inertia and the complete
feedback animation controller remain outside the ritual requirement.

### Radiogroup

The native radiogroup stores 0x40-byte option records, selected-count and
min/max constraints, layout columns and gaps, style-derived padding, a button
resource, a text style, per-option feedback state, and a selection-event
queue. Its layout uses the declared column count and derives cell sizes from
the component dimensions and row settings.

The compatibility renderer now uses the exact 949 style-170 sprite `32369`,
style-derived font/colour/button geometry, authored columns and spacing, and
native selection callbacks. The selected ritual input updates its dependent
output immediately. The full native feedback animation controller and every
general-purpose min/max edge case remain outside this ritual slice.

### Check/checkbox

The 949 constructor writes mode 4 into the check component at
`0x002243b9`; the component subobject starts at allocation +0x20, making the
field offset +0x1d4. The compatibility client incorrectly defaulted this field
to 0, which prevented `cc_check_set` from taking the native toggle path. The
default is now corrected to 4.

Native drawing advances a feedback-state controller, resolves the styled
control resource, places it according to the alignment mode, and renders the
label through a style-provided font/text resource. The compatibility client now
uses exact 949 sprite `15447`, inherited style-125 font/colour/alignment/size,
correct clipping, local toggle semantics, and callback/server handoff. It does
not attempt to reproduce every intermediate animation frame of the native
feedback controller.

### 948 to 949 stability

The core list, radiogroup, and check behavior is stable between the live 948-5
and 949-1 programs. Six relevant functions, including checkbox draw/input and
the scrollbar setup/visibility handlers, have exact instruction matches.
Other compared widget methods preserve the same offsets and formulas with only
minor compiler/decompiler differences. The previous 948 reverse engineering
is valid evidence for these widget families; the problem is that the current
port did not carry all of it through.

## Implemented compatibility behavior

The deployed ritual port now includes:

1. Twelve generated compatibility operations covering stylesheet lookup,
   enabled state, feedback mode, scrollbar visibility/setup, and modern button
   callbacks in both active-component and named-component forms.
2. A 113-script reversible assembly bundle with the row callback, filter
   callback, dropdown callback, radio/check callback, and dependency closure;
   batch assembly matches the pinned 949 bytecode oracle.
3. Native type-10 button, type-12 check, type-16 list/dropdown, and type-22
   radiogroup state, drawing, hit testing, callback dispatch, and scrollbar
   integration.
4. Static common-tail stylesheet retention and resolution during interface
   loading. Interface 1224's style-1 popup now inherits style 55 and resolves
   exact 949 sprite `15377`; dynamically styled checks resolve style 125.
5. Exact revision-949 widget sprites `15377`, `15447`, and `32369`, plus the
   ritual/list/button dependency sprites, all pinned as raw group patches with
   revision provenance.
6. Authored-hidden popup subtree ordering and restored scissor state before
   dropdown focus drawing, preventing both the filter-row bleed-through and
   the formerly clipped dropdown choices.
7. Harness validation for open/close, checked/unchecked, all dropdown choices,
   sort-driven row rebuild, recipe-row selection, radio selection, dependent
   output refresh, and IF_BUTTON handoff. The final run recorded zero CS2
   errors and zero trace drops.

This makes the revision-949 ritual selection flow behaviorally and visually
faithful for the recovered feature slice. It does **not** claim that all 2,281
native 949 dispatch slots have semantic names or that the compatibility client
implements every modern widget's full animation/feedback controller.
