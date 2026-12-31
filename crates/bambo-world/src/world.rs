//! Multi-world registry sharing a single global `RegionScheduler`.

use crate::chunk::{Chunk, blocks};
use crate::entity::Entity;
use crate::region::{CrossRegionCommand, CrossRegionPayload, Region};
use bambo_core::{BamboError, BamboResult, BlockPos, ChunkCoord, EntityId, RegionCoord, WorldId};
use bambo_metrics::EngineMetrics;
use bambo_scheduler::RegionScheduler;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::Instant;

/// Persistent metadata describing an independent world.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldMetadata {
    /// World numeric ID.
    pub id: WorldId,
    /// Human-readable world name.
    pub name: String,
    /// Region edge length in chunks.
    pub region_size_chunks: i32,
    /// Current world simulation tick counter.
    pub tick: u64,
    /// Default spawn block position.
    pub spawn: BlockPos,
    /// Scheduling priority weight (higher = more urgent).
    pub priority: u8,
}

/// Live summary statistics for a world.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldStats {
    /// World numeric ID.
    pub id: WorldId,
    /// World name.
    pub name: String,
    /// Current tick number.
    pub tick: u64,
    /// Loaded regions count.
    pub regions: usize,
    /// Loaded chunks count.
    pub chunks: usize,
    /// Total entities count.
    pub entities: usize,
    /// Approximate heap bytes used by chunk sections.
    pub chunk_heap_bytes: usize,
}

/// An independent simulation world owning a region map.
pub struct World {
    /// World metadata.
    pub meta: WorldMetadata,
    /// Region registry keyed by region coordinate.
    pub regions: BTreeMap<RegionCoord, Region>,
    next_entity_id: u64,
}

impl World {
    /// Create a new empty world.
    pub fn new(id: WorldId, name: String, region_size_chunks: i32) -> Self {
        Self {
            meta: WorldMetadata {
                id,
                name,
                region_size_chunks: region_size_chunks.max(1),
                tick: 0,
                spawn: BlockPos::new(0, 4, 0),
                priority: 1,
            },
            regions: BTreeMap::new(),
            next_entity_id: 1,
        }
    }

    /// Allocate a new unique entity ID in this world.
    pub fn allocate_entity_id(&mut self) -> EntityId {
        let id = EntityId(self.next_entity_id);
        self.next_entity_id += 1;
        id
    }

    /// Ensure a region exists and return a mutable reference to it.
    pub fn ensure_region(&mut self, coord: RegionCoord) -> &mut Region {
        let rsz = self.meta.region_size_chunks;
        self.regions
            .entry(coord)
            .or_insert_with(|| Region::new(coord, rsz))
    }

    /// Ensure a chunk exists (generating deterministic flat terrain if absent).
    pub fn ensure_chunk(&mut self, chunk_coord: ChunkCoord) {
        let rc = chunk_coord.to_region(self.meta.region_size_chunks);
        let region = self.ensure_region(rc);
        region
            .chunks
            .entry(chunk_coord)
            .or_insert_with(|| Chunk::generate_flat(chunk_coord));
    }

    /// Spawn an entity into its owning region.
    pub fn spawn_entity(&mut self, entity: Entity) {
        let cc = ChunkCoord::new(
            (entity.x.floor() as i32).div_euclid(16),
            (entity.z.floor() as i32).div_euclid(16),
        );
        let rc = cc.to_region(self.meta.region_size_chunks);
        let region = self.ensure_region(rc);
        region.entities.insert(entity.id, entity);
        region.dirty = true;
    }

    /// Remove an entity by ID from whichever region owns it.
    pub fn remove_entity(&mut self, id: EntityId) -> Option<Entity> {
        for region in self.regions.values_mut() {
            if let Some(e) = region.entities.remove(&id) {
                region.dirty = true;
                return Some(e);
            }
        }
        None
    }

    /// Set a block anywhere in the world (creating the region/chunk if needed).
    pub fn set_block(&mut self, pos: BlockPos, state: crate::chunk::BlockState) {
        let rc = pos.chunk().to_region(self.meta.region_size_chunks);
        let region = self.ensure_region(rc);
        region.set_block(pos, state);
    }

    /// Read a block anywhere in the world if loaded.
    pub fn get_block(&self, pos: BlockPos) -> Option<crate::chunk::BlockState> {
        let rc = pos.chunk().to_region(self.meta.region_size_chunks);
        self.regions.get(&rc)?.get_block(pos)
    }

    /// Compute current world summary statistics.
    pub fn stats(&self) -> WorldStats {
        let mut chunks = 0usize;
        let mut entities = 0usize;
        let mut chunk_heap_bytes = 0usize;
        for r in self.regions.values() {
            chunks += r.chunks.len();
            entities += r.entities.len();
            chunk_heap_bytes += r.approx_chunk_heap_bytes();
        }
        WorldStats {
            id: self.meta.id,
            name: self.meta.name.clone(),
            tick: self.meta.tick,
            regions: self.regions.len(),
            chunks,
            entities,
            chunk_heap_bytes,
        }
    }

    /// Execute one parallel tick across all active regions using the shared `RegionScheduler`.
    ///
    /// Regions are temporarily moved out of the map (safe ownership transfer, zero `unsafe`,
    /// zero global world mutex held during worker execution), executed in 4 conflict-free
    /// color waves, returned, and then all emitted `CrossRegionCommand`s are sorted
    /// deterministically by `(source.x, source.z, seq)` and committed.
    pub fn tick_parallel(
        &mut self,
        scheduler: &RegionScheduler,
        metrics: &EngineMetrics,
    ) -> BamboResult<usize> {
        let current_tick = self.meta.tick;

        // Dirty/active filter: skip completely idle regions to avoid wasted CPU!
        let active_coords: Vec<RegionCoord> = self
            .regions
            .iter()
            .filter(|(_, r)| r.has_work(current_tick))
            .map(|(&c, _)| c)
            .collect();

        if active_coords.is_empty() {
            self.meta.tick += 1;
            return Ok(0);
        }

        let mut extracted = Vec::with_capacity(active_coords.len());
        for c in active_coords {
            if let Some(region) = self.regions.remove(&c) {
                extracted.push((c, region));
            }
        }

        let results = scheduler.execute_regions_colored(
            extracted,
            move |_coord, mut region, _worker_id| {
                let cmds = region.tick(current_tick);
                (region, cmds)
            },
        )?;

        let mut all_cmds: Vec<CrossRegionCommand> = Vec::new();
        let mut simulated = 0usize;
        for res in results {
            match res {
                Ok((coord, (region, mut cmds))) => {
                    self.regions.insert(coord, region);
                    all_cmds.append(&mut cmds);
                    simulated += 1;
                }
                Err(_panic_msg) => {
                    // Isolated panic counted by scheduler metrics.
                }
            }
        }

        // Deterministic commit ordering by (source_x, source_z, seq).
        all_cmds.sort_by_key(|c| (c.source.x, c.source.z, c.seq));
        let cmd_count = all_cmds.len() as u64;
        for cmd in all_cmds {
            let target_region = self.ensure_region(cmd.target);
            match cmd.payload {
                CrossRegionPayload::SetBlock { pos, state } => {
                    if matches!(target_region.get_block(pos), None | Some(blocks::AIR))
                        || state == blocks::REDSTONE_LIT
                    {
                        target_region.set_block(pos, state);
                        target_region.schedule_tick(pos, current_tick + 1, 0);
                    }
                }
                CrossRegionPayload::ScheduleTick {
                    pos,
                    delay_ticks,
                    priority,
                } => {
                    target_region.schedule_tick(pos, current_tick + delay_ticks, priority);
                }
                CrossRegionPayload::MigrateEntity { entity } => {
                    target_region.entities.insert(entity.id, *entity);
                    target_region.dirty = true;
                }
            }
        }
        metrics
            .cross_region_cmds_total
            .fetch_add(cmd_count, Ordering::Relaxed);

        self.meta.tick += 1;
        Ok(simulated)
    }
}

/// Manages multiple independent worlds sharing one global `RegionScheduler`.
pub struct WorldManager {
    worlds: RwLock<BTreeMap<WorldId, World>>,
    next_world_id: RwLock<u32>,
    scheduler: Arc<RegionScheduler>,
    metrics: Arc<EngineMetrics>,
}

impl WorldManager {
    /// Create a multi-world manager backed by a shared global scheduler.
    pub fn new(scheduler: Arc<RegionScheduler>, metrics: Arc<EngineMetrics>) -> Self {
        Self {
            worlds: RwLock::new(BTreeMap::new()),
            next_world_id: RwLock::new(1),
            scheduler,
            metrics,
        }
    }

    /// Create and register a new world.
    pub fn create_world(&self, name: impl Into<String>, region_size_chunks: i32) -> WorldId {
        let mut next = self.next_world_id.write().unwrap_or_else(|e| e.into_inner());
        let id = WorldId(*next);
        *next += 1;
        drop(next);

        let mut worlds = self.worlds.write().unwrap_or_else(|e| e.into_inner());
        worlds.insert(id, World::new(id, name.into(), region_size_chunks));
        id
    }

    /// Run a closure with mutable access to a world by ID.
    pub fn with_world_mut<T>(
        &self,
        id: WorldId,
        f: impl FnOnce(&mut World) -> T,
    ) -> BamboResult<T> {
        let mut worlds = self.worlds.write().unwrap_or_else(|e| e.into_inner());
        let world = worlds
            .get_mut(&id)
            .ok_or_else(|| BamboError::NotFound(format!("world {id}")))?;
        Ok(f(world))
    }

    /// Find the first world by name.
    pub fn find_by_name(&self, name: &str) -> Option<WorldId> {
        let worlds = self.worlds.read().unwrap_or_else(|e| e.into_inner());
        worlds
            .values()
            .find(|w| w.meta.name == name)
            .map(|w| w.meta.id)
    }

    /// Advance all worlds by one parallel simulation tick and update global metrics.
    pub fn tick_all(&self) -> BamboResult<usize> {
        let start = Instant::now();
        let mut total_regions = 0usize;
        let mut total_chunks = 0usize;
        let mut total_entities = 0usize;
        let mut simulated_regions = 0usize;

        {
            let mut worlds = self.worlds.write().unwrap_or_else(|e| e.into_inner());
            for world in worlds.values_mut() {
                simulated_regions += world.tick_parallel(&self.scheduler, &self.metrics)?;
                let st = world.stats();
                total_regions += st.regions;
                total_chunks += st.chunks;
                total_entities += st.entities;
            }
        }

        self.metrics
            .loaded_regions
            .store(total_regions as u64, Ordering::Relaxed);
        self.metrics
            .loaded_chunks
            .store(total_chunks as u64, Ordering::Relaxed);
        self.metrics
            .entity_count
            .store(total_entities as u64, Ordering::Relaxed);
        self.metrics.record_tick(start.elapsed().as_micros() as u64);
        Ok(simulated_regions)
    }

    /// Return snapshots of all registered worlds.
    pub fn list_stats(&self) -> Vec<WorldStats> {
        let worlds = self.worlds.read().unwrap_or_else(|e| e.into_inner());
        worlds.values().map(World::stats).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bambo_core::SchedulerKind;
    use uuid::Uuid;

    #[test]
    fn cross_region_entity_migration_preserves_exact_count() {
        let metrics = Arc::new(EngineMetrics::new());
        let sched =
            Arc::new(RegionScheduler::new(SchedulerKind::WorkStealing, 4, 256, Arc::clone(&metrics)).unwrap());
        let mut world = World::new(WorldId(1), "test".into(), 2); // region = 32x32 blocks

        // Spawn entities straddling region boundary x=32 heading +X and -X simultaneously.
        for i in 0..40 {
            let id = world.allocate_entity_id();
            let mut e = Entity::new(id, Uuid::new_v4(), crate::EntityKind::Mob, 31.5, 4.0, (i * 2) as f64);
            e.vx = 1.0;
            world.spawn_entity(e);

            let id2 = world.allocate_entity_id();
            let mut e2 = Entity::new(id2, Uuid::new_v4(), crate::EntityKind::Mob, 32.5, 4.0, (i * 2) as f64);
            e2.vx = -1.0;
            world.spawn_entity(e2);
        }

        assert_eq!(world.stats().entities, 80);
        for _ in 0..5 {
            world.tick_parallel(&sched, &metrics).unwrap();
        }
        assert_eq!(world.stats().entities, 80);
        assert!(metrics.cross_region_cmds_total.load(Ordering::Relaxed) >= 80);
    }

    #[test]
    fn gravity_and_cross_region_water_spread_work() {
        let metrics = Arc::new(EngineMetrics::new());
        let sched =
            Arc::new(RegionScheduler::new(SchedulerKind::WorkStealing, 2, 128, Arc::clone(&metrics)).unwrap());
        let mut world = World::new(WorldId(1), "physics".into(), 1); // region = 16x16 blocks

        // Sand drops from y=5 to y=4.
        let top = BlockPos::new(2, 5, 2);
        let below = BlockPos::new(2, 4, 2);
        world.set_block(top, blocks::SAND);
        world.set_block(below, blocks::AIR);
        world.ensure_region(top.chunk().to_region(1)).schedule_tick(top, 0, 0);

        // Water right on region edge x=15 (on solid stone floor) spreads across boundary into x=16 (region 1,0).
        let floor = BlockPos::new(15, 3, 4);
        let edge = BlockPos::new(15, 4, 4);
        let neighbor = BlockPos::new(16, 4, 4);
        world.set_block(floor, blocks::STONE);
        world.set_block(edge, blocks::WATER);
        world.set_block(neighbor, blocks::AIR);
        world.ensure_region(edge.chunk().to_region(1)).schedule_tick(edge, 0, 0);

        world.tick_parallel(&sched, &metrics).unwrap();
        assert_eq!(world.get_block(top), Some(blocks::AIR));
        assert_eq!(world.get_block(below), Some(blocks::SAND));
        assert_eq!(world.get_block(neighbor), Some(blocks::WATER));
    }
}
