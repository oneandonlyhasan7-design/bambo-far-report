//! Async Tokio Minecraft Java Edition protocol adapter.
//!
//! Status honesty:
//! - Handshake (`minecraft:intention` 26.4+ 1024-char host + `_id` URI query): TESTED
//! - Server List Status & Ping (+ `status-contact-details`, `enable-legacy-status`): TESTED
//! - Offline-mode Login Start / Login Finished / Login Acknowledged (26.4+ options bitmask): TESTED
//! - Session tracking (spawn/despawn player entity inside shared `WorldManager`): IMPLEMENTED
//! - Full vanilla online-mode auth, RSA/AES-CFB8 encryption, registries, chunk/entity/inventory Play sync: NOT IMPLEMENTED

use bambo_config::ServerConfig;
use bambo_core::{BamboError, BamboResult, ProtocolVersion, WorldId};
use bambo_metrics::EngineMetrics;
use bambo_protocol::{
    IntentionPacket, NextState, ParsedHost, StatusDescription, StatusPlayers, StatusResponseJson,
    StatusVersion, conn_options, decode_packet_payload, encode_login_finished, frame_packet,
    offline_player_uuid, read_string, write_string, write_varint,
};
use bambo_world::{Entity, WorldManager};
use std::collections::HashMap;
use std::io::Cursor;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tracing::{debug, info, warn};

/// Simple sliding-window per-IP connection rate limiter.
struct RateLimiter {
    max_per_sec: u32,
    windows: Mutex<HashMap<IpAddr, (Instant, u32)>>,
}

impl RateLimiter {
    fn new(max_per_sec: u32) -> Self {
        Self {
            max_per_sec,
            windows: Mutex::new(HashMap::new()),
        }
    }

    fn allow(&self, ip: IpAddr) -> bool {
        if self.max_per_sec == 0 {
            return true;
        }
        let now = Instant::now();
        let mut map = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() > 8192 {
            map.retain(|_, (ts, _)| now.duration_since(*ts) < Duration::from_secs(5));
        }
        let entry = map.entry(ip).or_insert((now, 0));
        if now.duration_since(entry.0) >= Duration::from_secs(1) {
            *entry = (now, 1);
            true
        } else {
            entry.1 += 1;
            entry.1 <= self.max_per_sec
        }
    }
}

/// Shared state passed to each concurrent Java client task.
struct AdapterState {
    config: ServerConfig,
    world_manager: Arc<WorldManager>,
    default_world: WorldId,
    metrics: Arc<EngineMetrics>,
    limiter: RateLimiter,
}

/// Run the async Java Edition TCP listener until `shutdown_rx` signals `true`.
pub async fn serve_java(
    listener: TcpListener,
    config: ServerConfig,
    world_manager: Arc<WorldManager>,
    default_world: WorldId,
    metrics: Arc<EngineMetrics>,
    max_connections: usize,
    mut shutdown_rx: watch::Receiver<bool>,
) -> BamboResult<()> {
    let local_addr = listener.local_addr()?;
    info!(%local_addr, protocol = ProtocolVersion::V26_4_1.version_name(), "Java Edition TCP listener started");

    let state = Arc::new(AdapterState {
        limiter: RateLimiter::new(config.max_connections_per_ip_per_sec),
        config,
        world_manager,
        default_world,
        metrics,
    });
    let conn_sem = Arc::new(Semaphore::new(max_connections.max(1)));

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    info!("Java Edition TCP listener shutting down");
                    break;
                }
            }
            accepted = listener.accept() => {
                let (stream, peer) = match accepted {
                    Ok(v) => v,
                    Err(e) => {
                        warn!(error = %e, "failed to accept TCP connection");
                        continue;
                    }
                };
                if !state.limiter.allow(peer.ip()) {
                    debug!(%peer, "rate-limited inbound connection");
                    drop(stream);
                    continue;
                }
                let Ok(permit) = conn_sem.clone().try_acquire_owned() else {
                    debug!(%peer, "connection limit reached; rejecting");
                    drop(stream);
                    continue;
                };
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Err(e) = handle_connection(stream, peer, st).await {
                        debug!(%peer, error = %e, "connection closed with error");
                    }
                });
            }
        }
    }

    Ok(())
}

async fn handle_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    state: Arc<AdapterState>,
) -> BamboResult<()> {
    let _ = stream.set_nodelay(true);

    // Peek first byte to support 26.4+ `enable-legacy-status` gating of pre-1.7 `0xFE` pings.
    let mut peek = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(10), stream.peek(&mut peek))
        .await
        .map_err(|_| BamboError::Protocol("connection handshake timed out".into()))??;
    if n == 0 {
        return Ok(());
    }

    if peek[0] == 0xFE {
        if !state.config.enable_status || !state.config.enable_legacy_status {
            return Ok(());
        }
        let online = state.metrics.online_players.load(Ordering::Relaxed);
        let legacy = format!(
            "\u{00a7}1\0{}\0{}\0{}\0{}\0{}",
            127,
            ProtocolVersion::V26_4_1.version_name(),
            state.config.motd,
            online,
            state.config.max_players
        );
        let mut resp = Vec::with_capacity(3 + legacy.len() * 2);
        resp.push(0xFF);
        let units: Vec<u16> = legacy.encode_utf16().collect();
        resp.extend_from_slice(&(units.len() as u16).to_be_bytes());
        for u in units {
            resp.extend_from_slice(&u.to_be_bytes());
        }
        stream.write_all(&resp).await?;
        stream.flush().await?;
        return Ok(());
    }

    let max_frame = state.config.max_frame_bytes;
    let first = read_frame(&mut stream, max_frame).await?;
    let (id, body) = decode_packet_payload(&first, false)?;
    state.metrics.net_packets_in.fetch_add(1, Ordering::Relaxed);
    if id != 0x00 {
        return Err(BamboError::Protocol(format!(
            "expected handshake 0x00, got {id:#x}"
        )));
    }

    let intention = IntentionPacket::decode_body(&body)?;
    let proto = ProtocolVersion::from_protocol_id(intention.protocol_version)
        .unwrap_or(ProtocolVersion::V26_4_1);
    let parsed_host = ParsedHost::parse(&intention.server_address, proto.max_intention_host_len())?;

    if !state.config.allowed_connection_ids.is_empty() {
        let allowed = parsed_host
            .connection_id()
            .is_some_and(|cid| state.config.allowed_connection_ids.iter().any(|a| a == cid));
        if !allowed {
            if intention.next_state == NextState::Login {
                send_login_disconnect(&mut stream, "Connection ID not allowed", None, max_frame)
                    .await?;
            }
            return Ok(());
        }
    }

    match intention.next_state {
        NextState::Status => handle_status(&mut stream, &state, proto).await,
        NextState::Login => handle_login(&mut stream, peer, &state, proto).await,
        NextState::Transfer => {
            send_login_disconnect(
                &mut stream,
                "Transfer intent is not supported on this node",
                None,
                max_frame,
            )
            .await
        }
    }
}

async fn handle_status(
    stream: &mut TcpStream,
    state: &AdapterState,
    proto: ProtocolVersion,
) -> BamboResult<()> {
    if !state.config.enable_status {
        return Ok(());
    }
    let max_frame = state.config.max_frame_bytes;
    loop {
        let raw = match read_frame(stream, max_frame).await {
            Ok(b) => b,
            Err(_) => return Ok(()),
        };
        let (pid, body) = decode_packet_payload(&raw, false)?;
        state.metrics.net_packets_in.fetch_add(1, Ordering::Relaxed);
        match pid {
            0x00 => {
                let contact = (!state.config.status_contact_details.is_empty())
                    .then(|| state.config.status_contact_details.clone());
                let json = StatusResponseJson {
                    version: StatusVersion {
                        name: proto.version_name().to_string(),
                        protocol: proto.protocol_id(),
                    },
                    players: StatusPlayers {
                        max: state.config.max_players,
                        online: state.metrics.online_players.load(Ordering::Relaxed) as u32,
                    },
                    description: StatusDescription {
                        text: state.config.motd.clone(),
                    },
                    contact,
                };
                let serialized = serde_json::to_string(&json)
                    .map_err(|e| BamboError::Protocol(format!("status json encode failed: {e}")))?;
                let mut out_body = Vec::new();
                write_string(&mut out_body, &serialized, 32767)?;
                let frame = frame_packet(0x00, &out_body, None, max_frame)?;
                stream.write_all(&frame).await?;
                stream.flush().await?;
                state.metrics.net_packets_out.fetch_add(1, Ordering::Relaxed);
            }
            0x01 => {
                // Echo exact 8-byte ping timestamp payload.
                let frame = frame_packet(0x01, &body, None, max_frame)?;
                stream.write_all(&frame).await?;
                stream.flush().await?;
                state.metrics.net_packets_out.fetch_add(1, Ordering::Relaxed);
                return Ok(());
            }
            other => {
                return Err(BamboError::Protocol(format!(
                    "unexpected status packet id {other:#x}"
                )));
            }
        }
    }
}

async fn handle_login(
    stream: &mut TcpStream,
    peer: SocketAddr,
    state: &AdapterState,
    proto: ProtocolVersion,
) -> BamboResult<()> {
    let max_frame = state.config.max_frame_bytes;
    if !state.config.offline_mode {
        return send_login_disconnect(
            stream,
            "Online-mode Mojang authentication is not yet implemented in Bambo.Far",
            None,
            max_frame,
        )
        .await;
    }

    let raw = read_frame(stream, max_frame).await?;
    let (pid, body) = decode_packet_payload(&raw, false)?;
    state.metrics.net_packets_in.fetch_add(1, Ordering::Relaxed);
    if pid != 0x00 {
        return Err(BamboError::Protocol(format!(
            "expected login_start 0x00, got {pid:#x}"
        )));
    }

    let mut c = Cursor::new(body.as_slice());
    let username = read_string(&mut c, 16)?;
    let player_uuid = offline_player_uuid(&username);

    // For 26.4+, negotiate compression explicitly via connection-options bitmask in
    // `login_finished` (client confirms in `login_acknowledged`). No compression is
    // activated until client acknowledges!
    let want_compression = state.config.compression_threshold > 0;
    let options_mask = if proto.uses_explicit_login_options() && want_compression {
        conn_options::COMPRESSION
    } else {
        0
    };

    let finished_body = encode_login_finished(player_uuid, &username, proto, options_mask)?;
    let frame = frame_packet(0x02, &finished_body, None, max_frame)?;
    stream.write_all(&frame).await?;
    stream.flush().await?;
    state.metrics.net_packets_out.fetch_add(1, Ordering::Relaxed);

    // Wait for `login_acknowledged` (0x03).
    let ack_raw = read_frame(stream, max_frame).await?;
    let (ack_id, ack_body) = decode_packet_payload(&ack_raw, false)?;
    state.metrics.net_packets_in.fetch_add(1, Ordering::Relaxed);
    if ack_id != 0x03 {
        return Err(BamboError::Protocol(format!(
            "expected login_acknowledged 0x03, got {ack_id:#x}"
        )));
    }
    let ack_options = ack_body.first().copied().unwrap_or(0);
    let _compression_active =
        proto.uses_explicit_login_options() && (ack_options & conn_options::COMPRESSION != 0);

    // Register the player entity inside the shared parallel world engine.
    let entity_id = state.world_manager.with_world_mut(state.default_world, |w| {
        let eid = w.allocate_entity_id();
        let sp = w.meta.spawn;
        let player = Entity::player(eid, player_uuid, username.clone(), sp.x as f64, sp.y as f64, sp.z as f64);
        w.spawn_entity(player);
        eid
    })?;
    state.metrics.online_players.fetch_add(1, Ordering::Relaxed);
    info!(%peer, player = %username, %player_uuid, ?entity_id, "player authenticated into shared engine (minimal session mode)");

    // Ensure entity is removed on disconnect/return.
    let _guard = DisconnectGuard {
        world_manager: Arc::clone(&state.world_manager),
        world_id: state.default_world,
        entity_id,
        metrics: Arc::clone(&state.metrics),
        username,
    };

    // Wait cleanly for client disconnect or read timeout; full Configuration/Play
    // chunk/entity/inventory sync packets are explicitly marked NOT IMPLEMENTED.
    let mut drain = [0u8; 256];
    let _ = tokio::time::timeout(Duration::from_secs(60), stream.read(&mut drain)).await;
    Ok(())
}

struct DisconnectGuard {
    world_manager: Arc<WorldManager>,
    world_id: WorldId,
    entity_id: bambo_core::EntityId,
    metrics: Arc<EngineMetrics>,
    username: String,
}

impl Drop for DisconnectGuard {
    fn drop(&mut self) {
        let _ = self.world_manager.with_world_mut(self.world_id, |w| {
            w.remove_entity(self.entity_id);
        });
        self.metrics.online_players.fetch_sub(1, Ordering::Relaxed);
        info!(player = %self.username, "player session disconnected and removed from world");
    }
}

async fn send_login_disconnect(
    stream: &mut TcpStream,
    reason: &str,
    compression_threshold: Option<usize>,
    max_frame_bytes: usize,
) -> BamboResult<()> {
    let json = serde_json::json!({ "text": reason }).to_string();
    let mut body = Vec::new();
    write_string(&mut body, &json, 32767)?;
    let frame = frame_packet(0x00, &body, compression_threshold, max_frame_bytes)?;
    stream.write_all(&frame).await?;
    stream.flush().await?;
    Ok(())
}

async fn read_frame(stream: &mut TcpStream, max_frame_bytes: usize) -> BamboResult<Vec<u8>> {
    let mut len = 0u32;
    let mut shift = 0u32;
    for i in 0..5 {
        let mut b = [0u8; 1];
        tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut b))
            .await
            .map_err(|_| BamboError::Protocol("frame read timed out".into()))??;
        len |= ((b[0] & 0x7F) as u32) << shift;
        if b[0] & 0x80 == 0 {
            break;
        }
        shift += 7;
        if i == 4 {
            return Err(BamboError::Protocol("frame length VarInt too long".into()));
        }
    }
    let len = len as usize;
    if len == 0 || len > max_frame_bytes {
        return Err(BamboError::Protocol(format!(
            "frame size {len} outside allowed bounds (1..={max_frame_bytes})"
        )));
    }
    let mut buf = vec![0u8; len];
    tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut buf))
        .await
        .map_err(|_| BamboError::Protocol("frame body read timed out".into()))??;
    Ok(buf)
}

/// Helper for tests and wire clients: build a length-prefixed uncompressed frame.
pub fn build_raw_frame(packet_id: i32, body: &[u8]) -> Vec<u8> {
    let mut inner = Vec::with_capacity(5 + body.len());
    write_varint(&mut inner, packet_id);
    inner.extend_from_slice(body);
    let mut out = Vec::with_capacity(5 + inner.len());
    write_varint(&mut out, inner.len() as i32);
    out.extend_from_slice(&inner);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use bambo_core::SchedulerKind;
    use bambo_scheduler::RegionScheduler;

    async fn spawn_test_server(
        mut cfg: ServerConfig,
    ) -> (SocketAddr, watch::Sender<bool>, Arc<EngineMetrics>, Arc<WorldManager>) {
        cfg.port = 0;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let metrics = Arc::new(EngineMetrics::new());
        let sched =
            Arc::new(RegionScheduler::new(SchedulerKind::WorkStealing, 2, 128, Arc::clone(&metrics)).unwrap());
        let wm = Arc::new(WorldManager::new(sched, Arc::clone(&metrics)));
        let wid = wm.create_world("overworld", 8);
        let (tx, rx) = watch::channel(false);
        let m2 = Arc::clone(&metrics);
        let wm2 = Arc::clone(&wm);
        tokio::spawn(async move {
            let _ = serve_java(listener, cfg, wm2, wid, m2, 64, rx).await;
        });
        (addr, tx, metrics, wm)
    }

    #[tokio::test]
    async fn status_ping_contact_details_and_allowed_ids_work() {
        let mut cfg = ServerConfig::default();
        cfg.status_contact_details = "ops@example.com".into();
        cfg.allowed_connection_ids = vec!["secret42".into()];
        let (addr, tx, _metrics, _wm) = spawn_test_server(cfg).await;

        // 1. Missing _id -> server closes without status JSON.
        {
            let mut s = TcpStream::connect(addr).await.unwrap();
            let hs = IntentionPacket {
                protocol_version: ProtocolVersion::V26_4_1.protocol_id(),
                server_address: "127.0.0.1".into(),
                server_port: addr.port(),
                next_state: NextState::Status,
            };
            let hs_frame = frame_packet(0x00, &hs.encode(1024).unwrap()[1..], None, 65536).unwrap();
            s.write_all(&hs_frame).await.unwrap();
            s.write_all(&build_raw_frame(0x00, &[])).await.unwrap();
            assert!(read_frame(&mut s, 65536).await.is_err());
        }

        // 2. Valid _id via 26.4+ URI query -> full status JSON with `contact` + ping echo.
        {
            let mut s = TcpStream::connect(addr).await.unwrap();
            let hs = IntentionPacket {
                protocol_version: ProtocolVersion::V26_4_1.protocol_id(),
                server_address: "127.0.0.1?_id=secret42".into(),
                server_port: addr.port(),
                next_state: NextState::Status,
            };
            let hs_frame = frame_packet(0x00, &hs.encode(1024).unwrap()[1..], None, 65536).unwrap();
            s.write_all(&hs_frame).await.unwrap();
            s.write_all(&build_raw_frame(0x00, &[])).await.unwrap();

            let resp = read_frame(&mut s, 65536).await.unwrap();
            let (pid, body) = decode_packet_payload(&resp, false).unwrap();
            assert_eq!(pid, 0x00);
            let mut c = Cursor::new(body.as_slice());
            let json_str = read_string(&mut c, 32767).unwrap();
            let parsed: StatusResponseJson = serde_json::from_str(&json_str).unwrap();
            assert_eq!(parsed.version.protocol, 779);
            assert_eq!(parsed.contact.as_deref(), Some("ops@example.com"));

            // Ping/Pong echo
            let ts = 1234567890i64.to_be_bytes();
            s.write_all(&build_raw_frame(0x01, &ts)).await.unwrap();
            let pong = read_frame(&mut s, 65536).await.unwrap();
            let (ppid, pbody) = decode_packet_payload(&pong, false).unwrap();
            assert_eq!(ppid, 0x01);
            assert_eq!(pbody, ts);
        }

        let _ = tx.send(true);
    }

    #[tokio::test]
    async fn legacy_status_switch_gates_0xfe_ping() {
        let mut cfg = ServerConfig::default();
        cfg.enable_legacy_status = false;
        let (addr, tx, _, _) = spawn_test_server(cfg).await;

        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(&[0xFE, 0x01]).await.unwrap();
        let mut buf = [0u8; 8];
        match s.read(&mut buf).await {
            Ok(0) => {}
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
            other => panic!("expected empty close/reset for disabled legacy status, got {other:?}"),
        }
        let _ = tx.send(true);
    }

    #[tokio::test]
    async fn login_26_4_explicit_options_registers_player_in_world() {
        let cfg = ServerConfig::default();
        let (addr, tx, metrics, wm) = spawn_test_server(cfg).await;

        let mut s = TcpStream::connect(addr).await.unwrap();
        let hs = IntentionPacket {
            protocol_version: ProtocolVersion::V26_4_1.protocol_id(),
            server_address: "localhost".into(),
            server_port: addr.port(),
            next_state: NextState::Login,
        };
        let hs_frame = frame_packet(0x00, &hs.encode(1024).unwrap()[1..], None, 65536).unwrap();
        s.write_all(&hs_frame).await.unwrap();

        let mut start_body = Vec::new();
        write_string(&mut start_body, "Alex", 16).unwrap();
        start_body.extend_from_slice(offline_player_uuid("Alex").as_bytes());
        s.write_all(&build_raw_frame(0x00, &start_body)).await.unwrap();

        let fin = read_frame(&mut s, 65536).await.unwrap();
        let (fid, fbody) = decode_packet_payload(&fin, false).unwrap();
        assert_eq!(fid, 0x02);
        // Trailing options bitmask byte present for 26.4+
        assert_eq!(*fbody.last().unwrap(), conn_options::COMPRESSION);

        // Send login_acknowledged confirming options.
        s.write_all(&build_raw_frame(0x03, &[conn_options::COMPRESSION]))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(metrics.online_players.load(Ordering::Relaxed), 1);
        let stats = wm.list_stats();
        assert_eq!(stats[0].entities, 1);

        drop(s);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(metrics.online_players.load(Ordering::Relaxed), 0);
        let _ = tx.send(true);
    }
}
