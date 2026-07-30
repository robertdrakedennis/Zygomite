use super::{ChunkInstanceChunk, ChunkInstancePreamble, ChunkInstanceRecord, ChunkInstanceStream};
use crate::error::Result;
use crate::packet::Packet;

pub fn decode_chunk_instance_stream(data: &[u8]) -> Result<ChunkInstanceStream> {
    let mut packet = Packet::new(data);
    let preamble = ChunkInstancePreamble {
        first: decode_chunk_preamble_list(&mut packet)?,
        second: decode_chunk_preamble_list(&mut packet)?,
    };
    let mut chunks = Vec::new();
    let mut records = Vec::new();

    while !packet.is_done() {
        let mode = packet.g1()?;
        let record_start = records.len();
        let chunk_x = packet.g1()?;
        let chunk_z = packet.g1()?;
        if mode == 0 {
            let mask = packet.gdata(8)?;
            let occupancy = expand_chunk_occupancy(&mask);
            let base_x = u16::from(chunk_x) * 64;
            let base_z = u16::from(chunk_z) * 64;
            for x in 0..64_u16 {
                for z in 0..64_u16 {
                    decode_load_instances(&mut packet, base_x + x, base_z + z, &mut records)?;
                }
            }
            chunks.push(ChunkInstanceChunk {
                mode,
                chunk_x,
                chunk_z,
                subchunk_x: None,
                subchunk_z: None,
                presence: None,
                mask: Some(mask),
                occupancy: Some(occupancy),
                record_start,
                record_end: records.len(),
            });
        } else {
            let subchunk_x = packet.g1()?;
            let subchunk_z = packet.g1()?;
            let presence = packet.g1()?;
            let base_x = u16::from(chunk_x) * 64 + u16::from(subchunk_x) * 8;
            let base_z = u16::from(chunk_z) * 64 + u16::from(subchunk_z) * 8;
            for x in 0..8_u16 {
                for z in 0..8_u16 {
                    decode_load_instances(&mut packet, base_x + x, base_z + z, &mut records)?;
                }
            }
            chunks.push(ChunkInstanceChunk {
                mode,
                chunk_x,
                chunk_z,
                subchunk_x: Some(subchunk_x),
                subchunk_z: Some(subchunk_z),
                presence: Some(presence),
                mask: None,
                occupancy: Some(vec![u8::from(presence != 0)]),
                record_start,
                record_end: records.len(),
            });
        }
    }

    Ok(ChunkInstanceStream {
        preamble,
        chunks,
        records,
    })
}

fn decode_chunk_preamble_list(packet: &mut Packet<'_>) -> Result<Vec<u16>> {
    let count = usize::from(packet.g1()?);
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        values.push(packet.gsmart1or2()?);
    }
    Ok(values)
}

fn expand_chunk_occupancy(mask: &[u8]) -> Vec<u8> {
    let mut occupancy = Vec::with_capacity(64);
    for &column in mask.iter().take(8) {
        for z in 0..8 {
            occupancy.push((column >> z) & 0x01);
        }
    }
    occupancy
}

fn decode_load_instances(
    packet: &mut Packet<'_>,
    x: u16,
    z: u16,
    records: &mut Vec<ChunkInstanceRecord>,
) -> Result<()> {
    let flag = packet.g1()?;
    if (flag & 0x01) == 0 {
        match flag >> 2 {
            0x3e => {}
            0x3f => {
                let _ = packet.gsmart1or2()?;
            }
            _ if (flag & 0x02) != 0 => {
                let _ = packet.gsmart1or2s()?;
            }
            _ => {}
        }
        return Ok(());
    }

    let outer_count = usize::from((flag >> 1) & 0x03) + 1;
    for layer in 0..outer_count {
        consume_chunk_slot(packet)?;
        if (flag & 0x08) != 0 {
            let _ = packet.gsmart1or2s()?;
            let _ = packet.g1()?;
        }
        if (flag & 0x10) != 0 {
            let count = usize::from(packet.g1()?);
            for _ in 0..count {
                records.push(ChunkInstanceRecord {
                    layer: layer as u8,
                    x,
                    z,
                    loc_id: packet.gsmart2or4()?,
                    info: packet.g1s()?,
                });
            }
        }
    }

    Ok(())
}

fn consume_chunk_slot(packet: &mut Packet<'_>) -> Result<()> {
    if (packet.peek1()? & 0x80) != 0 {
        let _ = packet.g2()?;
    } else {
        let _ = packet.g1()?;
    }
    Ok(())
}
