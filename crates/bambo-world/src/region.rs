//! Independently owned simulation region containing chunks, entities, scheduled ticks,
//! and local physics emitting deterministic deferred cross-region commands.

use crate::chunk::{BlockState, Chunk, blocks};
use crate::entity::Entity;
use bambo_core::{BlockPos, ChunkCoord, EntityId, RegionCoord};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap};

/// Scheduled block update entry ordered by target tick (min-heap).
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScheduledBlockTick {
    /// World tick number at which the update should fire.
    pub execute_at_tick: u64,
    /// Priority tie-breaker (lower executes first).
    pub priority: i32,
    /// World block position to update.
    pub pos: BlockPos,
}

impl Ord for ScheduledBlockTick {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse ordering so `BinaryHeap` pops the earliest tick first.
        other
            .execute_at_tick
            .cmp(&self.execute_at_tick)
            .then_with(|| other.priority.cmp(&self.priority))
            .then_with(|| self.pos.cmp(&other.pos))
    }
}

impl PartialOrd for ScheduledBlockTick {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Payload for an operation that crosses a region boundary.
#[derive(Debug, Clone)]
pub enum CrossRegionPayload {
    /// Modify a block owned by `target`.
    SetBlock {
        /// Target world block position.
        pos: BlockPos,
        /// Desired block state.
        state: BlockState,
    },
    /// Schedule a block tick in `target`.
    ScheduleTick {
        /// Target world block position.
        pos: BlockPos,
        /// Tick delay relative to current tick.
        delay_ticks: u64,
        /// Update priority.
        priority: i32,
    },
    /// Migrate an entity cleanly from `source` to `target`.
    MigrateEntity {
        /// Entity transferred out of the source region.
        entity: Box<Entity>,
    },
}

/// Deterministically ordered cross-region command emitted by a worker.
#[derive(Debug, Clone)]
pub struct CrossRegionCommand {
    /// Region that emitted this command.
    pub source: RegionCoord,
    /// Region that owns the target state.
    pub target: RegionCoord,
    /// Monotonic sequence number within `source` for the current tick.
    pub seq: u64,
    /// Command payload.
    pub payload: CrossRegionPayload,
}

/// An independently schedulable simulation region (`R x R` chunks).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Region {
    /// Region coordinate.
    pub coord: RegionCoord,
    /// Edge size in chunks.
    pub region_size_chunks: i32,
    /// Owned chunks keyed deterministically by chunk coordinate.
    pub chunks: BTreeMap<ChunkCoord, Chunk>,
    /// Owned entities keyed deterministically by entity ID.
    pub entities: BTreeMap<EntityId, Entity>,
    /// Scheduled block updates belonging to this region.
    pub scheduled_ticks: BinaryHeap<ScheduledBlockTick>,
    /// Marks whether this region has active simulation work or unsaved changes.
    pub dirty: bool,
    /// Total ticks simulated inside this region.
    pub ticks_simulated: u64,
}

impl Region {
    /// Create a new empty simulation region.
    pub fn new(coord: RegionCoord, region_size_chunks: i32) -> Self {
        Self {
            coord,
            region_size_chunks: region_size_chunks.max(1),
            chunks: BTreeMap::new(),
            entities: BTreeMap::new(),
            scheduled_ticks: BinaryHeap::new(),
            dirty: false,
            ticks_simulated: 0,
        }
    }

    /// Map a world block position to its owning region coordinate.
    pub fn region_for_block(&self, pos: BlockPos) -> RegionCoord {
        pos.chunk().to_region(self.region_size_chunks)
    }

    /// Read a block if owned by this region.
    pub fn get_block(&self, pos: BlockPos) -> Option<BlockState> {
        if self.region_for_block(pos) != self.coord {
            return None;
        }
        let chunk = self.chunks.get(&pos.chunk())?;
        let (lx, _, lz) = pos.section_local();
        Some(chunk.get_block(lx, pos.y, lz))
    }

    /// Set a block inside this region. Returns `false` if the block belongs to another region.
    pub fn set_block(&mut self, pos: BlockPos, state: BlockState) -> bool {
        if self.region_for_block(pos) != self.coord {
            return false;
        }
        let cc = pos.chunk();
        let chunk = self.chunks.entry(cc).or_insert_with(|| Chunk::new(cc));
        let (lx, _, lz) = pos.section_local();
        let prev = chunk.set_block(lx, pos.y, lz, state);
        if prev != state {
            self.dirty = true;
        }
        true
    }

    /// Schedule a local block update tick inside this region.
    pub fn schedule_tick(&mut self, pos: BlockPos, execute_at_tick: u64, priority: i32) {
        self.scheduled_ticks.push(ScheduledBlockTick {
            execute_at_tick,
            priority,
            pos,
        });
        self.dirty = true;
    }

    /// Whether this region currently has useful simulation work to perform.
    pub fn has_work(&self, current_tick: u64) -> bool {
        if !self.entities.is_empty() {
            return true;
        }
        if let Some(next) = self.scheduled_ticks.peek()
            && next.execute_at_tick <= current_tick
        {
            return true;
        }
        false
    }

    /// Run one local simulation step, mutating only owned state and returning any
    /// cross-region commands to be committed deterministically after the parallel wave.
    pub fn tick(&mut self, current_tick: u64) -> Vec<CrossRegionCommand> {
        let mut out_cmds = Vec::new();
        let mut seq = 0u64;
        let mut next_seq = || {
            let s = seq;
            seq += 1;
            s
        };

        // 1. Process due scheduled block updates (gravity, water spread, redstone).
        let mut due = Vec::new();
        while let Some(top) = self.scheduled_ticks.peek() {
            if top.execute_at_tick <= current_tick {
                if let Some(item) = self.scheduled_ticks.pop() {
                    due.push(item);
                }
            } else {
                break;
            }
        }

        for tick in due {
            let pos = tick.pos;
            let Some(state) = self.get_block(pos) else {
                continue;
            };

            if blocks::is_gravity(state) && pos.y > 0 {
                let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
                if self.get_block(below) == Some(blocks::AIR) {
                    self.set_block(pos, blocks::AIR);
                    self.set_block(below, state);
                    self.schedule_tick(below, current_tick + 1, 0);
                }
            } else if state == blocks::WATER {
                let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
                if pos.y > 0 && self.get_block(below) == Some(blocks::AIR) {
                    self.set_block(below, blocks::WATER);
                    self.schedule_tick(below, current_tick + 2, 1);
                } else {
                    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        let nb = BlockPos::new(pos.x + dx, pos.y, pos.z + dz);
                        let target_region = self.region_for_block(nb);
                        if target_region == self.coord {
                            if self.get_block(nb) == Some(blocks::AIR) {
                                self.set_block(nb, blocks::WATER);
                                self.schedule_tick(nb, current_tick + 2, 1);
                            }
                        } else {
                            out_cmds.push(CrossRegionCommand {
                                source: self.coord,
                                target: target_region,
                                seq: next_seq(),
                                payload: CrossRegionPayload::SetBlock {
                                    pos: nb,
                                    state: blocks::WATER,
                                },
                            });
                        }
                    }
                }
            } else if state == blocks::REDSTONE_LIT {
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let nb = BlockPos::new(pos.x + dx, pos.y, pos.z + dz);
                    let target_region = self.region_for_block(nb);
                    if target_region == self.coord {
                        if self.get_block(nb) == Some(blocks::REDSTONE_WIRE) {
                            self.set_block(nb, blocks::REDSTONE_LIT);
                            self.schedule_tick(nb, current_tick + 1, 0);
                        }
                    } else {
                        out_cmds.push(CrossRegionCommand {
                            source: self.coord,
                            target: target_region,
                            seq: next_seq(),
                            payload: CrossRegionPayload::SetBlock {
                                pos: nb,
                                state: blocks::REDSTONE_LIT,
                            },
                        });
                    }
                }
            }
        }

        // 2. Step entities and detect cross-region boundary crossings.
        let mut departing = Vec::new();
        for (&id, entity) in self.entities.iter_mut() {
            if !entity.active {
                continue;
            }
            entity.x += entity.vx;
            entity.y += entity.vy;
            entity.z += entity.vz;

            let block_x = entity.x.floor() as i32;
            let block_z = entity.z.floor() as i32;
            let cc = ChunkCoord::new(block_x.div_euclid(16), block_z.div_euclid(16));
            let target_region = cc.to_region(self.region_size_chunks);
            if target_region != self.coord {
                departing.push((id, target_region));
            }
        }

        for (id, target_region) in departing {
            if let Some(entity) = self.entities.remove(&id) {
                self.dirty = true;
                out_cmds.push(CrossRegionCommand {
                    source: self.coord,
                    target: target_region,
                    seq: next_seq(),
                    payload: CrossRegionPayload::MigrateEntity {
                        entity: Box::new(entity),
                    },
                });
            }
        }

        self.ticks_simulated += 1;
        out_cmds
    }

    /// Approximate heap bytes owned by this region's chunks.
    pub fn approx_chunk_heap_bytes(&self) -> usize {
        self.chunks.values().map(Chunk::approx_heap_bytes).sum()
    }
}
