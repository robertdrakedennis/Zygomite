//! Revision-949 `emotes2` (source interface 590) CS2 compatibility port.
//!
//! This is a bounded production-feature closure, not a primitive demo. It ports
//! the modern dropdown/type selector and overhead-emote DB grid while deliberately
//! reusing the stable 910 emote renderer (`7990`/`4716`/`4717`/`6254`/`6255`).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::error::{Context, Result};
use crate::packet::Packet;
use crate::port::book::BuildDescriptor;
use crate::port::encode::{self, ProcAllocator};
use crate::port::ir::cs2::{Cs2Ir, Insn, Operand};
use crate::port::lower;
use crate::port::ritual::{PortedScript, ScriptSource};
use crate::vars::VarDomain;

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdMapping {
    pub source949: i32,
    pub target910: i32,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InterfaceMapping {
    pub source949: i32,
    pub target910: i32,
    pub component_count: u16,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptMappings {
    pub ported_sources: Vec<i32>,
    pub mappings: Vec<IdMapping>,
    pub shared_mappings: Vec<IdMapping>,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VarpMapping {
    pub source949: u16,
    pub target910: u16,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VarbitMapping {
    pub source949: u16,
    pub target910: u16,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseMapping {
    pub table: IdMapping,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmotesCompatibility {
    pub schema: String,
    pub interface: InterfaceMapping,
    pub scripts: ScriptMappings,
    pub database: DatabaseMapping,
    pub varps: Vec<VarpMapping>,
    pub varbits: Vec<VarbitMapping>,
}

impl EmotesCompatibility {
    pub fn load(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join("emotes2-949-compatibility.json");
        let text =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let registry: Self =
            serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        if registry.schema != "alerion.emotes2-949-compatibility/v1" {
            crate::cache_bail!(
                "unsupported emotes2 compatibility schema {}",
                registry.schema
            );
        }
        if registry.interface.source949 != 590
            || registry.interface.target910 == registry.interface.source949
            || !(1..=i32::from(u16::MAX)).contains(&registry.interface.target910)
        {
            crate::cache_bail!(
                "emotes2 must map source interface 590 to a distinct 910-compatible interface id"
            );
        }
        if registry.database.table.source949 != 263 || registry.database.table.target910 != 263 {
            crate::cache_bail!("emotes2 registry must map DB table 263 to target table 263");
        }
        Ok(registry)
    }

    #[must_use]
    pub fn mapped_script_id(&self, source: i32) -> i32 {
        self.scripts
            .mappings
            .iter()
            .chain(&self.scripts.shared_mappings)
            .find_map(|mapping| (mapping.source949 == source).then_some(mapping.target910))
            .unwrap_or(source)
    }

    #[must_use]
    pub fn mapped_varp_id(&self, source: i32) -> i32 {
        self.varps
            .iter()
            .find_map(|mapping| {
                (i32::from(mapping.source949) == source).then_some(i32::from(mapping.target910))
            })
            .unwrap_or(source)
    }

    /// Rewrite a packed source-interface component uid to the net-new target
    /// interface. Values outside interface 590's declared component roster are
    /// deliberately left untouched.
    #[must_use]
    pub fn mapped_component_uid(&self, source: i32) -> i32 {
        let raw = source as u32;
        let source_interface = raw >> 16;
        let component = raw & 0xffff;
        if source_interface == self.interface.source949 as u32
            && component < u32::from(self.interface.component_count)
        {
            (self.interface.target910 << 16) | component as i32
        } else {
            source
        }
    }
}

/// Port the bounded source-interface-590 production closure.
pub fn port_emotes_scripts(
    source: &ScriptSource<'_>,
    descriptor_949: &BuildDescriptor,
    descriptor_910: &BuildDescriptor,
    registry: &EmotesCompatibility,
) -> Result<Vec<PortedScript>> {
    let source_table = registry.database.table.source949;
    let field_set: HashSet<i32> = (0..9)
        .map(|column| (source_table << 12) | (column << 4))
        .collect();
    let varbits: HashMap<u16, u16> = registry
        .varbits
        .iter()
        .map(|mapping| (mapping.source949, mapping.target910))
        .collect();
    let varps: HashMap<u16, u16> = registry
        .varps
        .iter()
        .map(|mapping| (mapping.source949, mapping.target910))
        .collect();
    let mut proc_remap: HashMap<i32, i32> = registry
        .scripts
        .mappings
        .iter()
        .map(|mapping| (mapping.source949, mapping.target910))
        .collect();
    proc_remap.extend(
        registry
            .scripts
            .shared_mappings
            .iter()
            .map(|mapping| (mapping.source949, mapping.target910)),
    );
    let allocator = ProcAllocator::with_remap(proc_remap);
    let mut output = Vec::with_capacity(registry.scripts.ported_sources.len());

    for &source_id in &registry.scripts.ported_sources {
        let compiled = source(source_id)
            .with_context(|| format!("decode 949 emotes2 clientscript {source_id}"))?;
        let mut ir = Cs2Ir::from_compiled(&compiled, &|value| {
            field_set
                .contains(&value)
                .then(|| descriptor_949.decode_db_field(value))
        });

        if source_id == 17186 {
            // Its only purpose is a modern interface_skin DB-table lookup. The
            // component already carries stylesheet 114, and the real
            // stylesheet_get_value VM command now resolves its inherited values.
            // Importing table 132 would add an unrelated global skin database.
            ir.code = vec![Insn::bare("return")];
        } else {
            rewrite_feature_refs(source_id, &mut ir, &varbits, &varps, registry);
            lower::enum_rename(&mut ir);
            lower::dbfind_drop_tuple(&mut ir)?;
            lower::common_rebuild(&mut ir)?;
        }

        let errors = encode::validate_ir(&ir, descriptor_910);
        if !errors.is_empty() {
            let detail = errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ");
            crate::cache_bail!("emotes2 script {source_id} is not representable on 910: {detail}");
        }
        let body = encode::ir_to_asm(&ir, descriptor_910, &allocator)?;
        let out_id = registry.mapped_script_id(source_id);
        let kind = if out_id == source_id {
            "native donor-only id"
        } else {
            "free compatibility id (source collision)"
        };
        output.push(PortedScript {
            out_id,
            text: format!(
                "// emotes2-949: revision-949 clientscript {source_id} for source interface {}, \
                 mounted as net-new compatibility interface {}, \
                 emitted at {out_id} ({kind}); DB fields, vars, calls and modern VM commands were \
                 lowered through the generated 949→910 compatibility map.\n{body}",
                registry.interface.source949, registry.interface.target910
            ),
        });
    }
    Ok(output)
}

fn rewrite_feature_refs(
    source_id: i32,
    ir: &mut Cs2Ir,
    varbits: &HashMap<u16, u16>,
    varps: &HashMap<u16, u16>,
    registry: &EmotesCompatibility,
) {
    for insn in &mut ir.code {
        match &mut insn.operand {
            Operand::VarBitRef(reference) => {
                if let Some(mapped) = varbits.get(&reference.id) {
                    reference.id = *mapped;
                }
            }
            Operand::VarRef(reference) if reference.domain == VarDomain::Player => {
                if let Some(mapped) = varps.get(&reference.id) {
                    reference.id = *mapped;
                }
            }
            Operand::TypedIntConst(value) => {
                let mapped_component = registry.mapped_component_uid(*value);
                if mapped_component != *value {
                    *value = mapped_component;
                } else if source_id == 18270 {
                    *value = registry.mapped_varp_id(*value);
                }
            }
            _ => {}
        }

        match insn.op.as_str() {
            // Live 949 op 571 is a generic packed var-reference read despite the
            // stale world-map decompiler name.
            "worldmap_getdisplaycoord_canonical_10324" => {
                insn.op = "varreference_getvalue".to_string();
            }
            // Revision-949 opcode 815/master command 10644 is mislabeled
            // cc_setonhorizontalpinch in the imported opcode book. Binary
            // handler 0x002ca890 consumes five grid geometry ints and returns
            // the packed 16-bit width/height extents.
            "cc_setonhorizontalpinch" => {
                insn.op = "grid_calculate_extent".to_string();
            }
            // Shape and argument order match the existing 910 grid layout command:
            // (mode, cellWidth, cellHeight, component).
            "unk11013" => {
                insn.op = "if_grid_setlayoutparams".to_string();
            }
            "cc_getparam" => {
                insn.op = "cc_param".to_string();
            }
            _ => {}
        }
    }
}

/// Rewrite source-interface-590 common-tail references in place. Hook script ids are
/// the first typed-int argument of each hook; the first transmit list is the
/// player-varp watch list. Both are plain integers on the interface wire and
/// therefore need the same compatibility map as typed CS2 operands.
pub fn rewrite_interface_refs(
    interface: &mut crate::port::ir::interface::InterfaceIr,
    registry: &EmotesCompatibility,
) -> Result<()> {
    for (component_id, component) in interface.components.iter_mut().enumerate() {
        rewrite_component_tail(&mut component.tail, registry).with_context(|| {
            format!(
                "rewrite emotes2 interface {}→{} component {component_id}",
                registry.interface.source949, registry.interface.target910
            )
        })?;
    }
    Ok(())
}

fn rewrite_component_tail(tail: &mut [u8], registry: &EmotesCompatibility) -> Result<()> {
    // Parse from an immutable snapshot while applying fixed-width g4 rewrites to
    // the original bytes. No record changes size.
    let snapshot = tail.to_vec();
    let mut packet = Packet::new(&snapshot);

    let _stylesheet = packet.g4s()?;
    let _unknown10 = packet.g1()?;
    let events = packet.g4s()? as u32;
    let targetmask = (events >> 11) & 0x7f;

    // Build >=530 op-key records.
    let mut key = packet.g1()?;
    while key != 0 {
        let _rate_low = packet.g1()?;
        let _modifier = packet.g1s()?;
        let _keycode = packet.g1s()?;
        key = packet.g1()?;
    }

    let _opbase = packet.gjstr()?;
    let opinfo = packet.g1()?;
    for _ in 0..(opinfo & 0x0f) {
        let _op = packet.gjstr()?;
    }
    let cursor_count = opinfo >> 4;
    for _ in 0..cursor_count.min(2) {
        let _op_index = packet.g1()?;
        let _cursor = packet.g2()?;
    }
    let _pausetext = packet.gjstr()?;
    let _dragdeadzone = packet.g1()?;
    let _dragdeadtime = packet.g1()?;
    let _dragrender = packet.g1()?;
    let _targetverb = packet.gjstr()?;
    if targetmask != 0 {
        for _ in 0..3 {
            let _cursor = packet.g2()?;
        }
    }
    let _mouseover = packet.g2()?;

    let int_params = packet.g1()?;
    for _ in 0..int_params {
        let _key = packet.g3()?;
        let _value = packet.g4s()?;
    }
    let string_params = packet.g1()?;
    for _ in 0..string_params {
        let _key = packet.g3()?;
        let _value = packet.gjstr2()?;
    }

    // Version 11/build 949 has exactly these 25 hook slots through `onupdated`.
    for _ in 0..25 {
        let count = packet.g1()?;
        for argument in 0..count {
            match packet.g1()? {
                0 => {
                    let offset = packet.pos();
                    let value = packet.g4s()?;
                    let mapped = if argument == 0 {
                        registry.mapped_script_id(value)
                    } else {
                        registry.mapped_component_uid(value)
                    };
                    write_i32(tail, offset, mapped)?;
                }
                1 => {
                    let _value = packet.gjstr()?;
                }
                tag => crate::cache_bail!("unexpected interface hook argument tag {tag}"),
            }
        }
    }

    // Player-varp, inv, stat, client-var, client-string-var transmit lists.
    for list in 0..5 {
        let count = packet.g1()?;
        for _ in 0..count {
            let offset = packet.pos();
            let value = packet.g4s()?;
            if list == 0 {
                write_i32(tail, offset, registry.mapped_varp_id(value))?;
            }
        }
    }
    if packet.pos() != snapshot.len() {
        crate::cache_bail!(
            "emotes2 component tail parser ended at {} of {} bytes",
            packet.pos(),
            snapshot.len()
        );
    }
    Ok(())
}

fn write_i32(bytes: &mut [u8], offset: usize, value: i32) -> Result<()> {
    let end = offset + 4;
    let len = bytes.len();
    let destination = bytes.get_mut(offset..end).ok_or_else(|| {
        crate::error::CacheError::message(format!(
            "g4 rewrite {offset}..{end} exceeds {} bytes",
            len
        ))
    })?;
    destination.copy_from_slice(&value.to_be_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatibility_registry_is_complete_and_collision_mappings_are_stable() {
        let data_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
        let registry = EmotesCompatibility::load(&data_dir).expect("load emotes2 registry");

        assert_eq!(24, registry.scripts.ported_sources.len());
        assert_eq!(590, registry.interface.source949);
        assert_eq!(2000, registry.interface.target910);
        assert_eq!(18, registry.interface.component_count);
        assert_eq!(12, registry.varps.len());
        assert_eq!(60, registry.varbits.len());
        assert_eq!(20828, registry.mapped_script_id(450));
        assert_eq!(20811, registry.mapped_script_id(10643));
        assert_eq!(18270, registry.mapped_script_id(18270));
        assert_eq!(13000, registry.mapped_varp_id(8402));
        assert_eq!(
            (2000 << 16) | 7,
            registry.mapped_component_uid((590 << 16) | 7)
        );
        assert_eq!(
            (590 << 16) | 18,
            registry.mapped_component_uid((590 << 16) | 18)
        );
    }
}
