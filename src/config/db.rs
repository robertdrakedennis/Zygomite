use super::ScalarValue;
use crate::cache_bail as bail;
use crate::error::{Context, Result};
use crate::packet::Packet;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize)]
pub struct DbTableColumn {
    pub column: u8,
    pub tuple_types: Vec<u16>,
    pub defaults: Vec<Vec<ScalarValue>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DbTableEntry {
    pub id: u32,
    pub columns: Vec<DbTableColumn>,
}

pub fn parse_dbtable(id: u32, data: &[u8]) -> Result<DbTableEntry> {
    let mut packet = Packet::new(data);
    let mut columns = BTreeMap::<u8, DbTableColumn>::new();

    loop {
        match packet.g1()? {
            0 => {
                if !packet.is_done() {
                    bail!("dbtable {id} did not consume full payload");
                }
                return Ok(DbTableEntry {
                    id,
                    columns: columns.into_values().collect(),
                });
            }
            1 => {
                let _column_count = packet.g1()?;
                let mut value = packet.g1()?;
                while value != u8::MAX {
                    let column = value & 127;
                    let has_default = (value & 128) != 0;
                    let tuple_length = usize::from(packet.g1()?);
                    let tuple_types = read_type_ids(&mut packet, tuple_length)?;
                    set_dbtable_tuple_types(id, column, &tuple_types, &mut columns)?;

                    if has_default {
                        let default_count = usize::from(packet.gsmart1or2()?);
                        for _ in 0..default_count {
                            let tuple = read_tuple(&mut packet, &tuple_types)?;
                            push_dbtable_default(column, tuple, &mut columns)?;
                        }
                    }

                    value = packet.g1()?;
                }
            }
            2 => {
                let size = usize::try_from(packet.g4s()?).context("negative dbtable block size")?;
                let start = packet.pos();
                let column_count = usize::from(packet.g1()?);
                let mut tuple_types: Vec<Option<Vec<u16>>> = vec![None; column_count];

                let mut column = packet.g1()?;
                while column != u8::MAX {
                    let column_idx = usize::from(column);
                    let tuples = tuple_types
                        .get_mut(column_idx)
                        .with_context(|| format!("dbtable {id} column index out of range"))?;

                    let mut op = packet.g1()?;
                    while op != 0 {
                        match op {
                            1 => {
                                let tuple_length = usize::from(packet.g1()?);
                                let types = read_type_ids(&mut packet, tuple_length)?;
                                set_dbtable_tuple_types(id, column, &types, &mut columns)?;
                                *tuples = Some(types);
                            }
                            2 => {
                                let defaults = usize::from(packet.gsmart1or2()?);
                                let types = tuples
                                    .as_ref()
                                    .with_context(|| format!("dbtable {id} missing column schema"))?
                                    .clone();
                                for _ in 0..defaults {
                                    let tuple = read_tuple(&mut packet, &types)?;
                                    push_dbtable_default(column, tuple, &mut columns)?;
                                }
                            }
                            value => bail!("invalid dbtable column op {value} in {id}"),
                        }
                        op = packet.g1()?;
                    }

                    column = packet.g1()?;
                }

                let consumed = packet.pos().saturating_sub(start);
                if consumed != size {
                    bail!("dbtable {id} size mismatch: consumed {consumed} expected {size}");
                }
            }
            opcode => bail!("unknown dbtable opcode {opcode} in {id}"),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct DbRowColumn {
    pub column: u8,
    pub tuple_types: Vec<u16>,
    pub rows: Vec<Vec<ScalarValue>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DbRowEntry {
    pub id: u32,
    pub table: Option<u32>,
    pub columns: Vec<DbRowColumn>,
}

pub fn parse_dbrow(id: u32, data: &[u8]) -> Result<DbRowEntry> {
    let mut packet = Packet::new(data);
    let mut table = None;
    let mut columns = BTreeMap::<u8, DbRowColumn>::new();

    loop {
        match packet.g1()? {
            0 => {
                if !packet.is_done() {
                    bail!("dbrow {id} did not consume full payload");
                }
                return Ok(DbRowEntry {
                    id,
                    table,
                    columns: columns.into_values().collect(),
                });
            }
            3 => {
                let _unused = packet.g1()?;
                let mut column = packet.g1()?;
                while column != u8::MAX {
                    let tuple_count = usize::from(packet.g1()?);
                    let tuple_types = read_type_ids(&mut packet, tuple_count)?;
                    let row_count = usize::from(packet.gsmart1or2()?);

                    let column_entry = columns.entry(column).or_insert_with(|| DbRowColumn {
                        column,
                        tuple_types: tuple_types.clone(),
                        rows: Vec::new(),
                    });
                    if column_entry.tuple_types != tuple_types {
                        bail!("dbrow {id} conflicting tuple schema in column {column}");
                    }

                    for _ in 0..row_count {
                        column_entry
                            .rows
                            .push(read_tuple(&mut packet, &tuple_types)?);
                    }

                    column = packet.g1()?;
                }
            }
            4 => {
                table = Some(packet.gvarint2()?);
            }
            opcode => bail!("unknown dbrow opcode {opcode} in {id}"),
        }
    }
}

fn read_type_ids(packet: &mut Packet<'_>, count: usize) -> Result<Vec<u16>> {
    let mut types = Vec::with_capacity(count);
    for _ in 0..count {
        types.push(packet.gsmart1or2()?);
    }
    Ok(types)
}

fn set_dbtable_tuple_types(
    id: u32,
    column: u8,
    tuple_types: &[u16],
    columns: &mut BTreeMap<u8, DbTableColumn>,
) -> Result<()> {
    let entry = columns.entry(column).or_insert_with(|| DbTableColumn {
        column,
        tuple_types: tuple_types.to_vec(),
        defaults: Vec::new(),
    });
    if entry.tuple_types != tuple_types {
        bail!("dbtable {id} conflicting tuple schema in column {column}");
    }
    Ok(())
}

fn push_dbtable_default(
    column: u8,
    tuple: Vec<ScalarValue>,
    columns: &mut BTreeMap<u8, DbTableColumn>,
) -> Result<()> {
    let Some(entry) = columns.get_mut(&column) else {
        bail!("dbtable missing column {column} before defaults");
    };
    entry.defaults.push(tuple);
    Ok(())
}

fn read_tuple(packet: &mut Packet<'_>, tuple_types: &[u16]) -> Result<Vec<ScalarValue>> {
    let mut values = Vec::with_capacity(tuple_types.len());
    for type_id in tuple_types {
        let value = match dbtype_base(*type_id) {
            DbTypeBase::Int => ScalarValue::Int(packet.g4s()?),
            DbTypeBase::Long => ScalarValue::Long(packet.g8s()?),
            DbTypeBase::String => ScalarValue::Str(packet.gjstr()?),
        };
        values.push(value);
    }
    Ok(values)
}

/// Storage base of a `ScriptVarType` id, as the dbtable/dbrow wire format reads
/// and writes it. Exposed so the config transcoder encodes scalars by the same
/// classification the reader decodes them with (the client's
/// `ScriptVarType.baseType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DbTypeBase {
    /// 32-bit signed integer scalar.
    Int,
    /// 64-bit signed long scalar.
    Long,
    /// Null-terminated Windows-1252 string scalar.
    String,
}

/// Classify a `ScriptVarType` id into its storage [`DbTypeBase`]. Shared by the
/// dbtable reader ([`parse_dbtable`]) and the config transcoder's encoder.
#[must_use]
pub fn dbtype_base(type_id: u16) -> DbTypeBase {
    match type_id {
        36 => DbTypeBase::String,
        35 | 49 | 56 | 71 | 110 | 115 | 116 | 118 => DbTypeBase::Long,
        _ => DbTypeBase::Int,
    }
}

/// The semantic `ScriptVarType` name for a wire type id, or `None` for an id the
/// client doesn't define. This is the RuneScript keyword (e.g. `obj`, `component`,
/// `dbrow`, `stat`) that the dbtable/dbrow column-type tuples and enum
/// input/output types are encoded with — a 1:1 port of the server's
/// `ScriptVarType.ts` `id → name` table (the ground truth both ends share).
///
/// Used to give the generic `decode` command typed column output: a dbrow's
/// `(obj, int, int)` tuple reads far more clearly than the bare `[33, 0, 0]`
/// type ids, and makes a multi-element tuple's element indices visible (e.g.
/// table-235 recipe column 3 is a 3-tuple whose element index 2 is the focus
/// component id — distinct from the column index 3).
#[must_use]
pub fn script_var_type_name(type_id: u16) -> Option<&'static str> {
    Some(match type_id {
        0 => "int",
        1 => "boolean",
        2 => "type_2",
        3 => "quest",
        4 => "questhelp",
        5 => "cursor",
        6 => "seq",
        7 => "colour",
        8 => "locshape",
        9 => "component",
        10 => "idkit",
        11 => "midi",
        12 => "npc_mode",
        13 => "namedobj",
        14 => "synth",
        16 => "area",
        17 => "stat",
        18 => "npc_stat",
        19 => "writeinv",
        20 => "mesh",
        21 => "wma",
        22 => "coord",
        23 => "graphic",
        24 => "chatphrase",
        25 => "fontmetrics",
        26 => "enum",
        28 => "jingle",
        29 => "chatcat",
        30 => "loc",
        31 => "model",
        32 => "npc",
        33 => "obj",
        34 => "player_uid",
        35 => "type_35",
        36 => "string",
        37 => "spotanim",
        38 => "npc_uid",
        39 => "inv",
        40 => "texture",
        41 => "category",
        42 => "char",
        43 => "laser",
        44 => "bas",
        45 => "type_45",
        46 => "collision_geometry",
        47 => "physics_model",
        48 => "physics_control_modifier",
        49 => "clanhash",
        50 => "coordfine",
        51 => "cutscene",
        53 => "itemcode",
        55 => "msi",
        56 => "clanforumqfc",
        57 => "vorbis",
        58 => "verifyobj",
        59 => "mapelement",
        60 => "categorytype",
        61 => "socialnetwork",
        62 => "hitmark",
        63 => "package",
        64 => "pef",
        65 => "type_65",
        66 => "pem",
        67 => "plog",
        68 => "unsigned_int",
        69 => "skybox",
        70 => "skydecor",
        71 => "hash64",
        72 => "inputtype",
        73 => "struct",
        74 => "dbrow",
        75 => "type_75",
        76 => "type_76",
        89 => "gwc_platform",
        94 => "bugtemplate",
        95 => "billingauthflag",
        96 => "accountfeatureflag",
        97 => "interface",
        98 => "toplevelinterface",
        99 => "overlayinterface",
        100 => "clientinterface",
        101 => "movespeed",
        102 => "material",
        103 => "seqgroup",
        104 => "temphiscore",
        105 => "temphiscorelengthtype",
        106 => "temphiscoretype",
        107 => "temphiscorecontributeresult",
        108 => "audiogroup",
        109 => "audiobuss",
        110 => "long",
        111 => "crm_channel",
        112 => "http_image",
        113 => "popupdisplaybehaviour",
        114 => "poll",
        115 => "type_115",
        116 => "type_116",
        117 => "pointlight",
        118 => "player_group",
        119 => "player_group_status",
        120 => "player_group_invite_result",
        121 => "player_group_modify_result",
        122 => "player_group_join_or_create_result",
        123 => "plaeyr_group_affinity_modify_result",
        124 => "player_group_delta_type",
        125 => "client_type",
        126 => "telemetry_interval",
        127 => "worldarea",
        129 => "dbtable",
        131 => "achievement",
        133 => "stylesheet",
        135 => "ui_anim_curve",
        136 => "ui_anim",
        137 => "anim_state_machine",
        138 => "cutscene2d",
        200 => "componentarray",
        201 => "intarray",
        202 => "label",
        203 => "queue",
        204 => "timer",
        205 => "weakqueue",
        206 => "softtimer",
        207 => "objvar",
        208 => "walktrigger",
        209 => "var_int",
        210 => "var_long",
        211 => "var_string",
        _ => return None,
    })
}
