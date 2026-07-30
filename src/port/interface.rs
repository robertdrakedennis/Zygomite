//! Interface port driver (plan §9 step 5): re-encode a donor (948/949) interface
//! group onto the 910 client through the typed interface IR.
//!
//! ```text
//! donor component bytes ─decode→ InterfaceIr ─lower(list_to_server_driven)→ IR′ ─encode(validate)→ 910 .dat
//! ```
//!
//! This is the interface analogue of [`crate::port::ritual`]: the front-end
//! ([`InterfaceIr::from_donor_files`]) lifts the donor components to typed IR, the
//! named lowering ([`lower::list_to_server_driven`]) downcodes the composite
//! widgets the 910 client lacks, and the back-end ([`encode::encode_group`])
//! validates representability + re-decodes every component through the 910 mirror,
//! then re-packs the group `.dat`.
//!
//! The byte-exact oracle is the committed `1224-910.dat` (sha-pinned in
//! `CacheOverlay.ts`): `port_interface_group` reproduces it byte-for-byte, gating
//! the routing of `interface transcode` through this path.

use std::collections::BTreeMap;

use crate::error::Result;
use crate::port::book::BuildDescriptor;
use crate::port::encode::interface::{self as encode, EncodedGroup};
use crate::port::ir::interface::{ComponentKind, InterfaceIr};
use crate::port::lower::interface::{self as lower, Downcoded};

/// The result of porting one interface group: the encoded 910 group plus the
/// per-component downcode report.
pub struct PortedInterface {
    /// The encoded group (per-component bytes, body, `.dat`, roster).
    pub group: EncodedGroup,
    /// Per-component downcode disposition, in ascending component id.
    pub downcodes: Vec<(u32, Downcoded)>,
    /// The component count.
    pub component_count: usize,
    /// Target interface group id. This normally equals the source group; a
    /// compatibility-registry relocation can deliberately make it net-new.
    pub target_group: u32,
}

impl PortedInterface {
    /// The components that were downcoded (rewritten composite widgets).
    #[must_use]
    pub fn rewritten(&self) -> Vec<(u32, Downcoded)> {
        self.downcodes
            .iter()
            .copied()
            .filter(|(_, d)| !matches!(d, Downcoded::Kept))
            .collect()
    }
}

/// Port a whole donor interface group's component file map through the IR layer.
///
/// * `group` — the interface group id (for diagnostics / output naming).
/// * `files` — the donor component file map (dense `0..n` ids).
/// * `decode_build` — the layout the donor components decode at (947/948).
/// * `target` — the 910 build descriptor (capabilities gate the lowering/encode).
/// * `version` — the JS5 group version written into the `.dat` trailer (9).
pub fn port_interface_group(
    group: u32,
    files: &BTreeMap<u32, Vec<u8>>,
    decode_build: u32,
    target: &BuildDescriptor,
    version: u16,
) -> Result<PortedInterface> {
    port_interface_group_with_compat(group, files, decode_build, target, version, None)
}

/// Interface port with an optional feature compatibility registry. Production
/// interface 590 passes the shared emotes2 registry so its hook/watcher integers
/// are rewritten through the same allocations as its scripts and cache data.
pub fn port_interface_group_with_compat(
    group: u32,
    files: &BTreeMap<u32, Vec<u8>>,
    decode_build: u32,
    target: &BuildDescriptor,
    version: u16,
    emotes_registry: Option<&crate::port::emotes::EmotesCompatibility>,
) -> Result<PortedInterface> {
    let component_count = files.len();
    // 1) decode: donor bytes → typed IR.
    let mut ir = InterfaceIr::from_donor_files(group, files, decode_build)?;
    if group == 590 && decode_build == 949 {
        let registry = emotes_registry.ok_or_else(|| {
            crate::error::CacheError::message(
                "interface 590 revision-949 port requires emotes2 compatibility registry",
            )
        })?;
        crate::port::emotes::rewrite_interface_refs(&mut ir, registry)?;
        ir.group = u32::try_from(registry.interface.target910).map_err(|_| {
            crate::error::CacheError::message("invalid emotes2 target interface id")
        })?;
    }
    // 2) lower: composite widgets the target lacks → server-driven primitives.
    let report = lower::list_to_server_driven(&mut ir, target)?;
    // 3) encode: IR → 910 bytes (validating) + re-pack `.dat`.
    let encoded = encode::encode_group(&ir, target, version)?;

    let downcodes: Vec<(u32, Downcoded)> = report
        .into_iter()
        .enumerate()
        .map(|(i, d)| (i as u32, d))
        .collect();

    Ok(PortedInterface {
        group: encoded,
        downcodes,
        component_count,
        target_group: ir.group,
    })
}

/// The original (composite) kind a downcode came from, for a report row.
#[must_use]
pub fn downcode_from(d: Downcoded) -> Option<ComponentKind> {
    match d {
        Downcoded::Kept => None,
        Downcoded::ToLayer { from, .. } | Downcoded::ToText { from, .. } => Some(from),
    }
}

// ── CLI orchestration (`interface port`) ─────────────────────────────────────

use std::fmt::Write as _;
use std::path::Path;

use crate::error::Context;

/// Options for [`run`].
pub struct InterfacePortOptions<'a> {
    /// Interface group id.
    pub group: u32,
    /// Donor build (948 or 949).
    pub from: u32,
    /// Target build (must be 910).
    pub to: u32,
    /// Build the donor components decode at (947/948/949 layout).
    pub decode_build: u32,
    /// Donor group byte source (raw `.dat` or runtime pack).
    pub source: crate::interface::transcode::GroupSource<'a>,
    /// Crate data dir (loads the 910 descriptor).
    pub data_dir: &'a Path,
    /// Optional output dir; writes `interfaces/<target-group>-910.dat`. The target
    /// normally equals the source group, except for registry-backed relocations.
    pub out_dir: Option<&'a Path>,
    /// Emit a JSON summary instead of the human report.
    pub json: bool,
}

/// One downcoded component, summarised for the report.
#[derive(serde::Serialize)]
struct RewriteSummary {
    component: u32,
    from_type: u8,
    to_type: &'static str,
    dropped_body_bytes: usize,
}

/// Run `interface port`. Reads the donor group, ports it through the IR layer
/// (decode → lower → encode, validating every component through the 910 mirror),
/// optionally writes the `.dat`, and prints a summary.
pub fn run(opts: &InterfacePortOptions<'_>) -> Result<()> {
    if !matches!(opts.from, 948 | 949) || opts.to != 910 {
        crate::cache_bail!(
            "interface port currently supports only --from 948|949 --to 910 (got {} -> {})",
            opts.from,
            opts.to
        );
    }

    let target = BuildDescriptor::load(opts.data_dir, opts.to)?;
    let files = crate::interface::transcode::read_group_files_pub(
        &opts.source,
        opts.group,
        opts.decode_build,
    )?;
    let version = u16::from(crate::interface::transcode::TARGET_VERSION);
    let emotes_registry = if opts.group == 590 && opts.decode_build == 949 {
        Some(crate::port::emotes::EmotesCompatibility::load(
            opts.data_dir,
        )?)
    } else {
        None
    };
    let ported = port_interface_group_with_compat(
        opts.group,
        &files,
        opts.decode_build,
        &target,
        version,
        emotes_registry.as_ref(),
    )?;

    let rewrites: Vec<RewriteSummary> = ported
        .downcodes
        .iter()
        .filter_map(|(id, d)| match d {
            Downcoded::Kept => None,
            Downcoded::ToLayer { from, dropped } => Some(RewriteSummary {
                component: *id,
                from_type: from.type_id(),
                to_type: "layer",
                dropped_body_bytes: *dropped,
            }),
            Downcoded::ToText { from, dropped } => Some(RewriteSummary {
                component: *id,
                from_type: from.type_id(),
                to_type: "text",
                dropped_body_bytes: *dropped,
            }),
        })
        .collect();

    if let Some(dir) = opts.out_dir {
        let iface_dir = dir.join("interfaces");
        std::fs::create_dir_all(&iface_dir)
            .with_context(|| format!("create {}", iface_dir.display()))?;
        let out_path = iface_dir.join(format!("{}-910.dat", ported.target_group));
        std::fs::write(&out_path, &ported.group.dat)
            .with_context(|| format!("write {}", out_path.display()))?;
    }

    if opts.json {
        let summary = serde_json::json!({
            "group": opts.group,
            "target_group": ported.target_group,
            "from": opts.from,
            "to": opts.to,
            "target_version": crate::interface::transcode::TARGET_VERSION,
            "components": ported.component_count,
            "kept": ported.component_count - rewrites.len(),
            "rewritten": rewrites,
            "validated_through_910_mirror": ported.group.components.len(),
            "dat_bytes": ported.group.dat.len(),
            "wrote": opts.out_dir.is_some(),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).context("encode interface port summary")?
        );
    } else {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "interface port — group {} mounted as {} ({} -> {}, version {})",
            opts.group,
            ported.target_group,
            opts.from,
            opts.to,
            crate::interface::transcode::TARGET_VERSION
        );
        let _ = writeln!(
            s,
            "  {} components: {} kept, {} downcoded; all {} validated through the 910 mirror",
            ported.component_count,
            ported.component_count - rewrites.len(),
            rewrites.len(),
            ported.group.components.len()
        );
        for r in &rewrites {
            let _ = writeln!(
                s,
                "    com{}: type {} -> {} (dropped {} body bytes)",
                r.component, r.from_type, r.to_type, r.dropped_body_bytes
            );
        }
        if opts.out_dir.is_some() {
            let _ = writeln!(s, "  wrote interfaces/{}-910.dat", ported.target_group);
        }
        print!("{s}");
    }
    Ok(())
}
