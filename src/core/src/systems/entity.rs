// Config block: CHUNK_SLOT_COUNT, CHUNK_SLOT_SIZE из yandere_config::constants.
use crate::{memory, modules};
use yandere_config::constants::{CHUNK_SLOT_COUNT, CHUNK_SLOT_SIZE};
use yandere_config::offsets::{
    DW_ENTITY_LIST, DW_GAME_ENTITY_SYSTEM, DW_HIGHEST_ENTITY_INDEX, ENTITY_LIST_OFFSET,
};

pub const MAX_ENTRIES: usize = 32_768;

pub struct EntityList;

impl EntityList {
    #[inline]
    pub unsafe fn base() -> Option<usize> {
        let client = modules::module_base("client.dll")?;
        memory::read_ptr_unchecked(client + DW_ENTITY_LIST)
    }

    #[inline]
    pub unsafe fn highest_index() -> Option<usize> {
        let client = modules::module_base("client.dll")?;
        let system = memory::read_ptr_unchecked(client + DW_GAME_ENTITY_SYSTEM)?;
        let value = memory::read_unchecked::<i32>(system + DW_HIGHEST_ENTITY_INDEX)?;
        if value < 0 {
            None
        } else {
            Some((value as usize).min(MAX_ENTRIES - 1))
        }
    }

    /// Чанк = 512 слотов по 0x70 байт; первый указатель чанка — CEntityIdentity.
    #[inline]
    pub unsafe fn slot(index: usize) -> Option<usize> {
        if index >= MAX_ENTRIES {
            return None;
        }
        let base = Self::base()?;
        let chunk_ptr =
            memory::read_ptr_unchecked(base + ENTITY_LIST_OFFSET + (index / CHUNK_SLOT_COUNT) * 8)?;
        let slot_address = chunk_ptr + (index % CHUNK_SLOT_COUNT) * CHUNK_SLOT_SIZE;
        memory::read_ptr_unchecked(slot_address)
    }

    /// Walk allocated chunks. The value at system+0x270 is not a safe upper
    /// slot bound: live pawns were observed at 535/543 while it reported <512.
    /// Copy each chunk once, avoiding per-slot ReadProcessMemory calls.
    pub unsafe fn iterate() -> Vec<(usize, usize)> {
        let mut out = Vec::with_capacity(256);
        let Some(client) = modules::module_base("client.dll") else {
            return out;
        };
        let Some(base) = memory::read_ptr_unchecked(client + DW_ENTITY_LIST) else {
            return out;
        };
        const CHUNKS: usize = MAX_ENTRIES / CHUNK_SLOT_COUNT;
        let Some(chunks) = memory::read_unchecked::<[usize; CHUNKS]>(base + ENTITY_LIST_OFFSET)
        else {
            return out;
        };
        for (chunk_index, chunk) in chunks.into_iter().enumerate() {
            if !memory::is_plausible_ptr(chunk) {
                continue;
            }
            let Some(bytes) = memory::read_bytes(chunk, CHUNK_SLOT_COUNT * CHUNK_SLOT_SIZE) else {
                continue;
            };
            append_chunk(&mut out, chunk_index, &bytes);
        }
        out
    }
}

fn append_chunk(out: &mut Vec<(usize, usize)>, chunk: usize, bytes: &[u8]) {
    for (slot, identity) in bytes
        .chunks_exact(CHUNK_SLOT_SIZE)
        .take(CHUNK_SLOT_COUNT)
        .enumerate()
    {
        let instance = usize::from_le_bytes(identity[..8].try_into().unwrap());
        if memory::is_plausible_ptr(instance) {
            out.push((chunk * CHUNK_SLOT_COUNT + slot, instance));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn allocated_second_chunk_keeps_players_above_reported_entity_count() {
        let mut bytes = vec![0; CHUNK_SLOT_COUNT * CHUNK_SLOT_SIZE];
        for slot in [23, 31] {
            bytes[slot * CHUNK_SLOT_SIZE..slot * CHUNK_SLOT_SIZE + 8]
                .copy_from_slice(&(0x100000usize + slot * 0x1000).to_le_bytes());
        }
        let mut result = Vec::new();
        append_chunk(&mut result, 1, &bytes);
        assert_eq!(
            result.iter().map(|p| p.0).collect::<Vec<_>>(),
            vec![535, 543]
        );
        assert_eq!(result[0].1, 0x100000 + 23 * 0x1000);
    }
}
