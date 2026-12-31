//! Core types, errors, resource profiles, and Linux cgroup/memory introspection
//! for the Bambo.Far engine.
//!
//! All functionality in this crate is strictly safe Rust (`unsafe_code = "forbid"`).

pub mod error;
pub mod ids;
pub mod profile;
pub mod system;
pub mod version;

pub use error::{BamboError, BamboResult};
pub use ids::{BlockPos, ChunkCoord, EntityId, RegionCoord, WorldId};
pub use profile::{ResourceBudget, ResourceProfile, SchedulerKind};
pub use system::{SystemResources, detect_resources};
pub use version::{
    JAVA_EDITION_RELEASE, JAVA_EDITION_RELEASE_TIME, JAVA_EDITION_REQUIRED_JVM,
    JAVA_EDITION_VERIFIED_DATE, ProtocolVersion,
};
