//! Strongly typed spatial and entity identifiers shared across worlds and protocols.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Unique identifier for a simulation world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WorldId(pub u32);

impl fmt::Display for WorldId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "world:{}", self.0)
    }
}

/// Unique identifier for an entity inside the shared world engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EntityId(pub u64);

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "entity:{}", self.0)
    }
}

/// Horizontal chunk coordinate (each chunk is `16 x 16` blocks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ChunkCoord {
    /// Chunk X index.
    pub x: i32,
    /// Chunk Z index.
    pub z: i32,
}

impl ChunkCoord {
    /// Construct a new chunk coordinate.
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    /// Map this chunk coordinate into its owning simulation region.
    /// `region_size_chunks` must be `>= 1`.
    pub const fn to_region(self, region_size_chunks: i32) -> RegionCoord {
        RegionCoord {
            x: self.x.div_euclid(region_size_chunks),
            z: self.z.div_euclid(region_size_chunks),
        }
    }

    /// Return the local chunk index within its owning region (`0..region_size_chunks`).
    pub const fn local_in_region(self, region_size_chunks: i32) -> (u32, u32) {
        (
            self.x.rem_euclid(region_size_chunks) as u32,
            self.z.rem_euclid(region_size_chunks) as u32,
        )
    }
}

/// Horizontal simulation region coordinate (`R x R` chunks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RegionCoord {
    /// Region X index.
    pub x: i32,
    /// Region Z index.
    pub z: i32,
}

impl RegionCoord {
    /// Construct a new region coordinate.
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    /// 4-color checkerboard batch index in `0..4`.
    ///
    /// Any two distinct regions sharing the same color have Chebyshev distance >= 2,
    /// so they share neither a cardinal face nor a diagonal corner.
    pub const fn color(self) -> usize {
        ((self.x.rem_euclid(2) as usize) * 2) + (self.z.rem_euclid(2) as usize)
    }

    /// Chebyshev distance between two region coordinates.
    pub fn chebyshev_distance(self, other: Self) -> u32 {
        let dx = (self.x as i64 - other.x as i64).unsigned_abs();
        let dz = (self.z as i64 - other.z as i64).unsigned_abs();
        dx.max(dz) as u32
    }
}

impl fmt::Display for RegionCoord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "r({},{})", self.x, self.z)
    }
}

/// Integer block coordinate in world space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BlockPos {
    /// World X block coordinate.
    pub x: i32,
    /// World Y block coordinate.
    pub y: i32,
    /// World Z block coordinate.
    pub z: i32,
}

impl BlockPos {
    /// Construct a new block position.
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Owning chunk coordinate.
    pub const fn chunk(self) -> ChunkCoord {
        ChunkCoord {
            x: self.x.div_euclid(16),
            z: self.z.div_euclid(16),
        }
    }

    /// Local `(x, y, z)` coordinates inside the `16 x 16 x 16` chunk section.
    pub const fn section_local(self) -> (usize, usize, usize) {
        (
            self.x.rem_euclid(16) as usize,
            self.y.rem_euclid(16) as usize,
            self.z.rem_euclid(16) as usize,
        )
    }

    /// Chunk section Y index (`y.div_euclid(16)`).
    pub const fn section_y(self) -> i32 {
        self.y.div_euclid(16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_coords_map_euclid_correctly() {
        let pos = BlockPos::new(-1, -17, -16);
        assert_eq!(pos.chunk(), ChunkCoord::new(-1, -1));
        assert_eq!(pos.section_y(), -2);
        assert_eq!(pos.section_local(), (15, 15, 0));

        let c = ChunkCoord::new(-1, -9);
        assert_eq!(c.to_region(8), RegionCoord::new(-1, -2));
        assert_eq!(c.local_in_region(8), (7, 7));
    }

    #[test]
    fn four_color_checkerboard_has_no_adjacent_same_color() {
        for x1 in -6..=6 {
            for z1 in -6..=6 {
                let r1 = RegionCoord::new(x1, z1);
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        if dx == 0 && dz == 0 {
                            continue;
                        }
                        let r2 = RegionCoord::new(x1 + dx, z1 + dz);
                        assert_ne!(
                            r1.color(),
                            r2.color(),
                            "adjacent regions {r1} and {r2} collided on color {}",
                            r1.color()
                        );
                    }
                }
            }
        }
    }
}
