//! Shared, edition-independent, region-parallel world engine for Bambo.Far.

pub mod chunk;
pub mod entity;
pub mod region;
pub mod world;

pub use chunk::{BlockState, Chunk, ChunkSection, blocks};
pub use entity::{Entity, EntityKind, ItemStack};
pub use region::{CrossRegionCommand, CrossRegionPayload, Region, ScheduledBlockTick};
pub use world::{World, WorldManager, WorldMetadata, WorldStats};
