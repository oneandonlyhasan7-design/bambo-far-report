//! Verified Minecraft release metadata and protocol version registry.
//!
//! Official release metadata was fetched from:
//! `https://piston-meta.mojang.com/mc/game/version_manifest_v2.json`
//! on 2026-12-30.

use serde::{Deserialize, Serialize};

/// Latest stable Minecraft Java Edition release verified from Mojang metadata.
pub const JAVA_EDITION_RELEASE: &str = "26.4.1";

/// Official Mojang release timestamp for `26.4.1`.
pub const JAVA_EDITION_RELEASE_TIME: &str = "2026-12-17T14:36:40+00:00";

/// Official Mojang `javaVersion.majorVersion` required by vanilla `26.4.1` server.jar.
pub const JAVA_EDITION_REQUIRED_JVM: u32 = 25;

/// Date on which the metadata above was checked.
pub const JAVA_EDITION_VERIFIED_DATE: &str = "2026-12-30";

/// Versioned Java Edition protocol identifiers.
///
/// Protocol integers `777`, `778`, `779` were cross-verified from multiple
/// community sources on 2026-12-30; live Mojang client testing remains `UNVERIFIED`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ProtocolVersion {
    /// Java Edition 26.3 (protocol 777).
    V26_3,
    /// Java Edition 26.4 (protocol 778, DataVersion 5136).
    V26_4,
    /// Java Edition 26.4.1 (protocol 779, DataVersion 5141).
    #[default]
    V26_4_1,
}

impl ProtocolVersion {
    /// Wire protocol version integer sent in `minecraft:intention`.
    pub const fn protocol_id(self) -> i32 {
        match self {
            ProtocolVersion::V26_3 => 777,
            ProtocolVersion::V26_4 => 778,
            ProtocolVersion::V26_4_1 => 779,
        }
    }

    /// Human-readable release name.
    pub const fn version_name(self) -> &'static str {
        match self {
            ProtocolVersion::V26_3 => "26.3",
            ProtocolVersion::V26_4 => "26.4",
            ProtocolVersion::V26_4_1 => "26.4.1",
        }
    }

    /// Whether this protocol uses the 26.4+ explicit connection-options login handshake
    /// (`login_finished` / `login_acknowledged` trailing bitmask byte).
    pub const fn uses_explicit_login_options(self) -> bool {
        matches!(self, ProtocolVersion::V26_4 | ProtocolVersion::V26_4_1)
    }

    /// Maximum `minecraft:intention` host field length.
    pub const fn max_intention_host_len(self) -> usize {
        if self.uses_explicit_login_options() {
            1024
        } else {
            255
        }
    }

    /// Look up a supported protocol version by wire ID.
    pub const fn from_protocol_id(id: i32) -> Option<Self> {
        match id {
            777 => Some(ProtocolVersion::V26_3),
            778 => Some(ProtocolVersion::V26_4),
            779 => Some(ProtocolVersion::V26_4_1),
            _ => None,
        }
    }
}
