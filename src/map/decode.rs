use super::types::{
    EnvBloomSettings, EnvColourGradingEntry, EnvColourGradingSettings, EnvFogSettings,
    EnvLightProbeSettings, EnvLightingSettings, EnvScatteringSettings, EnvSkySettings,
    EnvToneMapSettings, EnvVolumetricSettings, Environment, LandscapeData, LocTransform,
    MapFile5Level, MapFile5SemanticStatus, MapFile5Summary, MapFile5Terrain, MapFile5Tile, MapLoc,
    MapReferences, MapSquare, NpcSemanticStatus, NpcSpawnData, PointLight, Vector3, Vector4,
    WaterPatch,
};
use crate::cache_bail as bail;
use crate::error::{Context, Result};
use crate::packet::Packet;
use std::collections::{BTreeMap, BTreeSet};

pub fn decode_map_square(files: &BTreeMap<u32, Vec<u8>>, build: u32) -> Result<MapSquare> {
    if let Some(file_id) = files.keys().find(|&&file_id| file_id > 8) {
        bail!("unsupported revision-{build} MAPSV2 file id {file_id}");
    }

    let landscape = files
        .get(&3)
        .map(|data| {
            decode_landscape(&mut Packet::new(data), false, build).context("decode map file 3")
        })
        .transpose()?;

    let underwater_landscape = files
        .get(&4)
        .map(|data| {
            decode_landscape(&mut Packet::new(data), true, build).context("decode map file 4")
        })
        .transpose()?;

    let locs = files
        .get(&0)
        .map(|data| decode_locs(&mut Packet::new(data)).context("decode map file 0"))
        .transpose()?
        .unwrap_or_default();

    let underwater_locs = files
        .get(&1)
        .map(|data| decode_locs(&mut Packet::new(data)).context("decode map file 1"))
        .transpose()?
        .unwrap_or_default();

    let npc_spawns = files
        .get(&2)
        .filter(|data| !data.is_empty())
        .map(|data| decode_npc_spawns(&mut Packet::new(data)).context("decode map file 2"))
        .transpose()?;

    let map_file5_terrain_metadata = if build >= 947 {
        files
            .get(&5)
            .filter(|data| !data.is_empty())
            .map(|data| {
                decode_map_file5_terrain(&mut Packet::new(data)).context("decode map file 5")
            })
            .transpose()?
    } else {
        None
    };
    let terrain_file5 = map_file5_terrain_metadata.clone();
    let legacy_terrain_metadata_payload = (build < 947).then(|| files.get(&5).cloned()).flatten();

    let environment = if build >= 947 {
        files
            .get(&6)
            .map(|data| {
                decode_environment(&mut Packet::new(data), build).context("decode map file 6")
            })
            .transpose()?
    } else {
        None
    };
    let legacy_environment_payload = (build < 947).then(|| files.get(&6).cloned()).flatten();

    let lights = if build >= 947 {
        files
            .get(&7)
            .map(|data| decode_lights(&mut Packet::new(data), build).context("decode map file 7"))
            .transpose()?
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let legacy_point_lights_payload = (build < 947).then(|| files.get(&7).cloned()).flatten();

    let water = if build >= 947 {
        files
            .get(&8)
            .map(|data| decode_water(&mut Packet::new(data)).context("decode map file 8"))
            .transpose()?
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let legacy_water_payload = (build < 947).then(|| files.get(&8).cloned()).flatten();

    Ok(MapSquare {
        present_file_ids: files.keys().copied().collect(),
        landscape,
        underwater_landscape,
        locs,
        underwater_locs,
        npc_spawns,
        terrain_file5,
        map_file5_terrain_metadata,
        legacy_terrain_metadata_payload,
        environment,
        legacy_environment_payload,
        lights,
        legacy_point_lights_payload,
        water,
        legacy_water_payload,
    })
}

impl MapSquare {
    pub fn references(&self) -> MapReferences {
        let mut loc_ids = BTreeSet::new();
        for location in self.locs.iter().chain(&self.underwater_locs) {
            if !location.derived && location.id >= 0 {
                loc_ids.insert(location.id as u32);
            }
        }

        let mut floor_overlay_ids = BTreeSet::new();
        let mut floor_underlay_ids = BTreeSet::new();
        for landscape in [self.landscape.as_ref(), self.underwater_landscape.as_ref()]
            .into_iter()
            .flatten()
        {
            collect_wire_config_ids(&landscape.overlay_ids, &mut floor_overlay_ids);
            collect_wire_config_ids(&landscape.underlay_ids, &mut floor_underlay_ids);
        }

        let mut terrain_slot1_ids = BTreeSet::new();
        let mut terrain_slot4_ids = BTreeSet::new();
        if let Some(terrain) = &self.map_file5_terrain_metadata {
            for level in &terrain.levels {
                collect_nonnegative_ids(&level.slot1_ids, &mut terrain_slot1_ids);
                collect_nonnegative_ids(&level.slot4_ids, &mut terrain_slot4_ids);
            }
        }

        let mut skybox_ids = BTreeSet::new();
        let mut material_ids = BTreeSet::new();
        let mut texture_ids = BTreeSet::new();
        if let Some(environment) = &self.environment {
            insert_nonnegative_i16(environment.skybox.skybox_id, &mut skybox_ids);
            insert_nonnegative_i16(environment.skybox.reflection_material_id, &mut material_ids);
            for entry in &environment.colour_remap.packet_pairs {
                insert_nonnegative_i16(entry.texture, &mut texture_ids);
            }
        }

        let mut light_type_ids = BTreeSet::new();
        let mut point_light_ids = BTreeSet::new();
        for light in &self.lights {
            insert_named_reference(&light.type_name, "light_", &mut light_type_ids);
            insert_named_reference(&light.id, "pointlight_", &mut point_light_ids);
        }
        let water_type_ids = self
            .water
            .iter()
            .map(|patch| u32::from(patch.water_type_id))
            .collect::<BTreeSet<_>>();

        MapReferences {
            loc_ids: loc_ids.into_iter().collect(),
            floor_overlay_ids: floor_overlay_ids.into_iter().collect(),
            floor_underlay_ids: floor_underlay_ids.into_iter().collect(),
            terrain_slot1_ids: terrain_slot1_ids.into_iter().collect(),
            terrain_slot4_ids: terrain_slot4_ids.into_iter().collect(),
            skybox_ids: skybox_ids.into_iter().collect(),
            material_ids: material_ids.into_iter().collect(),
            texture_ids: texture_ids.into_iter().collect(),
            light_type_ids: light_type_ids.into_iter().collect(),
            point_light_ids: point_light_ids.into_iter().collect(),
            water_type_ids: water_type_ids.into_iter().collect(),
            npc_handler_stream_unresolved: self
                .npc_spawns
                .as_ref()
                .is_some_and(|spawns| spawns.declared_count != 0),
        }
    }
}

fn collect_wire_config_ids(values: &[Vec<Vec<u16>>], output: &mut BTreeSet<u32>) {
    for value in values
        .iter()
        .flat_map(|level| level.iter())
        .flat_map(|row| row.iter())
        .copied()
        .filter(|&value| value != 0)
    {
        output.insert(u32::from(value - 1));
    }
}

fn collect_nonnegative_ids(values: &[i32], output: &mut BTreeSet<u32>) {
    output.extend(
        values
            .iter()
            .copied()
            .filter(|&value| value >= 0)
            .map(|value| value as u32),
    );
}

fn insert_nonnegative_i16(value: i16, output: &mut BTreeSet<u32>) {
    if value >= 0 {
        output.insert(value as u32);
    }
}

fn insert_named_reference(value: &str, prefix: &str, output: &mut BTreeSet<u32>) {
    if let Some(id) = value
        .strip_prefix(prefix)
        .and_then(|text| text.parse::<u32>().ok())
    {
        output.insert(id);
    }
}

fn decode_npc_spawns(packet: &mut Packet<'_>) -> Result<NpcSpawnData> {
    let declared_count = packet.gsmart1or2()?;
    let remaining = packet.len().saturating_sub(packet.pos());
    let handler_stream = packet.gdata(remaining)?;
    Ok(NpcSpawnData {
        declared_count,
        handler_stream,
        semantic_status: NpcSemanticStatus {
            type_ids_decoded: false,
            handler_payloads_decoded: false,
            reason: "revision-949 NPC entries require native handler-specific virtual decoders",
        },
    })
}

// ── Landscape decoder ──

fn has_jagx_header(packet: &mut Packet<'_>) -> Result<bool> {
    if packet.len() < 5 {
        return Ok(false);
    }
    let pos = packet.pos();
    if packet.g1()? != b'j' || packet.g1()? != b'a' || packet.g1()? != b'g' || packet.g1()? != b'x'
    {
        packet.set_pos(pos)?;
        return Ok(false);
    }
    if packet.g1()? != 1 {
        bail!("unsupported jagx landscape version");
    }
    Ok(true)
}

fn decode_landscape(
    packet: &mut Packet<'_>,
    underwater: bool,
    _build: u32,
) -> Result<LandscapeData> {
    let has_jagx = has_jagx_header(packet)?;
    let level_count: usize = if underwater { 1 } else { 4 };

    let mut scene_flags = vec![vec![vec![0i8; 64]; 64]; level_count];
    let mut heights = vec![vec![vec![0i32; 64]; 64]; level_count];
    let mut underlay_ids = vec![vec![vec![0u16; 64]; 64]; level_count];
    let mut overlay_ids = vec![vec![vec![0u16; 64]; 64]; level_count];
    let mut overlay_shapes = vec![vec![vec![0u8; 64]; 64]; level_count];
    let mut overlay_rotations = vec![vec![vec![0u8; 64]; 64]; level_count];

    for level in 0..level_count {
        for x in 0..64 {
            for z in 0..64 {
                let opcode = packet.g1()?;
                if (opcode & 0xF0) != 0 {
                    bail!("unsupported landscape tile opcode 0x{opcode:02x}");
                }
                if (opcode & 0x1) != 0 {
                    let overlay_info = packet.g1()?;
                    overlay_ids[level][x][z] = packet.gsmart1or2()?;
                    overlay_shapes[level][x][z] = overlay_info >> 2;
                    overlay_rotations[level][x][z] = overlay_info & 0x3;
                }
                if (opcode & 0x2) != 0 {
                    scene_flags[level][x][z] = packet.g1s()?;
                }
                if (opcode & 0x4) != 0 {
                    underlay_ids[level][x][z] = packet.gsmart1or2()?;
                }
                if (opcode & 0x8) != 0 {
                    let height = i32::from(if has_jagx {
                        packet.g2()?
                    } else {
                        u16::from(packet.g1()?)
                    });
                    if underwater {
                        heights[0][x][z] = (height * 8) << 2;
                    } else {
                        let h = if height == 1 { 0 } else { height };
                        if level == 0 {
                            heights[0][x][z] = -(h * 8) << 2;
                        } else {
                            heights[level][x][z] = heights[level - 1][x][z] - ((h * 8) << 2);
                        }
                    }
                } else if underwater {
                    heights[0][x][z] = 0;
                } else if level == 0 {
                    heights[0][x][z] = -(perlin(x as i32 + 932_731, z as i32 + 556_238) * 8) << 2;
                } else {
                    heights[level][x][z] = heights[level - 1][x][z] - 960;
                }
            }
        }
    }

    let non_member_areas =
        if has_jagx && !underwater && packet.pos().saturating_add(8) <= packet.len() {
            let mut areas = vec![0u8; 8];
            for area in &mut areas {
                *area = packet.g1()?;
            }
            Some(areas)
        } else {
            None
        };

    let extras = if packet.pos() < packet.len() {
        let entries = if has_jagx {
            decode_landscape_extras(packet)?
        } else {
            let remaining = packet.len().saturating_sub(packet.pos());
            vec![serde_json::json!({
                "name": "legacyTrailingBytes",
                "bytes": read_bytes(packet, remaining)?,
            })]
        };
        (!entries.is_empty()).then_some(entries)
    } else {
        None
    };

    if packet.pos() != packet.len() {
        bail!(
            "landscape decode left {} trailing bytes",
            packet.len().saturating_sub(packet.pos())
        );
    }

    Ok(LandscapeData {
        scene_flags,
        heights,
        underlay_ids,
        overlay_ids,
        overlay_shapes,
        overlay_rotations,
        non_member_areas,
        extras,
    })
}

fn decode_landscape_extras(packet: &mut Packet<'_>) -> Result<Vec<serde_json::Value>> {
    let mut extras = Vec::new();
    while packet.pos() < packet.len() {
        let opcode = packet.g1()?;
        let mut entry = serde_json::Map::new();
        entry.insert("opcode".into(), opcode.into());
        match opcode {
            0x00 => decode_extra_00(packet, &mut entry)?,
            0x01 => decode_extra_01(packet, &mut entry)?,
            0x02 => {
                entry.insert("name".into(), "unk02".into());
                entry.insert(
                    "values".into(),
                    serde_json::json!([
                        read_f32_be(packet)?,
                        read_f32_be(packet)?,
                        read_f32_be(packet)?
                    ]),
                );
            }
            0x03 => {
                entry.insert("name".into(), "unk03".into());
                entry.insert("short".into(), packet.g2s()?.into());
                entry.insert("float".into(), read_f32_be(packet)?.into());
            }
            0x80 => {
                entry.insert("name".into(), "unk80".into());
                entry.insert("environment".into(), packet.g2()?.into());
                entry.insert("always00".into(), read_bytes(packet, 8)?.into());
            }
            0x81 => decode_extra_81(packet, &mut entry)?,
            0x82 => {
                entry.insert("name".into(), "unk82".into());
            }
            _ => bail!("unknown landscape extra opcode 0x{opcode:02x}"),
        }
        extras.push(serde_json::Value::Object(entry));
    }
    Ok(extras)
}

fn decode_extra_00(
    packet: &mut Packet<'_>,
    entry: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<()> {
    entry.insert("name".into(), "unk00".into());
    let flags = packet.g1()?;
    entry.insert("flags".into(), flags.into());
    if (flags & 0x01) != 0 {
        entry.insert("unk01".into(), read_bytes(packet, 4)?.into());
    }
    if (flags & 0x02) != 0 {
        entry.insert("unk02".into(), packet.g2()?.into());
    }
    if (flags & 0x04) != 0 {
        entry.insert("unk04".into(), packet.g2()?.into());
    }
    if (flags & 0x08) != 0 {
        entry.insert("unk08".into(), packet.g2()?.into());
    }
    if (flags & 0x10) != 0 {
        entry.insert(
            "unk10".into(),
            serde_json::json!([packet.g2()?, packet.g2()?, packet.g2()?]),
        );
    }
    if (flags & 0x20) != 0 {
        entry.insert("unk20".into(), read_bytes(packet, 4)?.into());
    }
    if (flags & 0x40) != 0 {
        entry.insert("unk40".into(), packet.g2()?.into());
    }
    if (flags & 0x80) != 0 {
        entry.insert("unk80".into(), packet.g2()?.into());
    }
    Ok(())
}

fn decode_extra_01(
    packet: &mut Packet<'_>,
    entry: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<()> {
    entry.insert("name".into(), "unk01".into());
    let count = usize::from(packet.g1()?);
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let mut e = serde_json::Map::new();
        e.insert("byte2".into(), packet.g1()?.into());
        e.insert("short0".into(), packet.g2()?.into());
        e.insert("short1".into(), packet.g2()?.into());
        e.insert("short2".into(), packet.g2()?.into());
        let array_count = usize::from(packet.g1()?);
        let mut arrays: Vec<Vec<u8>> = Vec::with_capacity(array_count);
        for _ in 0..array_count {
            arrays.push(read_bytes(packet, 4)?);
        }
        e.insert(
            "array5".into(),
            serde_json::to_value(arrays).unwrap_or_default(),
        );
        e.insert("short3".into(), packet.g2()?.into());
        e.insert("short4".into(), packet.g2()?.into());
        let extra_flags = packet.g1()?;
        e.insert("extraflags".into(), extra_flags.into());
        e.insert("extra08".into(), packet.g2()?.into());
        if (extra_flags & 0x1F) == 0x1F {
            e.insert("extra1f".into(), packet.g2()?.into());
        }
        entries.push(serde_json::Value::Object(e));
    }
    entry.insert("entries".into(), entries.into());
    Ok(())
}

fn decode_extra_81(
    packet: &mut Packet<'_>,
    entry: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<()> {
    entry.insert("name".into(), "unk81".into());
    let mut entries = Vec::with_capacity(4);
    for _ in 0..4 {
        let mut e = serde_json::Map::new();
        let flag = packet.g1()?;
        e.insert("flag".into(), flag.into());
        if (flag & 0x01) != 0 {
            e.insert("data".into(), read_bytes(packet, 256)?.into());
        }
        entries.push(serde_json::Value::Object(e));
    }
    entry.insert("entries".into(), entries.into());
    Ok(())
}

fn read_bytes(packet: &mut Packet<'_>, count: usize) -> Result<Vec<u8>> {
    packet.gdata(count)
}

// ── Current map file 5 terrain/config metadata ──

fn decode_map_file5_terrain(packet: &mut Packet<'_>) -> Result<MapFile5Terrain> {
    if packet.len() < 6 {
        bail!("map file 5 too short: {} bytes", packet.len());
    }
    let header = packet.slice(0, 5)?.to_vec();
    packet.set_pos(5)?;
    let payload_start = packet.pos();
    let mut truncated = false;
    let mut levels = Vec::new();

    while !packet.is_done() {
        let level = packet.g1()?;
        let mut slot1_ids = Vec::new();
        let mut slot4_ids = Vec::new();
        let mut tiles = Vec::new();
        let mut ended_at_eof = false;

        'tiles: for x in 0..66_u8 {
            for z in 0..66_u8 {
                if packet.is_done() {
                    ended_at_eof = true;
                    break 'tiles;
                }
                let tile_base = packet.pos();
                let flags = packet.g1()?;
                if flags == 0 {
                    continue;
                }

                let extended = (flags & 0x10) != 0;
                let first_smart_pos = tile_base + if extended { 5 } else { 3 };
                if first_smart_pos >= packet.len() {
                    truncated = true;
                    break 'tiles;
                }
                if packet.set_pos(first_smart_pos).is_err() {
                    truncated = true;
                    break 'tiles;
                }

                let mut tile_slot1_ids = Vec::new();
                let mut tile_slot4_ids = Vec::new();

                let Ok(first_id) = read_file5_id(packet) else {
                    truncated = true;
                    break 'tiles;
                };
                push_file5_id(first_id, &mut slot1_ids, &mut tile_slot1_ids);
                if first_id != -1 && skip_file5_bytes(packet, 2).is_err() {
                    truncated = true;
                    break 'tiles;
                }

                let Ok(second_id) = read_file5_id(packet) else {
                    truncated = true;
                    break 'tiles;
                };
                if extended {
                    let Ok(extra_slot4_id) = read_file5_id(packet) else {
                        truncated = true;
                        break 'tiles;
                    };
                    push_file5_id(extra_slot4_id, &mut slot4_ids, &mut tile_slot4_ids);
                }
                push_file5_id(second_id, &mut slot4_ids, &mut tile_slot4_ids);
                if second_id != -1 {
                    if skip_file5_bytes(packet, 1).is_err() {
                        truncated = true;
                        break 'tiles;
                    }
                    if extended {
                        let Ok(extra_slot1_id) = read_file5_id(packet) else {
                            truncated = true;
                            break 'tiles;
                        };
                        push_file5_id(extra_slot1_id, &mut slot1_ids, &mut tile_slot1_ids);
                    }
                }

                tiles.push(MapFile5Tile {
                    x,
                    z,
                    flags,
                    extended,
                    slot1_ids: tile_slot1_ids,
                    slot4_ids: tile_slot4_ids,
                });
            }
        }

        levels.push(MapFile5Level {
            level,
            slot1_ids,
            slot4_ids,
            tiles,
        });

        if truncated || ended_at_eof {
            break;
        }
    }
    let trailing_bytes = packet.len().saturating_sub(packet.pos());
    let summary = summarize_map_file5(&levels);

    Ok(MapFile5Terrain {
        format: "mapsv2TerrainMetadata",
        semantic_status: map_file5_semantic_status(),
        summary,
        evidence_notes: map_file5_evidence_notes(),
        warnings: map_file5_warnings(),
        header,
        levels,
        truncated,
        payload_bytes: packet.len().saturating_sub(payload_start),
        trailing_bytes,
    })
}

fn summarize_map_file5(levels: &[MapFile5Level]) -> MapFile5Summary {
    MapFile5Summary {
        level_count: levels.len(),
        tile_record_count: levels.iter().map(|level| level.tiles.len()).sum(),
        extended_tile_record_count: levels
            .iter()
            .flat_map(|level| &level.tiles)
            .filter(|tile| tile.extended)
            .count(),
        slot1_unique_id_count: levels.iter().map(|level| level.slot1_ids.len()).sum(),
        slot4_unique_id_count: levels.iter().map(|level| level.slot4_ids.len()).sum(),
        slot1_tile_reference_count: levels
            .iter()
            .flat_map(|level| &level.tiles)
            .map(|tile| tile.slot1_ids.len())
            .sum(),
        slot4_tile_reference_count: levels
            .iter()
            .flat_map(|level| &level.tiles)
            .map(|tile| tile.slot4_ids.len())
            .sum(),
    }
}

fn map_file5_semantic_status() -> MapFile5SemanticStatus {
    MapFile5SemanticStatus {
        role: "direct maps archive file 5 terrain underlay/overlay metadata",
        evidence_level: "cache-validated 947-949 packet decoder",
        proven_scope: "packet decode; slot 1 floor-underlay ids; slot 4 floor-overlay ids; per-level record collection",
        runtime_application: "config ownership proven; renderer-side application remains unresolved",
        build_terrain_path: "separate current path through LoadFiles slot 12, terrain resource loader, and terrain payload decoder",
    }
}

fn map_file5_evidence_notes() -> Vec<&'static str> {
    vec![
        "direct MAPSV2 file 5 parses 66x66 flag/smart records into per-level slot 1 and slot 4 id vectors",
        "the decoder consumes every revision-949 mapsquare in OpenRS2 cache 2640 without a best-effort fallback",
        "file 5 remains distinct from the surface and underwater landscape payloads in files 3 and 4",
    ]
}

fn map_file5_warnings() -> Vec<&'static str> {
    vec![
        "decoded underlay/overlay metadata only; renderer-side application is not proven",
        "do not treat these records as final collision, render terrain, or loc placement semantics",
        "BuildTerrain runtime terrain uses config slot 12/resource loader/payload decoder evidence, not this direct file 5 output",
    ]
}

fn read_file5_id(packet: &mut Packet<'_>) -> Result<i32> {
    Ok(i32::from(packet.gsmart1or2()?) - 1)
}

fn skip_file5_bytes(packet: &mut Packet<'_>, count: usize) -> Result<()> {
    packet.set_pos(packet.pos().saturating_add(count))
}

fn push_file5_id(id: i32, level_ids: &mut Vec<i32>, tile_ids: &mut Vec<i32>) {
    if id == -1 {
        return;
    }
    if let Err(index) = level_ids.binary_search(&id) {
        level_ids.insert(index, id);
    }
    tile_ids.push(id);
}

// ── Locs decoder ──

fn decode_locs(packet: &mut Packet<'_>) -> Result<Vec<MapLoc>> {
    let mut entries = Vec::new();
    let mut id: i32 = -1;
    let mut id_offset = packet.g_extended_1or2()?;

    while id_offset != 0 {
        id += id_offset;
        let mut coord: i32 = 0;
        let mut packed_offset = i32::from(packet.gsmart1or2()?);

        while packed_offset != 0 {
            coord += packed_offset - 1;
            let z = (coord & 0x3F) as u8;
            let x = ((coord >> 6) & 0x3F) as u8;
            let level = (coord >> 12) as u8;
            let info = packet.g1()?;
            let transform = if (info & 0x80) != 0 {
                Some(decode_loc_transform(packet)?)
            } else {
                None
            };
            let shape = (info >> 2) & 0x1F;
            let angle = info & 0x3;
            entries.push(MapLoc {
                id,
                x,
                z,
                level,
                shape,
                angle,
                source_shape: shape,
                source_angle: angle,
                derived: false,
                transform: transform.clone(),
            });
            if shape == 2 || shape == 8 {
                entries.push(MapLoc {
                    id,
                    x,
                    z,
                    level,
                    shape: if shape == 2 { 0x17 } else { 0x18 },
                    angle: if shape == 2 {
                        (angle + 1) & 0x3
                    } else {
                        (angle + 2) & 0x3
                    },
                    source_shape: shape,
                    source_angle: angle,
                    derived: true,
                    transform,
                });
            }
            packed_offset = i32::from(packet.gsmart1or2()?);
        }
        id_offset = packet.g_extended_1or2()?;
    }

    ensure_packet_done(packet, "locations")?;
    Ok(entries)
}

fn decode_loc_transform(packet: &mut Packet<'_>) -> Result<LocTransform> {
    let flags = packet.g1()?;
    let mut rotation = [0.0f32, 0.0, 0.0, 1.0];
    let mut translation = [0i32; 3];
    let mut scale = [1.0f32; 3];

    if (flags & 0x1) != 0 {
        rotation[0] = f32::from(packet.g2s()?) / 32768.0;
        rotation[1] = f32::from(packet.g2s()?) / 32768.0;
        rotation[2] = f32::from(packet.g2s()?) / 32768.0;
        rotation[3] = f32::from(packet.g2s()?) / 32768.0;
    }
    if (flags & 0x2) != 0 {
        translation[0] = i32::from(packet.g2s()?);
    }
    if (flags & 0x4) != 0 {
        translation[1] = i32::from(packet.g2s()?);
    }
    if (flags & 0x8) != 0 {
        translation[2] = i32::from(packet.g2s()?);
    }
    if (flags & 0x10) != 0 {
        let s = f32::from(packet.g2s()?) / 128.0;
        scale = [s, s, s];
    } else {
        if (flags & 0x20) != 0 {
            scale[0] = f32::from(packet.g2s()?) / 128.0;
        }
        if (flags & 0x40) != 0 {
            scale[1] = f32::from(packet.g2s()?) / 128.0;
        }
        if (flags & 0x80) != 0 {
            scale[2] = f32::from(packet.g2s()?) / 128.0;
        }
    }

    Ok(LocTransform {
        rotation,
        translation,
        scale,
    })
}

fn decode_environment(packet: &mut Packet<'_>, build: u32) -> Result<Environment> {
    let lighting = EnvLightingSettings {
        colour: packet.g4s()?,
        sun_x: packet.g2()?,
        sun_y: packet.g2()?,
        sun_z: packet.g2()?,
        ambient_intensity: packet.g2()?,
        sunlight_intensity: packet.g2()?,
        unknown7: packet.g2()?,
        unknown8: read_f32_be(packet)?,
        unknown9: read_f32_be(packet)?,
        shadow_strength: read_f32_be(packet)?,
    };

    let fog = EnvFogSettings {
        colour: packet.g4s()?,
        depth: packet.g2()?,
        enabled: packet.g1()? == 1,
        max_fog_far_plane: read_f32_be(packet)?,
        depth_angle_falloff: read_f32_be(packet)?,
        depth_angle_offset: read_f32_be(packet)?,
        angle_offset: read_f32_be(packet)?,
    };

    let scattering = EnvScatteringSettings {
        enabled: packet.g1()? == 1,
        density: read_f32_be(packet)?,
        start_distance: read_f32_be(packet)?,
        unknown4: read_f32_be(packet)?,
        unknown5: read_f32_be(packet)?,
        scattering_tint: read_vec3(packet)?,
        outscattering_amount: read_vec3(packet)?,
        inscattering_amount: read_vec3(packet)?,
    };

    let volumetrics = EnvVolumetricSettings {
        density: read_f32_be(packet)?,
        inscattering: read_f32_be(packet)?,
        outscattering: read_f32_be(packet)?,
        skybox_density_multiplier: read_f32_be(packet)?,
        exaggeration: read_f32_be(packet)?,
        g: read_f32_be(packet)?,
        sky_g: read_f32_be(packet)?,
        bilateral_blur_depth: read_f32_be(packet)?,
        lit_fog_colour: packet.g4s()?,
        unlit_fog_colour: packet.g4s()?,
    };

    let unknown = if build >= 942 {
        read_f32_be(packet)?
    } else {
        (1.0_f32 - 512.0_f32) * 10.0_f32
    };

    let tone_map = EnvToneMapSettings {
        tone_map_enabled: packet.g1()? == 1,
        tone_map_operator: packet.g1()?,
        min_black_lum: read_f32_be(packet)?,
        max_white_lum: read_f32_be(packet)?,
        exposure_key: read_f32_be(packet)?,
        min_auto_exposure: read_f32_be(packet)?,
        max_auto_exposure: read_f32_be(packet)?,
    };

    let unknown6 = EnvBloomSettings {
        unknown1: read_f32_be(packet)?,
        unknown2: read_f32_be(packet)?,
        unknown3: read_f32_be(packet)?,
        unknown4: read_f32_be(packet)?,
        unknown5: read_f32_be(packet)?,
        unknown6: read_f32_be(packet)?,
    };

    let skybox_id = packet.g2s()?;
    let reflection_material_id = packet.g2s()?;
    let skybox = EnvSkySettings {
        skybox_id,
        reflection_material_id,
        reflection_enabled: reflection_material_id != -1,
    };

    let first_colour_pair = EnvColourGradingEntry {
        texture: packet.g2s()?,
        weighting: read_f32_be(packet)?,
    };
    let second_colour_pair = EnvColourGradingEntry {
        texture: packet.g2s()?,
        weighting: read_f32_be(packet)?,
    };
    let colour_remap = EnvColourGradingSettings {
        entries: vec![
            second_colour_pair.clone(),
            EnvColourGradingEntry {
                texture: -1,
                weighting: 0.0,
            },
            EnvColourGradingEntry {
                texture: -1,
                weighting: 0.0,
            },
        ],
        packet_pairs: vec![first_colour_pair, second_colour_pair],
    };

    let light_probe = EnvLightProbeSettings {
        unknown1: read_f32_be(packet)?,
        unknown2: read_vec3(packet)?,
    };
    let revision_949_tail = (build >= 949).then(|| packet.g1()).transpose()?;

    let environment = Environment {
        lighting,
        fog,
        scattering,
        volumetrics,
        unknown,
        tone_map,
        unknown6,
        skybox,
        colour_remap,
        light_probe,
        revision_949_tail,
    };
    ensure_packet_done(packet, "environment")?;
    Ok(environment)
}

fn decode_lights(packet: &mut Packet<'_>, build: u32) -> Result<Vec<PointLight>> {
    let count = usize::from(packet.g1()?);
    let mut lights = Vec::with_capacity(count);
    for _ in 0..count {
        lights.push(decode_point_light(packet, build)?);
    }
    ensure_packet_done(packet, "point lights")?;
    Ok(lights)
}

fn decode_point_light(packet: &mut Packet<'_>, build: u32) -> Result<PointLight> {
    let mut level = packet.g1()?;
    let extend_above = (level & 8) != 0;
    let extend_below = (level & 16) != 0;
    level &= 7;

    let x = packet.g2()?;
    let z = packet.g2()?;
    let y = packet.g2()?;
    let radius = packet.g1()?;

    let mut mask = Vec::with_capacity(usize::from(radius) * 2 + 1);
    for _ in 0..=(usize::from(radius) * 2) {
        mask.push(packet.g2()?);
    }

    let colour = packet.g2()?;
    let light_data = packet.g1()?;
    let light_type = light_data & 0b1_1111;
    let phase = light_data >> 5;

    let type_name = if light_type == 31 {
        format_reference("light", packet.g2null()?)
    } else {
        format!("builtin_{light_type}")
    };
    let id = format_reference("pointlight", packet.g2null()?);
    let intensity = read_f32_be(packet)?;
    let attenuation_falloff = read_f32_be(packet)?;
    let something = read_f32_be(packet)?;
    let shadow = packet.g1()? == 1;
    let shadow_factor = read_f32_be(packet)?;
    let enabled = packet.g1()? == 1;

    let (unknown1, unknown2, unknown3, unknown4, unknown5, unknown6, unknown7, unknown8) =
        if build >= 942 {
            (
                read_f32_be(packet)?,
                read_f32_be(packet)?,
                read_f32_be(packet)?,
                read_f32_be(packet)?,
                packet.g2()?,
                packet.g2()?,
                packet.g2()?,
                packet.g1()?,
            )
        } else {
            (0.0, 0.0, 0.0, 0.0, 0, 0, 0, 0)
        };

    Ok(PointLight {
        level,
        x,
        y,
        z,
        enabled,
        extend_above,
        extend_below,
        radius,
        mask,
        type_name,
        phase,
        colour,
        id,
        intensity,
        attenuation_falloff,
        something,
        shadow,
        shadow_factor,
        unknown1,
        unknown2,
        unknown3,
        unknown4,
        unknown5,
        unknown6,
        unknown7,
        unknown8,
    })
}

fn decode_water(packet: &mut Packet<'_>) -> Result<Vec<WaterPatch>> {
    let count = usize::from(packet.g1()?);
    let mut water = Vec::with_capacity(count);
    for _ in 0..count {
        let tail_parameter = packet.g2()?;
        let water_type_id = packet.g2()?;
        let first_center = read_water_center(packet)?;
        let signed_scalar = f32::from(packet.g2s()?);
        let fine_center = [first_center, read_water_center(packet)?];
        let fine_extent = [
            read_water_fine_component(packet)?,
            read_water_fine_component(packet)?,
        ];
        let rotation = read_vec4(packet)?;
        let tail_transform_x = f32::from(packet.g1s()?) * 0.02;
        let tail_transform_z = f32::from(packet.g1s()?) * 0.02;
        water.push(WaterPatch {
            water_type_id,
            tail_parameter,
            fine_x_center: fine_center[0],
            fine_z_center: fine_center[1],
            fine_x_extent: fine_extent[0],
            fine_z_extent: fine_extent[1],
            signed_scalar,
            rotation,
            tail_transform_x,
            tail_transform_z,
        });
    }
    ensure_packet_done(packet, "water")?;
    Ok(water)
}

fn read_water_center(packet: &mut Packet<'_>) -> Result<i32> {
    Ok(i32::from(packet.g1s()?) * 512 + 256)
}

fn read_water_fine_component(packet: &mut Packet<'_>) -> Result<i32> {
    Ok(i32::from(packet.g1s()?) << 9)
}

fn ensure_packet_done(packet: &Packet<'_>, label: &str) -> Result<()> {
    if !packet.is_done() {
        bail!(
            "{label} decode left {} trailing byte(s)",
            packet.len().saturating_sub(packet.pos())
        );
    }
    Ok(())
}

fn format_reference(prefix: &str, value: i32) -> String {
    if value == -1 {
        String::from("null")
    } else {
        format!("{prefix}_{value}")
    }
}

fn read_vec3(packet: &mut Packet<'_>) -> Result<Vector3> {
    Ok(Vector3 {
        x: read_f32_be(packet)?,
        y: read_f32_be(packet)?,
        z: read_f32_be(packet)?,
    })
}

fn read_vec4(packet: &mut Packet<'_>) -> Result<Vector4> {
    Ok(Vector4 {
        x: read_f32_be(packet)?,
        y: read_f32_be(packet)?,
        z: read_f32_be(packet)?,
        w: read_f32_be(packet)?,
    })
}

fn read_f32_be(packet: &mut Packet<'_>) -> Result<f32> {
    Ok(f32::from_bits(packet.g4s()? as u32))
}

// ── Perlin noise (for default landscape heights) ──

fn perlin(x: i32, z: i32) -> i32 {
    let mut value = perlin_scale(x + 45_365, z + 91_923, 4) - 128;
    value += (perlin_scale(x + 10_294, z + 37_821, 2) - 128) >> 1;
    value += (perlin_scale(x, z, 1) - 128) >> 2;
    let result = (f64::from(value) * 0.3) as i32 + 35;
    result.clamp(10, 60)
}

fn perlin_scale(x: i32, z: i32, scale: i32) -> i32 {
    let sx = x / scale;
    let fx = x & (scale - 1);
    let sz = z / scale;
    let fz = z & (scale - 1);
    let northwest = smooth_noise(sx, sz);
    let northeast = smooth_noise(sx + 1, sz);
    let southwest = smooth_noise(sx, sz + 1);
    let southeast = smooth_noise(sx + 1, sz + 1);
    let xb = interpolate(northwest, northeast, fx, scale);
    let zb = interpolate(southwest, southeast, fx, scale);
    interpolate(xb, zb, fz, scale)
}

fn interpolate(a: i32, b: i32, frac: i32, scale: i32) -> i32 {
    let theta = f64::from(frac) * std::f64::consts::PI / f64::from(scale);
    let cosine = (theta.cos() * 16384.0) as i64;
    let weight = (65536 - cosine) >> 1;
    let a = i64::from(a);
    let b = i64::from(b);
    ((((65536 - weight) * a) >> 16) + ((b * weight) >> 16)) as i32
}

fn smooth_noise(x: i32, z: i32) -> i32 {
    let corners =
        noise(x - 1, z - 1) + noise(x + 1, z - 1) + noise(x - 1, z + 1) + noise(x + 1, z + 1);
    let sides = noise(x - 1, z) + noise(x + 1, z) + noise(x, z - 1) + noise(x, z + 1);
    let center = noise(x, z);
    center / 4 + corners / 16 + sides / 8
}

fn noise(x: i32, z: i32) -> i32 {
    let mixed = z.wrapping_mul(57).wrapping_add(x);
    let hashed = (mixed << 13) ^ mixed;
    let hashed = i64::from(hashed);
    let value = hashed
        .wrapping_mul(hashed)
        .wrapping_mul(15_731)
        .wrapping_add(789_221)
        .wrapping_mul(hashed)
        .wrapping_add(1_376_312_589);
    ((value & i64::from(i32::MAX)) >> 19) as i32 & 0xFF
}
