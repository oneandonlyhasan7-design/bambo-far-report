//! Unified edition-independent entity representation.

use bambo_core::EntityId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Supported high-level entity categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntityKind {
    /// Connected player entity.
    Player,
    /// Hostile or passive mob.
    Mob,
    /// Dropped item entity.
    Item,
    /// Projectile entity.
    Projectile,
    /// Experience orb.
    ExperienceOrb,
}

/// Compact item stack for inventories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemStack {
    /// Namespaced item ID (e.g. `"minecraft:stone"`).
    pub item_id: String,
    /// Stack quantity.
    pub count: u8,
}

/// Shared simulation entity state (decoupled from network wire format).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entity {
    /// Engine-local unique entity ID.
    pub id: EntityId,
    /// Stable UUID for persistence and network protocols.
    pub uuid: Uuid,
    /// Entity classification.
    pub kind: EntityKind,
    /// Optional display/account name (set for players).
    pub name: Option<String>,
    /// World X position.
    pub x: f64,
    /// World Y position.
    pub y: f64,
    /// World Z position.
    pub z: f64,
    /// Velocity X (blocks/tick).
    pub vx: f64,
    /// Velocity Y (blocks/tick).
    pub vy: f64,
    /// Velocity Z (blocks/tick).
    pub vz: f64,
    /// Health points.
    pub health: f32,
    /// Simple inventory slot list (used for players/containers).
    pub inventory: Vec<Option<ItemStack>>,
    /// Whether this entity is active for ticking.
    pub active: bool,
}

impl Entity {
    /// Construct a new entity at `(x, y, z)`.
    pub fn new(id: EntityId, uuid: Uuid, kind: EntityKind, x: f64, y: f64, z: f64) -> Self {
        Self {
            id,
            uuid,
            kind,
            name: None,
            x,
            y,
            z,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            health: 20.0,
            inventory: Vec::new(),
            active: true,
        }
    }

    /// Construct a player entity with a 36-slot inventory.
    pub fn player(id: EntityId, uuid: Uuid, name: String, x: f64, y: f64, z: f64) -> Self {
        let mut e = Self::new(id, uuid, EntityKind::Player, x, y, z);
        e.name = Some(name);
        e.inventory = vec![None; 36];
        e
    }
}
