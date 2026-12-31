//! Palette-compressed chunk sections and chunk containers with dirty-state tracking.

use bambo_core::ChunkCoord;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Compact internal block state identifier (edition-independent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default)]
pub struct BlockState(pub u16);

/// Minimal built-in block state constants for the shared simulation model.
pub mod blocks {
    use super::BlockState;

    /// Empty air block.
    pub const AIR: BlockState = BlockState(0);
    /// Solid stone block.
    pub const STONE: BlockState = BlockState(1);
    /// Dirt block.
    pub const DIRT: BlockState = BlockState(2);
    /// Grass surface block.
    pub const GRASS: BlockState = BlockState(3);
    /// Gravity-affected sand block.
    pub const SAND: BlockState = BlockState(4);
    /// Flowing water block.
    pub const WATER: BlockState = BlockState(5);
    /// Unbreakable bedrock block.
    pub const BEDROCK: BlockState = BlockState(6);
    /// Unpowered redstone wire.
    pub const REDSTONE_WIRE: BlockState = BlockState(7);
    /// Powered redstone wire.
    pub const REDSTONE_LIT: BlockState = BlockState(8);
    /// Fire block.
    pub const FIRE: BlockState = BlockState(9);

    /// Whether a block state is treated as air/replaceable.
    pub const fn is_air(state: BlockState) -> bool {
        state.0 == AIR.0
    }

    /// Whether a block state falls under gravity.
    pub const fn is_gravity(state: BlockState) -> bool {
        state.0 == SAND.0
    }
}

/// Number of blocks in a `16 x 16 x 16` chunk section.
pub const SECTION_VOLUME: usize = 4096;

/// Palette-compressed `16 x 16 x 16` chunk section storage.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum SectionStorage {
    /// All 4,096 blocks share a single state (zero per-block allocation).
    SingleValue(BlockState),
    /// Up to 256 distinct states indexed by 1 byte per block.
    Indirect {
        /// Local palette mapping index -> block state.
        palette: Vec<BlockState>,
        /// 4,096 local palette indices.
        indices: Vec<u8>,
    },
    /// Fallback direct storage for >256 unique states in one section.
    Direct(Vec<BlockState>),
}

/// A `16 x 16 x 16` chunk section with dirty-state tracking.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkSection {
    /// Compact block storage.
    pub storage: SectionStorage,
    /// Non-air block count maintained incrementally.
    pub non_air_count: u16,
    /// Marks whether this section changed since last save/sync.
    pub dirty: bool,
}

impl ChunkSection {
    /// Create a uniform section filled with a single block state.
    pub fn filled(state: BlockState) -> Self {
        let non_air_count = if blocks::is_air(state) {
            0
        } else {
            SECTION_VOLUME as u16
        };
        Self {
            storage: SectionStorage::SingleValue(state),
            non_air_count,
            dirty: false,
        }
    }

    #[inline]
    fn index(x: usize, y: usize, z: usize) -> usize {
        debug_assert!(x < 16 && y < 16 && z < 16);
        (y << 8) | (z << 4) | x
    }

    /// Read the block state at local `(x, y, z)` coordinates (`0..16`).
    pub fn get(&self, x: usize, y: usize, z: usize) -> BlockState {
        let idx = Self::index(x, y, z);
        match &self.storage {
            SectionStorage::SingleValue(b) => *b,
            SectionStorage::Indirect { palette, indices } => palette[indices[idx] as usize],
            SectionStorage::Direct(data) => data[idx],
        }
    }

    /// Set the block state at local `(x, y, z)` coordinates, promoting storage only when needed.
    /// Returns the previous block state.
    pub fn set(&mut self, x: usize, y: usize, z: usize, state: BlockState) -> BlockState {
        let idx = Self::index(x, y, z);
        let prev = self.get(x, y, z);
        if prev == state {
            return prev;
        }

        if blocks::is_air(prev) && !blocks::is_air(state) {
            self.non_air_count += 1;
        } else if !blocks::is_air(prev) && blocks::is_air(state) {
            self.non_air_count = self.non_air_count.saturating_sub(1);
        }

        match &mut self.storage {
            SectionStorage::SingleValue(single) => {
                let old = *single;
                let palette = vec![old, state];
                let mut indices = vec![0u8; SECTION_VOLUME];
                indices[idx] = 1;
                self.storage = SectionStorage::Indirect { palette, indices };
            }
            SectionStorage::Indirect { palette, indices } => {
                if let Some(pos) = palette.iter().position(|b| *b == state) {
                    indices[idx] = pos as u8;
                } else if palette.len() < 256 {
                    let pos = palette.len() as u8;
                    palette.push(state);
                    indices[idx] = pos;
                } else {
                    let mut direct = Vec::with_capacity(SECTION_VOLUME);
                    for &p in indices.iter() {
                        direct.push(palette[p as usize]);
                    }
                    direct[idx] = state;
                    self.storage = SectionStorage::Direct(direct);
                }
            }
            SectionStorage::Direct(data) => {
                data[idx] = state;
            }
        }
        self.dirty = true;
        prev
    }

    /// Re-compact uniform sections back down to `SingleValue` to reclaim memory.
    pub fn compact(&mut self) {
        match &self.storage {
            SectionStorage::SingleValue(_) => {}
            SectionStorage::Indirect { palette, indices } => {
                let first = palette[indices[0] as usize];
                if indices.iter().all(|&i| palette[i as usize] == first) {
                    self.storage = SectionStorage::SingleValue(first);
                }
            }
            SectionStorage::Direct(data) => {
                let first = data[0];
                if data.iter().all(|&b| b == first) {
                    self.storage = SectionStorage::SingleValue(first);
                }
            }
        }
    }

    /// Approximate heap bytes owned by this section (for memory diagnostics).
    pub fn approx_heap_bytes(&self) -> usize {
        match &self.storage {
            SectionStorage::SingleValue(_) => 0,
            SectionStorage::Indirect { palette, indices } => {
                palette.capacity() * std::mem::size_of::<BlockState>() + indices.capacity()
            }
            SectionStorage::Direct(data) => data.capacity() * std::mem::size_of::<BlockState>(),
        }
    }
}

/// A vertical column of `16 x 16` chunk sections.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chunk {
    /// World chunk coordinate.
    pub coord: ChunkCoord,
    /// Sparse map of section Y index -> section storage (empty air sections omitted).
    pub sections: BTreeMap<i32, ChunkSection>,
    /// Dirty marker indicating unsaved changes.
    pub dirty: bool,
    /// Cached surface heightmap invalidation flag.
    pub heightmap_dirty: bool,
}

impl Chunk {
    /// Create an empty chunk column.
    pub fn new(coord: ChunkCoord) -> Self {
        Self {
            coord,
            sections: BTreeMap::new(),
            dirty: false,
            heightmap_dirty: true,
        }
    }

    /// Generate a deterministic lightweight flat terrain chunk (bedrock + stone + dirt + grass).
    pub fn generate_flat(coord: ChunkCoord) -> Self {
        let mut chunk = Self::new(coord);
        // Section 0 covers Y 0..16.
        let mut sec = ChunkSection::filled(blocks::AIR);
        for x in 0..16 {
            for z in 0..16 {
                sec.set(x, 0, z, blocks::BEDROCK);
                sec.set(x, 1, z, blocks::STONE);
                sec.set(x, 2, z, blocks::DIRT);
                sec.set(x, 3, z, blocks::GRASS);
            }
        }
        chunk.sections.insert(0, sec);
        chunk.dirty = true;
        chunk
    }

    /// Read block state at local `(x, y, z)` (`x, z in 0..16`, `y` any world Y).
    pub fn get_block(&self, x: usize, y: i32, z: usize) -> BlockState {
        let sy = y.div_euclid(16);
        let ly = y.rem_euclid(16) as usize;
        self.sections
            .get(&sy)
            .map(|s| s.get(x, ly, z))
            .unwrap_or(blocks::AIR)
    }

    /// Set block state at local `(x, y, z)`. Returns previous state.
    pub fn set_block(&mut self, x: usize, y: i32, z: usize, state: BlockState) -> BlockState {
        let sy = y.div_euclid(16);
        let ly = y.rem_euclid(16) as usize;
        if blocks::is_air(state) && !self.sections.contains_key(&sy) {
            return blocks::AIR;
        }
        let sec = self
            .sections
            .entry(sy)
            .or_insert_with(|| ChunkSection::filled(blocks::AIR));
        let prev = sec.set(x, ly, z, state);
        if prev != state {
            self.dirty = true;
            self.heightmap_dirty = true;
            if sec.non_air_count == 0 {
                self.sections.remove(&sy);
            }
        }
        prev
    }

    /// Approximate heap bytes owned by this chunk.
    pub fn approx_heap_bytes(&self) -> usize {
        self.sections
            .values()
            .map(ChunkSection::approx_heap_bytes)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_section_promotes_and_compacts_cleanly() {
        let mut sec = ChunkSection::filled(blocks::AIR);
        assert_eq!(sec.approx_heap_bytes(), 0);
        assert_eq!(sec.set(1, 2, 3, blocks::STONE), blocks::AIR);
        assert_eq!(sec.get(1, 2, 3), blocks::STONE);
        assert_eq!(sec.non_air_count, 1);
        assert!(matches!(sec.storage, SectionStorage::Indirect { .. }));

        sec.set(1, 2, 3, blocks::AIR);
        sec.compact();
        assert_eq!(sec.non_air_count, 0);
        assert!(matches!(sec.storage, SectionStorage::SingleValue(blocks::AIR)));
    }

    #[test]
    fn palette_section_promotes_to_direct_past_256_states() {
        let mut sec = ChunkSection::filled(blocks::AIR);
        for i in 1..=260u16 {
            let x = (i as usize) % 16;
            let z = ((i as usize) / 16) % 16;
            let y = (i as usize) / 256;
            sec.set(x, y, z, BlockState(i));
        }
        assert!(matches!(sec.storage, SectionStorage::Direct(_)));
        assert_eq!(sec.get(4, 1, 0), BlockState(260));
    }
}
