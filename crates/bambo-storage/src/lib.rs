//! Crash-safe, integrity-verified persistence for Bambo.Far.
//!
//! Uses a custom `BFRG` v1 binary format for regions:
//! - 4-byte magic: `b"BFRG"`
//! - 2-byte little-endian format version (`1`)
//! - 2-byte little-endian flags (`0x0001` = zlib compressed)
//! - 4-byte little-endian uncompressed length (capped at 64 MiB on decode)
//! - 4-byte little-endian stored payload length
//! - 4-byte little-endian CRC32 of the uncompressed payload
//!
//! All writes use write-to-temp -> `sync_all()` -> atomic `rename()` -> parent dir `sync_all()`.

use bambo_core::{BamboError, BamboResult, RegionCoord};
use bambo_metrics::EngineMetrics;
use bambo_world::{Entity, Region, World, WorldMetadata};
use crc32fast::Hasher;
use crossbeam_channel::{Sender, TrySendError, bounded};
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use uuid::Uuid;

const MAGIC: &[u8; 4] = b"BFRG";
const FORMAT_VERSION: u16 = 1;
const FLAG_ZLIB: u16 = 0x0001;
const HEADER_LEN: usize = 20;
const MAX_UNCOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Compute CRC32 checksum of a byte slice.
pub fn crc32(data: &[u8]) -> u32 {
    let mut h = Hasher::new();
    h.update(data);
    h.finalize()
}

/// Atomically write bytes to `target` with file fsync, rename, and parent directory fsync.
pub fn atomic_write(target: &Path, bytes: &[u8]) -> BamboResult<()> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}.{}",
        target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file"),
        std::process::id(),
        seq
    );
    let tmp_path = parent.join(tmp_name);

    {
        let mut f = File::create(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
struct RegionSnapshot {
    coord: RegionCoord,
    region_size_chunks: i32,
    chunks: Vec<bambo_world::Chunk>,
    entities: Vec<Entity>,
    scheduled_ticks: Vec<bambo_world::ScheduledBlockTick>,
    ticks_simulated: u64,
}

impl RegionSnapshot {
    fn from_region(region: &Region) -> Self {
        Self {
            coord: region.coord,
            region_size_chunks: region.region_size_chunks,
            chunks: region.chunks.values().cloned().collect(),
            entities: region.entities.values().cloned().collect(),
            scheduled_ticks: region.scheduled_ticks.iter().cloned().collect(),
            ticks_simulated: region.ticks_simulated,
        }
    }

    fn into_region(self) -> Region {
        let mut region = Region::new(self.coord, self.region_size_chunks);
        for chunk in self.chunks {
            region.chunks.insert(chunk.coord, chunk);
        }
        for entity in self.entities {
            region.entities.insert(entity.id, entity);
        }
        for tick in self.scheduled_ticks {
            region.scheduled_ticks.push(tick);
        }
        region.ticks_simulated = self.ticks_simulated;
        region.dirty = false;
        region
    }
}

/// Encode a `Region` into `BFRG` v1 binary format with optional zlib compression and CRC32.
pub fn encode_region(region: &Region, compress: bool) -> BamboResult<Vec<u8>> {
    let snap = RegionSnapshot::from_region(region);
    let raw = serde_json::to_vec(&snap)
        .map_err(|e| BamboError::Storage(format!("region serialize failed: {e}")))?;
    if raw.len() > MAX_UNCOMPRESSED_BYTES {
        return Err(BamboError::Storage(format!(
            "region payload exceeds max size ({} bytes)",
            raw.len()
        )));
    }
    let checksum = crc32(&raw);
    let (flags, payload) = if compress {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(&raw)?;
        (FLAG_ZLIB, enc.finish()?)
    } else {
        (0u16, raw.clone())
    };

    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&checksum.to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Decode and strictly verify a `BFRG` v1 binary region buffer.
pub fn decode_region(bytes: &[u8]) -> BamboResult<Region> {
    if bytes.len() < HEADER_LEN {
        return Err(BamboError::Storage("truncated BFRG header".into()));
    }
    if &bytes[0..4] != MAGIC {
        return Err(BamboError::Storage("invalid BFRG magic bytes".into()));
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != FORMAT_VERSION {
        return Err(BamboError::Storage(format!(
            "unsupported BFRG format version {version}"
        )));
    }
    let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
    let uncompressed_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let stored_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    let expected_crc = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);

    if uncompressed_len > MAX_UNCOMPRESSED_BYTES {
        return Err(BamboError::Storage(
            "BFRG uncompressed size exceeds safety limit".into(),
        ));
    }
    if bytes.len() < HEADER_LEN + stored_len || bytes.len() != HEADER_LEN + stored_len {
        return Err(BamboError::Storage("BFRG payload length mismatch".into()));
    }

    let payload = &bytes[HEADER_LEN..];
    let raw = if flags & FLAG_ZLIB != 0 {
        let mut decoder = ZlibDecoder::new(payload).take((MAX_UNCOMPRESSED_BYTES + 1) as u64);
        let mut buf = Vec::with_capacity(uncompressed_len.min(1024 * 1024));
        decoder
            .read_to_end(&mut buf)
            .map_err(|e| BamboError::Storage(format!("zlib decode failed: {e}")))?;
        buf
    } else {
        payload.to_vec()
    };

    if raw.len() != uncompressed_len {
        return Err(BamboError::Storage(
            "BFRG uncompressed length mismatch".into(),
        ));
    }
    let actual_crc = crc32(&raw);
    if actual_crc != expected_crc {
        return Err(BamboError::Storage(format!(
            "BFRG CRC32 mismatch: expected {expected_crc:#010x}, got {actual_crc:#010x}"
        )));
    }

    let snap: RegionSnapshot = serde_json::from_slice(&raw)
        .map_err(|e| BamboError::Storage(format!("region deserialize failed: {e}")))?;
    Ok(snap.into_region())
}

/// On-disk checksummed envelope for JSON metadata/player files.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChecksummedEnvelope {
    crc32: u32,
    payload_json: String,
}

fn write_checksummed_json<T: Serialize>(path: &Path, value: &T) -> BamboResult<usize> {
    let payload_json = serde_json::to_string_pretty(value)
        .map_err(|e| BamboError::Storage(format!("json encode failed: {e}")))?;
    let env = ChecksummedEnvelope {
        crc32: crc32(payload_json.as_bytes()),
        payload_json,
    };
    let bytes = serde_json::to_vec_pretty(&env)
        .map_err(|e| BamboError::Storage(format!("envelope encode failed: {e}")))?;
    atomic_write(path, &bytes)?;
    Ok(bytes.len())
}

fn read_checksummed_json<T: for<'de> Deserialize<'de>>(path: &Path) -> BamboResult<T> {
    let bytes = fs::read(path)?;
    let env: ChecksummedEnvelope = serde_json::from_slice(&bytes)
        .map_err(|e| BamboError::Storage(format!("envelope decode failed: {e}")))?;
    let actual = crc32(env.payload_json.as_bytes());
    if actual != env.crc32 {
        return Err(BamboError::Storage(format!(
            "metadata CRC32 mismatch in {}",
            path.display()
        )));
    }
    serde_json::from_str(&env.payload_json)
        .map_err(|e| BamboError::Storage(format!("json decode failed: {e}")))
}

/// Filesystem-backed storage store for a Bambo.Far data directory.
#[derive(Debug, Clone)]
pub struct FileStorage {
    root: PathBuf,
    compress: bool,
}

impl FileStorage {
    /// Open or create a storage root directory.
    pub fn open(root: impl Into<PathBuf>, compress: bool) -> BamboResult<Self> {
        let root = root.into();
        fs::create_dir_all(root.join("worlds"))?;
        fs::create_dir_all(root.join("players"))?;
        Ok(Self { root, compress })
    }

    /// Return the root storage path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn world_dir(&self, world_name: &str) -> PathBuf {
        self.root.join("worlds").join(sanitize_name(world_name))
    }

    fn region_path(&self, world_name: &str, coord: RegionCoord) -> PathBuf {
        self.world_dir(world_name)
            .join("regions")
            .join(format!("r.{}.{}.bfrg", coord.x, coord.z))
    }

    /// Save world metadata atomically with CRC32 envelope.
    pub fn save_world_metadata(&self, meta: &WorldMetadata) -> BamboResult<usize> {
        let path = self.world_dir(&meta.name).join("world.json");
        write_checksummed_json(&path, meta)
    }

    /// Load world metadata verifying CRC32 envelope.
    pub fn load_world_metadata(&self, world_name: &str) -> BamboResult<WorldMetadata> {
        let path = self.world_dir(world_name).join("world.json");
        read_checksummed_json(&path)
    }

    /// Save a single region atomically as `BFRG` v1.
    pub fn save_region(&self, world_name: &str, region: &Region) -> BamboResult<usize> {
        let encoded = encode_region(region, self.compress)?;
        let path = self.region_path(world_name, region.coord);
        atomic_write(&path, &encoded)?;
        Ok(encoded.len())
    }

    /// Load and verify a single region from `BFRG` v1.
    pub fn load_region(&self, world_name: &str, coord: RegionCoord) -> BamboResult<Region> {
        let path = self.region_path(world_name, coord);
        let bytes = fs::read(path)?;
        decode_region(&bytes)
    }

    /// Save player entity/inventory data atomically with CRC32 envelope.
    pub fn save_player(&self, entity: &Entity) -> BamboResult<usize> {
        let path = self
            .root
            .join("players")
            .join(format!("{}.json", entity.uuid));
        write_checksummed_json(&path, entity)
    }

    /// Load player entity/inventory data verifying CRC32 envelope.
    pub fn load_player(&self, uuid: Uuid) -> BamboResult<Entity> {
        let path = self.root.join("players").join(format!("{uuid}.json"));
        read_checksummed_json(&path)
    }

    /// Save a full world (metadata + all dirty regions) synchronously.
    pub fn save_world(&self, world: &mut World) -> BamboResult<(usize, usize)> {
        let mut bytes_written = self.save_world_metadata(&world.meta)?;
        let mut saved_regions = 0usize;
        for region in world.regions.values_mut() {
            if region.dirty {
                bytes_written += self.save_region(&world.meta.name, region)?;
                region.dirty = false;
                saved_regions += 1;
            }
        }
        Ok((saved_regions, bytes_written))
    }

    /// List world names present on disk.
    pub fn list_worlds(&self) -> BamboResult<Vec<String>> {
        let dir = self.root.join("worlds");
        let mut names = Vec::new();
        if dir.exists() {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if entry.file_type()?.is_dir()
                    && let Some(name) = entry.file_name().to_str()
                {
                    names.push(name.to_string());
                }
            }
        }
        names.sort();
        Ok(names)
    }
}

enum WriteCommand {
    SaveRegion {
        world_name: String,
        region: Box<Region>,
        ack: Sender<BamboResult<usize>>,
    },
    Shutdown,
}

/// Receipt returned by [`AsyncStorageWriter::enqueue_region`]; call `wait()` for durability.
pub struct SaveReceipt {
    rx: crossbeam_channel::Receiver<BamboResult<usize>>,
}

impl SaveReceipt {
    /// Block until the region file has been atomically written and fsynced.
    pub fn wait(self) -> BamboResult<usize> {
        self.rx
            .recv()
            .map_err(|_| BamboError::Storage("storage writer stopped before ack".into()))?
    }
}

/// Bounded background persistence writer with explicit durability acknowledgements.
pub struct AsyncStorageWriter {
    tx: Sender<WriteCommand>,
    handle: Option<JoinHandle<()>>,
}

impl AsyncStorageWriter {
    /// Spawn a background writer thread with bounded channel capacity.
    pub fn start(
        storage: FileStorage,
        queue_capacity: usize,
        metrics: Arc<EngineMetrics>,
    ) -> BamboResult<Self> {
        let (tx, rx) = bounded::<WriteCommand>(queue_capacity.max(1));
        let handle = thread::Builder::new()
            .name("bambo-storage".into())
            .spawn(move || {
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        WriteCommand::SaveRegion {
                            world_name,
                            region,
                            ack,
                        } => {
                            let res = storage.save_region(&world_name, &region);
                            if let Ok(bytes) = &res {
                                metrics
                                    .storage_bytes_written
                                    .fetch_add(*bytes as u64, Ordering::Relaxed);
                                metrics
                                    .storage_saves_total
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                            let _ = ack.send(res);
                        }
                        WriteCommand::Shutdown => break,
                    }
                }
            })
            .map_err(|e| BamboError::Storage(format!("failed to spawn storage thread: {e}")))?;

        Ok(Self {
            tx,
            handle: Some(handle),
        })
    }

    /// Enqueue a region save without blocking simulation unless the queue is full (backpressure).
    pub fn enqueue_region(&self, world_name: String, region: Region) -> BamboResult<SaveReceipt> {
        let (ack_tx, ack_rx) = bounded(1);
        match self.tx.try_send(WriteCommand::SaveRegion {
            world_name,
            region: Box::new(region),
            ack: ack_tx,
        }) {
            Ok(()) => Ok(SaveReceipt { rx: ack_rx }),
            Err(TrySendError::Full(_)) => Err(BamboError::Storage(
                "storage write queue is full (backpressure applied)".into(),
            )),
            Err(TrySendError::Disconnected(_)) => {
                Err(BamboError::Storage("storage writer is shut down".into()))
            }
        }
    }

    /// Drain pending writes and join the background thread cleanly.
    pub fn shutdown(mut self) {
        let _ = self.tx.send(WriteCommand::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Entry inside a verified backup manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupFileEntry {
    /// Relative path inside the backup directory.
    pub rel_path: String,
    /// File length in bytes.
    pub size_bytes: u64,
    /// CRC32 checksum of file bytes.
    pub crc32: u32,
}

/// Manifest generated by [`create_backup`] and verified by [`restore_backup`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupManifest {
    /// Manifest format version.
    pub version: u32,
    /// List of backed-up files with checksums.
    pub files: Vec<BackupFileEntry>,
}

/// Copy `src_dir` into `dest_dir` and write a CRC32-verified `backup-manifest.json`.
pub fn create_backup(src_dir: &Path, dest_dir: &Path) -> BamboResult<BackupManifest> {
    if !src_dir.exists() {
        return Err(BamboError::NotFound(format!(
            "source directory does not exist: {}",
            src_dir.display()
        )));
    }
    fs::create_dir_all(dest_dir)?;
    let mut files = Vec::new();
    copy_dir_recursive(src_dir, src_dir, dest_dir, &mut files)?;
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let manifest = BackupManifest { version: 1, files };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| BamboError::Storage(format!("manifest encode failed: {e}")))?;
    atomic_write(&dest_dir.join("backup-manifest.json"), &manifest_bytes)?;
    Ok(manifest)
}

/// Verify every file in `backup_dir` against `backup-manifest.json` and restore to `target_dir`.
pub fn restore_backup(backup_dir: &Path, target_dir: &Path) -> BamboResult<usize> {
    let manifest_bytes = fs::read(backup_dir.join("backup-manifest.json"))?;
    let manifest: BackupManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| BamboError::Storage(format!("manifest decode failed: {e}")))?;

    // Verify all checksums BEFORE overwriting anything in target_dir.
    for entry in &manifest.files {
        if entry.rel_path.contains("..") || Path::new(&entry.rel_path).is_absolute() {
            return Err(BamboError::Security(format!(
                "unsafe path in backup manifest: {}",
                entry.rel_path
            )));
        }
        let src = backup_dir.join(&entry.rel_path);
        let data = fs::read(&src)?;
        if data.len() as u64 != entry.size_bytes {
            return Err(BamboError::Storage(format!(
                "backup size mismatch for {}",
                entry.rel_path
            )));
        }
        if crc32(&data) != entry.crc32 {
            return Err(BamboError::Storage(format!(
                "backup CRC32 mismatch for {}",
                entry.rel_path
            )));
        }
    }

    fs::create_dir_all(target_dir)?;
    for entry in &manifest.files {
        let src = backup_dir.join(&entry.rel_path);
        let dst = target_dir.join(&entry.rel_path);
        let data = fs::read(&src)?;
        atomic_write(&dst, &data)?;
    }
    Ok(manifest.files.len())
}

fn copy_dir_recursive(
    base: &Path,
    cur: &Path,
    dest_base: &Path,
    entries: &mut Vec<BackupFileEntry>,
) -> BamboResult<()> {
    for entry in fs::read_dir(cur)? {
        let entry = entry?;
        let path = entry.path();
        if path.file_name().and_then(|s| s.to_str()) == Some("backup-manifest.json") {
            continue;
        }
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(base, &path, dest_base, entries)?;
        } else if entry.file_type()?.is_file() {
            let rel = path
                .strip_prefix(base)
                .map_err(|e| BamboError::Storage(e.to_string()))?;
            let data = fs::read(&path)?;
            let dest = dest_base.join(rel);
            atomic_write(&dest, &data)?;
            entries.push(BackupFileEntry {
                rel_path: rel.to_string_lossy().replace('\\', "/"),
                size_bytes: data.len() as u64,
                crc32: crc32(&data),
            });
        }
    }
    Ok(())
}

fn sanitize_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bambo_core::{BlockPos, ChunkCoord};
    use bambo_world::{Chunk, blocks};

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "bambo-storage-test-{}-{}-{}",
            tag,
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn bfrg_round_trips_and_detects_corruption() {
        let mut region = Region::new(RegionCoord::new(1, -2), 8);
        region
            .chunks
            .insert(ChunkCoord::new(8, -16), Chunk::generate_flat(ChunkCoord::new(8, -16)));
        region.set_block(BlockPos::new(130, 5, -250), blocks::SAND);

        let mut encoded = encode_region(&region, true).unwrap();
        let decoded = decode_region(&encoded).unwrap();
        assert_eq!(decoded.coord, region.coord);
        assert_eq!(
            decoded.get_block(BlockPos::new(130, 5, -250)),
            Some(blocks::SAND)
        );

        // Flip a byte in the CRC field -> must reject!
        encoded[16] ^= 0xFF;
        assert!(decode_region(&encoded).is_err());

        // Truncate header -> must reject!
        assert!(decode_region(&encoded[..8]).is_err());
    }

    #[test]
    fn async_writer_and_backup_restore_verify_integrity() {
        let dir = temp_dir("async");
        let backup_dir = temp_dir("backup");
        let restore_dir = temp_dir("restore");

        let storage = FileStorage::open(&dir, true).unwrap();
        let metrics = Arc::new(EngineMetrics::new());
        let writer = AsyncStorageWriter::start(storage.clone(), 8, Arc::clone(&metrics)).unwrap();

        let mut region = Region::new(RegionCoord::new(0, 0), 8);
        region.set_block(BlockPos::new(3, 6, 3), blocks::WATER);
        let receipt = writer.enqueue_region("overworld".into(), region).unwrap();
        assert!(receipt.wait().unwrap() > HEADER_LEN);
        writer.shutdown();

        let player = Entity::player(
            bambo_core::EntityId(1),
            Uuid::new_v4(),
            "Tester".into(),
            0.0,
            4.0,
            0.0,
        );
        storage.save_player(&player).unwrap();
        assert_eq!(storage.load_player(player.uuid).unwrap().name.as_deref(), Some("Tester"));

        let manifest = create_backup(&dir, &backup_dir).unwrap();
        assert!(manifest.files.len() >= 2);
        let restored = restore_backup(&backup_dir, &restore_dir).unwrap();
        assert_eq!(restored, manifest.files.len());

        // Corrupt a backed-up file -> restore MUST refuse before overwriting target!
        let first_file = backup_dir.join(&manifest.files[0].rel_path);
        let mut raw = fs::read(&first_file).unwrap();
        raw[0] ^= 0xAA;
        fs::write(&first_file, raw).unwrap();
        assert!(restore_backup(&backup_dir, &restore_dir).is_err());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&backup_dir);
        let _ = fs::remove_dir_all(&restore_dir);
    }
}
