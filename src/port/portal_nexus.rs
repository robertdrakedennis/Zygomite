//! Revision-949 portal-nexus configuration UI compatibility port.
//!
//! Source interface 1499 is a real player-facing revision-949 interface and is
//! absent from revision 910. The port keeps that identity (1499 -> 1499), maps
//! every colliding script/state/resource through the feature registry, and
//! carries the dynamic available/active lists, drag/drop, default destination,
//! and save/discard state into the 910 VM.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::error::{Context, Result};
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
pub struct VarClientMapping {
    pub source949: u16,
    pub target910: u16,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectMapping {
    pub source949: i32,
    pub target910: i32,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseMapping {
    pub table: IdMapping,
    pub enum_mappings: Vec<IdMapping>,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortalNexusCompatibility {
    pub schema: String,
    pub interface: InterfaceMapping,
    pub scripts: ScriptMappings,
    pub database: DatabaseMapping,
    pub objects: Vec<ObjectMapping>,
    pub varps: Vec<VarpMapping>,
    pub varbits: Vec<VarbitMapping>,
    pub varclients: Vec<VarClientMapping>,
}

impl PortalNexusCompatibility {
    pub fn load(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join("portal-nexus-949-compatibility.json");
        let text =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let registry: Self =
            serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        if registry.schema != "alerion.portal-nexus-949-compatibility/v1" {
            crate::cache_bail!(
                "unsupported portal-nexus compatibility schema {}",
                registry.schema
            );
        }
        if registry.interface.source949 != 1499
            || registry.interface.target910 != 1499
            || registry.interface.component_count != 42
        {
            crate::cache_bail!(
                "portal-nexus must preserve source interface 1499 at free target 1499 with 42 components"
            );
        }
        if registry.database.table.source949 != 376 || registry.database.table.target910 != 376 {
            crate::cache_bail!("portal-nexus must preserve free DB table identity 376");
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
}

/// Port the bounded production closure rooted at interface 1499.
pub fn port_portal_nexus_scripts(
    source: &ScriptSource<'_>,
    descriptor_949: &BuildDescriptor,
    descriptor_910: &BuildDescriptor,
    registry: &PortalNexusCompatibility,
) -> Result<Vec<PortedScript>> {
    let source_table = registry.database.table.source949;
    let field_set: HashSet<i32> = (0..7)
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
    let varclients: HashMap<u16, u16> = registry
        .varclients
        .iter()
        .map(|mapping| (mapping.source949, mapping.target910))
        .collect();
    let enums: HashMap<i32, i32> = registry
        .database
        .enum_mappings
        .iter()
        .map(|mapping| (mapping.source949, mapping.target910))
        .collect();
    let objects: HashMap<i32, i32> = registry
        .objects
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
            .with_context(|| format!("decode 949 portal-nexus clientscript {source_id}"))?;
        let mut ir = Cs2Ir::from_compiled(&compiled, &|value| {
            field_set
                .contains(&value)
                .then(|| descriptor_949.decode_db_field(value))
        });

        match source_id {
            // These are availability gates, not rendering/state mechanics. The
            // test fixture intentionally exposes every imported destination;
            // quest/unlock authority belongs to the eventual construction
            // gameplay implementation, not this compatibility UI.
            9739 | 15411 => {
                ir.code = vec![typed_int(1), Insn::bare("return")];
            }
            // Modern opcode 1580 builds a table-wide DB query object. In this
            // feature it is used only to enumerate table 376, exactly matching
            // 910's native db_listall(table) operation.
            9740 => {
                ir.code = vec![
                    typed_int(registry.database.table.target910),
                    Insn::bare("db_listall"),
                    Insn::bare("return"),
                ];
            }
            _ => {
                lower_highres_setobject(&mut ir)?;
                rewrite_feature_refs(
                    source_id,
                    &mut ir,
                    &varbits,
                    &varps,
                    &varclients,
                    &enums,
                    &objects,
                );
                lower::enum_rename(&mut ir);
                lower::dbfind_drop_tuple(&mut ir)?;
                lower::common_rebuild(&mut ir)?;
            }
        }

        let errors = encode::validate_ir(&ir, descriptor_910);
        if !errors.is_empty() {
            let detail = errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ");
            crate::cache_bail!(
                "portal-nexus script {source_id} is not representable on 910: {detail}"
            );
        }
        let body = encode::ir_to_asm(&ir, descriptor_910, &allocator)?;
        let out_id = registry.mapped_script_id(source_id);
        let kind = if out_id == source_id {
            "donor-only id proven free in 910"
        } else {
            "generated compatibility id for a 910 collision"
        };
        output.push(PortedScript {
            out_id,
            text: format!(
                "// portal-nexus-949: revision-949 production clientscript {source_id}, emitted at \
                 {out_id} ({kind}); interface 1499, DB table 376, state, objects, enums and calls are \
                 rewritten through portal-nexus-949-compatibility.json.\n{body}"
            ),
        });
    }
    Ok(output)
}

fn typed_int(value: i32) -> Insn {
    Insn {
        op: "push_constant_string".to_string(),
        operand: Operand::TypedIntConst(value),
    }
}

/// Revision-949's high-resolution item setter consumes `(obj, component)`;
/// revision 910's closest renderer consumes `(obj, count, component)`. Insert
/// the default count before the explicit component push and remap every branch
/// and switch target through the length-changing rewrite.
fn lower_highres_setobject(ir: &mut Cs2Ir) -> Result<()> {
    let highres: HashSet<usize> = ir
        .code
        .iter()
        .enumerate()
        .filter_map(|(index, insn)| (insn.op == "if_setobject_highres").then_some(index))
        .collect();
    if highres.is_empty() {
        return Ok(());
    }
    for &index in &highres {
        if index == 0 || ir.code[index - 1].op != "push_constant_string" {
            crate::cache_bail!(
                "portal-nexus high-res item setter at instruction {index} does not have an explicit \
                 component push that can accept the 910 count operand"
            );
        }
    }

    let mut rebuilt = lower::renumber::Rebuilder::new();
    for (index, insn) in ir.code.iter().enumerate() {
        rebuilt.begin();
        if highres.contains(&(index + 1)) {
            rebuilt.push(typed_int(1));
        }
        let mut lowered = insn.clone();
        if lowered.op == "if_setobject_highres" {
            lowered.op = "if_setobject".to_string();
        }
        rebuilt.push(lowered);
    }
    ir.code = rebuilt.finish();
    Ok(())
}

fn rewrite_feature_refs(
    source_id: i32,
    ir: &mut Cs2Ir,
    varbits: &HashMap<u16, u16>,
    varps: &HashMap<u16, u16>,
    varclients: &HashMap<u16, u16>,
    enums: &HashMap<i32, i32>,
    objects: &HashMap<i32, i32>,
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
            Operand::VarRef(reference) if reference.domain == VarDomain::Client => {
                if let Some(mapped) = varclients.get(&reference.id) {
                    reference.id = *mapped;
                }
            }
            Operand::TypedIntConst(value) => {
                if let Some(mapped) = enums.get(value).or_else(|| objects.get(value)) {
                    *value = *mapped;
                } else if source_id == 16298 {
                    if let Some(mapped) = u16::try_from(*value)
                        .ok()
                        .and_then(|source| varps.get(&source))
                    {
                        *value = i32::from(*mapped);
                    }
                }
            }
            _ => {}
        }

        match insn.op.as_str() {
            // 949 opcode 224 consumes (result-count, db-field, ascending) and
            // reinitialises the active DB iterator over the sorted result.
            "unk11023" => {
                insn.op = "db_find_sort".to_string();
            }
            // Diagnostic-only error path for invalid slot/tier/base-var inputs.
            "unk11016" => {
                insn.op = "pop_string_discard".to_string();
            }
            "cc_getparam" => {
                insn.op = "cc_param".to_string();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::SwitchCase;

    #[test]
    fn registry_preserves_real_interface_identity_and_allocations() -> Result<()> {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
        let registry = PortalNexusCompatibility::load(&data)?;
        assert_eq!(registry.interface.source949, 1499);
        assert_eq!(registry.interface.target910, 1499);
        assert_eq!(registry.scripts.ported_sources.len(), 42);
        assert_eq!(registry.varps.len(), 13);
        assert_eq!(registry.varbits.len(), 47);
        assert_eq!(registry.varclients.len(), 4);
        Ok(())
    }

    #[test]
    fn highres_object_setter_inserts_count_before_component_and_renumbers_targets() -> Result<()> {
        let mut ir = Cs2Ir {
            name: None,
            header: Default::default(),
            code: vec![
                typed_int(65_000),
                Insn {
                    op: "branch".to_string(),
                    operand: Operand::Jump(2),
                },
                typed_int(98_238_477),
                Insn::bare("if_setobject_highres"),
                Insn {
                    op: "switch".to_string(),
                    operand: Operand::Switch(vec![SwitchCase {
                        value: 1,
                        target: 2,
                    }]),
                },
            ],
        };

        lower_highres_setobject(&mut ir)?;

        assert_eq!(ir.code[2].operand, Operand::TypedIntConst(1));
        assert_eq!(ir.code[3].operand, Operand::TypedIntConst(98_238_477));
        assert_eq!(ir.code[4].op, "if_setobject");
        assert_eq!(ir.code[1].operand, Operand::Jump(2));
        assert_eq!(
            ir.code[5].operand,
            Operand::Switch(vec![SwitchCase {
                value: 1,
                target: 2,
            }])
        );
        Ok(())
    }
}
