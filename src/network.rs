use crate::call_log::{CallHistory, CallLogEntry};
use crate::clipboard::{capture_clipboard_image_png, spawn_clipboard_thread, LocalClipboardMsg};
use crate::config::AppConfig;
use crate::contacts::ContactBook;
use crate::diagnostics;
use crate::file_picker;
use crate::gallery::{self, GalleryPhoto};
use crate::guest_drop::{self, GuestDropHandle, GuestDropInfo};
use crate::ipc::{self, IpcCommand};
use crate::mdns;
use crate::media::{self, MediaTrackState};
use crate::otp;
use crate::packet::{now_ms, sanitize_device_name, NetworkPacket};
use crate::photo_backup;
use crate::remote_input::{self, RemoteInputEngine};
use crate::scrcpy::{self, ScrcpyOptions};
use crate::sftp::{self, SftpSessionInfo};
use crate::system_ops::{self, SoundCue};
use crate::tailscale::{self, LocalIpv4Iface, TailscaleInfo};
use crate::tls::{self, PinStatus, TrustedPeer, TrustedStore};
use crate::tray::{spawn_tray, DaemonAction, KdeConnectTray};
use crate::volume::{self, AudioSink};
use anyhow::Result;
use eframe::egui;
use rustls_pki_types::ServerName;
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, SockRef, Socket, TcpKeepalive, Type};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex as StdMutex, RwLock as StdRwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, RwLock, Semaphore};
use tokio_rustls::{TlsAcceptor, TlsConnector};

pub const PORT: u16 = 1716;
const MIN_TCP_PORT: u16 = 1716;
const MAX_TCP_PORT: u16 = 1764;
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/kdeconnect-cosmic.png");

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_TRANSFER_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct DiscoveredPeer {
    pub device_id: String,
    pub name: String,
    pub ip: String,
    pub tcp_port: u16,
    pub protocol_version: u64,
    pub source: String,
    pub last_seen_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectivitySignal {
    pub network_type: String,
    pub strength: i64,
}

#[derive(Debug, Clone)]
pub struct ConnectedPeerInfo {
    pub peer_id: String,
    pub peer_name: String,
    pub peer_ip: String,
    pub pinned: bool,
    pub battery: Option<(i64, bool)>,
    pub signal: Option<ConnectivitySignal>,
    pub remote_media: MediaTrackState,
    pub sftp: Option<SftpSessionInfo>,
}

#[derive(Debug, Clone)]
pub struct ClipboardEntry {
    pub text: String,
    pub from_phone: bool,
    pub peer_name: String,
    pub date_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KnownPeerHint {
    device_id: String,
    name: String,
    ip: String,
    tcp_port: u16,
    last_seen_ms: i64,
}

#[derive(Debug, Clone)]
pub struct SmsAttachment {
    pub part_id: i64,
    pub mime_type: String,
    pub unique_identifier: String,
}

#[derive(Debug, Clone)]
pub struct SmsMessage {
    pub id: i64,
    pub thread_id: Option<i64>,
    pub address: String,
    pub body: String,
    pub date_ms: i64,
    pub is_outgoing: bool,
    pub otp_code: Option<String>,
    pub attachments: Vec<SmsAttachment>,
}

#[derive(Debug, Clone)]
pub struct PhoneNotification {
    pub peer_id: String,
    pub peer_name: String,
    pub notif_id: String,
    pub app_name: String,
    pub title: String,
    pub text: String,
    pub reply_id: Option<String>,
    pub actions: Vec<String>,
    pub is_clearable: bool,
    pub otp_code: Option<String>,
    pub date_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferState {
    InProgress,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone)]
pub struct TransferItem {
    pub id: u64,
    pub peer_name: String,
    pub outgoing: bool,
    pub name: String,
    pub path_or_url: String,
    pub is_url: bool,
    pub transferred_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: u64,
    pub state: TransferState,
    pub status: String,
    pub date_ms: i64,
}

#[derive(Debug, Clone)]
pub struct LocalSystemSnapshot {
    pub mpris_players: Vec<String>,
    pub mpris_now_playing: Option<MediaTrackState>,
    pub audio_sinks: Vec<AudioSink>,
    pub input_status: String,
    pub uinput_ready: bool,
}

#[derive(Debug, Clone)]
pub enum UiCommand {
    Scan,
    RefreshNetworkInfo,
    ConnectManualIp(String),
    ConnectPeer { ip: String, port: u16 },
    SelectPeer(String),
    DisconnectPeer(Option<String>),
    PairPeer(Option<String>),
    Unpair(String),
    Ping(String),
    FindMyPhone,
    MutePhoneRinger,
    SyncContacts,
    RequestConversations,
    RequestConversation(i64),
    RequestSmsAttachment {
        part_id: i64,
        unique_identifier: String,
    },
    SendSms { phone: String, body: String },
    ReplyNotification {
        peer_id: Option<String>,
        reply_id: String,
        message: String,
    },
    DismissNotification {
        peer_id: String,
        notif_id: String,
    },
    TriggerNotificationAction {
        peer_id: String,
        notif_id: String,
        action: String,
    },
    SendClipboard(String),
    SendClipboardImage,
    CopyLocal(String),
    SendFile(PathBuf),
    CancelTransfer(u64),
    SendUrl(String),
    RemoteMediaControl {
        player: String,
        action: String,
    },
    RemoteMediaVolume {
        player: String,
        volume: i64,
    },
    RefreshLocalSystemState,
    ControlLocalMpris {
        player: String,
        action: String,
    },
    SetLocalSinkVolume {
        name: String,
        volume: Option<i64>,
        muted: Option<bool>,
        make_default: bool,
    },
    RunLocalCommand(String),
    EnableUinputPermission,
    OpenUfwPorts,
    RequestPhonePhoto,
    SendScreenshot {
        region: bool,
    },
    SendCurrentClipboard,
    LaunchScrcpy {
        wireless: bool,
    },
    StartGuestDrop(PathBuf),
    StopGuestDrop,
    RefreshGallery,
    DownloadGalleryPhoto(PathBuf),
    CopyGalleryPhoto(PathBuf),
    StartSftpBrowsing,
    OpenSftpFolder {
        peer_id: String,
        folder_index: usize,
    },
    UnmountSftp {
        peer_id: String,
    },
    PickFilesToSend {
        directory: bool,
    },
    PickFolderForConfig {
        target: FolderPickTarget,
    },
    RunPhotoBackupNow,
    RecordCallSmsReply {
        peer_name: String,
        caller: String,
        number: String,
        reply_text: String,
    },
    ClearCallHistory,
    SaveConfig(AppConfig),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderPickTarget {
    DownloadDir,
    PhotoBackupDir,
}

#[derive(Debug, Clone)]
pub enum NetEvent {
    LocalInfo {
        fingerprint: String,
        trusted_peers: Vec<TrustedPeer>,
        contacts: ContactBook,
        config: AppConfig,
    },
    NetworkInfo {
        lan_ip: Option<String>,
        tailscale: TailscaleInfo,
    },
    Scanning(bool),
    DiscoveredPeers(Vec<DiscoveredPeer>),
    SessionsUpdated {
        peers: Vec<ConnectedPeerInfo>,
        selected_peer_id: Option<String>,
    },
    LocalSystemState(LocalSystemSnapshot),
    OpenRemoteTab,
    ShowWindowRequested,
    GuestDropChanged(Option<GuestDropInfo>),
    GuestDropDownloadCount(u64),
    GalleryLoaded {
        photos: Vec<GalleryPhoto>,
        error: Option<String>,
    },
    Log(String),
    SecurityAlert(String),
    PairRequested {
        peer_id: String,
        peer_name: String,
        fingerprint: String,
    },
    TrustedListUpdated {
        peers: Vec<TrustedPeer>,
    },
    Notification(PhoneNotification),
    NotificationRemoved {
        peer_id: String,
        notif_id: String,
    },
    SmsMessages(Vec<SmsMessage>),
    OtpDetected {
        sender: String,
        code: String,
        auto_copied: bool,
    },
    IncomingCall {
        caller: String,
        number: String,
    },
    CallEnded,
    CallHistoryUpdated(Vec<CallLogEntry>),
    TransferUpdated(TransferItem),
    ContactsUpdated(ContactBook),
    ClipboardSynced(String),
    ClipboardEntryAdded(ClipboardEntry),
    PhotoBackupStatus {
        running: bool,
        message: String,
    },
    FolderPicked {
        target: FolderPickTarget,
        path: String,
    },
    Toast(String),
}

#[derive(Clone)]
pub struct AppFlags {
    pub clipboard_enabled: Arc<AtomicBool>,
    pub desktop_notifications: Arc<AtomicBool>,
    pub auto_copy_otp: Arc<AtomicBool>,
    pub auto_pause_media: Arc<AtomicBool>,
    pub auto_open_urls: Arc<AtomicBool>,
    pub auto_tailscale: Arc<AtomicBool>,
    pub window_visible: Arc<AtomicBool>,
    pub allow_quit: Arc<AtomicBool>,
}

struct PeerSession {
    session_id: u64,
    peer_id: String,
    peer_name: String,
    peer_ip: IpAddr,
    fingerprint: String,
    protocol_version: u64,
    paired: bool,
    local_approved: bool,
    remote_approved: bool,
    battery: Option<(i64, bool)>,
    low_battery_alerted: bool,
    high_battery_alerted: bool,
    signal: Option<ConnectivitySignal>,
    remote_media: MediaTrackState,
    sftp: Option<SftpSessionInfo>,
    sftp_auto_open_pending: bool,
    sftp_auto_mount_pending: bool,
    sftp_backup_pending: bool,
    tx: mpsc::Sender<NetworkPacket>,
    close_tx: mpsc::Sender<()>,
}

type SessionsMap = Arc<RwLock<HashMap<String, PeerSession>>>;

fn emit(tx: &std_mpsc::Sender<NetEvent>, ctx: &egui::Context, ev: NetEvent) {
    let _ = tx.send(ev);
    ctx.request_repaint();
}

fn send_desktop_notification(
    enabled: &Arc<AtomicBool>,
    icon: &str,
    summary: String,
    body: String,
) {
    if !enabled.load(Ordering::Relaxed) {
        return;
    }
    let icon_name = icon.to_string();
    tokio::task::spawn_blocking(move || {
        let _ = notify_rust::Notification::new()
            .appname("KDE Connect")
            .summary(&summary)
            .body(&body)
            .icon(&icon_name)
            .show();
    });
}

async fn read_identity_line(socket: &mut TcpStream) -> Result<String> {
    let mut buf = Vec::with_capacity(512);
    while buf.len() < 65536 {
        let b = socket.read_u8().await?;
        buf.push(b);
        if b == b'\n' {
            break;
        }
    }
    Ok(String::from_utf8(buf)?)
}

fn sanitize_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("dosya.bin");
    let clean: String = base
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' => '_',
            other => other,
        })
        .collect();
    if clean.is_empty() || clean == "." || clean == ".." {
        format!("dosya_{}.bin", now_ms())
    } else {
        clean
    }
}

fn unique_download_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let stem = candidate
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("dosya");
    let ext = candidate.extension().and_then(|s| s.to_str());
    for idx in 1..1000 {
        let next_name = match ext {
            Some(e) => format!("{} ({}).{}", stem, idx, e),
            None => format!("{} ({})", stem, idx),
        };
        let next_path = dir.join(next_name);
        if !next_path.exists() {
            return next_path;
        }
    }
    dir.join(format!("{}_{}", now_ms(), filename))
}

fn format_bytes_human(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{} B", bytes)
    }
}

pub fn parse_connectivity_signal(body: &serde_json::Value) -> Option<ConnectivitySignal> {
    let obj = body.get("signalStrengths")?.as_object()?;
    let mut best: Option<ConnectivitySignal> = None;
    for val in obj.values() {
        let net_type = val["networkType"]
            .as_str()
            .unwrap_or("Mobil")
            .trim()
            .to_string();
        let strength = val["signalStrength"].as_i64().unwrap_or(0).clamp(0, 4);
        let candidate = ConnectivitySignal {
            network_type: if net_type.eq_ignore_ascii_case("Unknown") || net_type.is_empty() {
                "Şebeke".to_string()
            } else {
                net_type
            },
            strength,
        };
        if best
            .as_ref()
            .map(|b| candidate.strength > b.strength)
            .unwrap_or(true)
        {
            best = Some(candidate);
        }
    }
    best
}

#[derive(Clone)]
struct SharedRuntime {
    device_id: String,
    tcp_port: u16,
    state_dir: PathBuf,
    notif_icon: String,
    config: Arc<StdRwLock<AppConfig>>,
    sessions: SessionsMap,
    selected_peer_id: Arc<StdRwLock<Option<String>>>,
    active_transfers: Arc<StdMutex<HashMap<u64, Arc<AtomicBool>>>>,
    input_engine: Arc<StdMutex<RemoteInputEngine>>,
    trusted_store: Arc<TrustedStore>,
    contacts: Arc<StdRwLock<ContactBook>>,
    contacts_path: PathBuf,
    contacts_sync_seq: Arc<AtomicU64>,
    discovered: Arc<StdRwLock<HashMap<String, DiscoveredPeer>>>,
    known_peers: Arc<StdRwLock<HashMap<String, KnownPeerHint>>>,
    in_flight: Arc<StdMutex<HashMap<IpAddr, Instant>>>,
    scan_running: Arc<AtomicBool>,
    ev_tx: std_mpsc::Sender<NetEvent>,
    ctx: egui::Context,
    flags: AppFlags,
    clipboard_to_pc_tx: std_mpsc::Sender<LocalClipboardMsg>,
    tray_handle: Arc<RwLock<Option<ksni::Handle<KdeConnectTray>>>>,
    acceptor: TlsAcceptor,
    connector: TlsConnector,
    paused_players: Arc<StdRwLock<Vec<String>>>,
    call_muted_by_us: Arc<AtomicBool>,
    disconnect_generation: Arc<AtomicU64>,
    guest_drop: Arc<RwLock<Option<GuestDropHandle>>>,
    call_history: Arc<StdRwLock<CallHistory>>,
    photo_backup_running: Arc<AtomicBool>,
    last_auto_backup_by_peer: Arc<StdMutex<HashMap<String, Instant>>>,
}

impl SharedRuntime {
    fn device_name(&self) -> String {
        let name = self.config.read().unwrap().device_name.trim().to_string();
        sanitize_device_name(&name)
    }

    fn download_dir(&self) -> PathBuf {
        let dir_str = self.config.read().unwrap().download_dir.clone();
        let p = PathBuf::from(dir_str);
        let _ = std::fs::create_dir_all(&p);
        p
    }

    fn notify(&self, summary: String, body: String) {
        send_desktop_notification(
            &self.flags.desktop_notifications,
            &self.notif_icon,
            summary,
            body,
        );
    }

    fn play_sound(&self, cue: SoundCue) {
        if self.config.read().unwrap().sound_effects_enabled {
            system_ops::play_sound_async(cue);
        }
    }

    async fn is_peer_connected(&self, peer_id: &str) -> bool {
        self.sessions.read().await.contains_key(peer_id)
    }

    async fn is_ip_connected(&self, ip: IpAddr) -> bool {
        self.sessions
            .read()
            .await
            .values()
            .any(|s| s.peer_ip == ip)
    }

    async fn has_any_session(&self) -> bool {
        !self.sessions.read().await.is_empty()
    }

    async fn resolve_target_peer_id(&self, preferred: Option<&str>) -> Option<String> {
        let guard = self.sessions.read().await;
        if let Some(pid) = preferred {
            if guard.contains_key(pid) {
                return Some(pid.to_string());
            }
        }
        let current = self.selected_peer_id.read().unwrap().clone();
        if let Some(pid) = current {
            if guard.contains_key(&pid) {
                return Some(pid);
            }
        }
        guard.keys().next().cloned()
    }

    async fn emit_sessions_snapshot(&self) {
        let (mut peers, selected, tray_peer, tray_bat) = {
            let guard = self.sessions.read().await;
            let mut list: Vec<ConnectedPeerInfo> = guard
                .values()
                .map(|s| ConnectedPeerInfo {
                    peer_id: s.peer_id.clone(),
                    peer_name: s.peer_name.clone(),
                    peer_ip: s.peer_ip.to_string(),
                    pinned: s.paired,
                    battery: s.battery,
                    signal: s.signal.clone(),
                    remote_media: s.remote_media.clone(),
                    sftp: s.sftp.clone(),
                })
                .collect();
            list.sort_by(|a, b| a.peer_name.cmp(&b.peer_name).then(a.peer_id.cmp(&b.peer_id)));

            let mut sel_guard = self.selected_peer_id.write().unwrap();
            let valid_sel = sel_guard
                .as_ref()
                .filter(|id| guard.contains_key(*id))
                .cloned()
                .or_else(|| list.first().map(|p| p.peer_id.clone()));
            *sel_guard = valid_sel.clone();

            let (tp, tb) = if let Some(ref sid) = valid_sel {
                if let Some(s) = guard.get(sid) {
                    let label = if list.len() > 1 {
                        format!("{} (+{})", s.peer_name, list.len() - 1)
                    } else {
                        s.peer_name.clone()
                    };
                    (Some(label), s.battery)
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            };

            (list, valid_sel, tp, tb)
        };

        // Ensure selected device comes smoothly with stable ordering
        let _ = &mut peers;
        update_tray(self, tray_peer, tray_bat).await;
        emit(
            &self.ev_tx,
            &self.ctx,
            NetEvent::SessionsUpdated {
                peers,
                selected_peer_id: selected,
            },
        );
    }

    fn emit_local_system_state(&self) {
        let input_arc = self.input_engine.clone();
        let ev_tx = self.ev_tx.clone();
        let ctx = self.ctx.clone();
        tokio::task::spawn_blocking(move || {
            let players: Vec<String> = media::list_local_mpris_players()
                .into_iter()
                .map(|p| p.display_name)
                .collect();
            let now_playing = players
                .first()
                .and_then(|p| media::query_local_mpris_body(p))
                .map(|(state, _)| state);
            let sinks = volume::list_audio_sinks();
            let (input_status, uinput_ready) = {
                let mut eng = input_arc.lock().unwrap();
                eng.refresh();
                (eng.status_description(), eng.is_uinput_ready())
            };
            emit(
                &ev_tx,
                &ctx,
                NetEvent::LocalSystemState(LocalSystemSnapshot {
                    mpris_players: players,
                    mpris_now_playing: now_playing,
                    audio_sinks: sinks,
                    input_status,
                    uinput_ready,
                }),
            );
        });
    }

    fn register_transfer_cancel(&self, transfer_id: u64) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.active_transfers
            .lock()
            .unwrap()
            .insert(transfer_id, flag.clone());
        flag
    }

    fn unregister_transfer(&self, transfer_id: u64) {
        self.active_transfers.lock().unwrap().remove(&transfer_id);
    }

    fn record_discovered(
        &self,
        device_id: String,
        name: String,
        ip: IpAddr,
        tcp_port: u16,
        protocol_version: u64,
        source: &str,
    ) {
        if device_id.is_empty() || device_id == self.device_id {
            return;
        }
        let now = now_ms();
        let ip_str = ip.to_string();
        let resolved_name = if name.trim().is_empty() || name == "Telefon" {
            self.trusted_store
                .lookup_name(&device_id)
                .or_else(|| {
                    self.known_peers
                        .read()
                        .unwrap()
                        .get(&device_id)
                        .map(|h| h.name.clone())
                })
                .unwrap_or_else(|| {
                    if name.trim().is_empty() {
                        "Telefon".to_string()
                    } else {
                        name
                    }
                })
        } else {
            name
        };

        let list = {
            let mut map = self.discovered.write().unwrap();
            map.insert(
                device_id.clone(),
                DiscoveredPeer {
                    device_id: device_id.clone(),
                    name: resolved_name.clone(),
                    ip: ip_str.clone(),
                    tcp_port,
                    protocol_version,
                    source: source.to_string(),
                    last_seen_ms: now,
                },
            );
            let mut v: Vec<DiscoveredPeer> = map.values().cloned().collect();
            v.sort_by_key(|a| std::cmp::Reverse(a.last_seen_ms));
            v
        };
        emit(&self.ev_tx, &self.ctx, NetEvent::DiscoveredPeers(list));

        let known_path = self.state_dir.join("known_peers.json");
        let mut known = self.known_peers.write().unwrap();
        known.insert(
            device_id.clone(),
            KnownPeerHint {
                device_id,
                name: resolved_name,
                ip: ip_str,
                tcp_port,
                last_seen_ms: now,
            },
        );
        if let Ok(json) = serde_json::to_string_pretty(&*known) {
            let _ = std::fs::write(known_path, json);
        }
    }

    fn known_peer_targets(&self) -> Vec<(IpAddr, u16)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let known = self.known_peers.read().unwrap();
        let mut items: Vec<&KnownPeerHint> = known.values().collect();
        items.sort_by_key(|a| std::cmp::Reverse(a.last_seen_ms));
        for h in items {
            if let Ok(ip) = h.ip.parse::<IpAddr>() {
                if seen.insert((ip, h.tcp_port)) {
                    out.push((ip, h.tcp_port));
                }
            }
        }
        out
    }

    fn try_claim_in_flight(&self, ip: IpAddr, cooldown: Duration) -> bool {
        let now = Instant::now();
        let mut map = self.in_flight.lock().unwrap();
        map.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(30));
        if let Some(prev) = map.get(&ip) {
            if now.duration_since(*prev) < cooldown {
                return false;
            }
        }
        map.insert(ip, now);
        true
    }
}

fn prepare_notification_icon(state_dir: &Path) -> String {
    let icon_path = state_dir.join("kdeconnect-cosmic.png");
    if std::fs::write(&icon_path, APP_ICON_PNG).is_ok() {
        return icon_path.to_string_lossy().into_owned();
    }
    "kdeconnect-cosmic".to_string()
}

fn load_known_peers(state_dir: &Path) -> HashMap<String, KnownPeerHint> {
    let path = state_dir.join("known_peers.json");
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<HashMap<String, KnownPeerHint>>(&s).ok())
        .unwrap_or_default()
}

fn configure_tcp_stream(stream: &TcpStream) {
    let _ = stream.set_nodelay(true);
    let sock_ref = SockRef::from(stream);
    let ka = TcpKeepalive::new()
        .with_time(Duration::from_secs(25))
        .with_interval(Duration::from_secs(8))
        .with_retries(3);
    let _ = sock_ref.set_tcp_keepalive(&ka);
}

fn bind_tcp_listener() -> Result<(TcpListener, u16)> {
    for port in MIN_TCP_PORT..=MAX_TCP_PORT {
        let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
        let _ = sock.set_reuse_address(true);
        let _ = sock.set_nonblocking(true);
        let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port);
        if sock.bind(&addr.into()).is_ok() && sock.listen(64).is_ok() {
            let std_listener: std::net::TcpListener = sock.into();
            if let Ok(listener) = TcpListener::from_std(std_listener) {
                return Ok((listener, port));
            }
        }
    }
    anyhow::bail!("TCP {}-{} port aralığı açılamadı", MIN_TCP_PORT, MAX_TCP_PORT)
}

fn bind_udp_discovery_socket() -> Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    let _ = sock.set_reuse_address(true);
    #[cfg(unix)]
    let _ = sock.set_reuse_port(true);
    let _ = sock.set_broadcast(true);
    let _ = sock.set_nonblocking(true);
    let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT);
    sock.bind(&addr.into())?;
    let std_udp: std::net::UdpSocket = sock.into();
    Ok(UdpSocket::from_std(std_udp)?)
}

fn spawn_photo_backup_task(
    shared: SharedRuntime,
    mount_root: PathBuf,
    peer_id: String,
    peer_name: String,
    is_auto: bool,
) {
    if is_auto {
        let mut last = shared.last_auto_backup_by_peer.lock().unwrap();
        if let Some(prev) = last.get(&peer_id) {
            if prev.elapsed() < Duration::from_secs(600) {
                return;
            }
        }
        last.insert(peer_id.clone(), Instant::now());
    }

    if shared
        .photo_backup_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        if !is_auto {
            emit(
                &shared.ev_tx,
                &shared.ctx,
                NetEvent::Toast("📸 Fotoğraf yedeklemesi zaten sürüyor...".into()),
            );
        }
        return;
    }

    let (dest_dir, include_videos) = {
        let cfg = shared.config.read().unwrap();
        (cfg.photo_backup_dir.clone(), cfg.photo_backup_include_videos)
    };
    let state_path = shared.state_dir.join("photo_backup_state.json");

    emit(
        &shared.ev_tx,
        &shared.ctx,
        NetEvent::PhotoBackupStatus {
            running: true,
            message: format!("{} kamerası taranıyor...", peer_name),
        },
    );
    if !is_auto {
        emit(
            &shared.ev_tx,
            &shared.ctx,
            NetEvent::Toast("📸 Yeni fotoğraflar kontrol ediliyor...".into()),
        );
    }

    tokio::spawn(async move {
        let pname_bg = peer_name.clone();
        let pid_bg = peer_id.clone();
        let res = tokio::task::spawn_blocking(move || {
            photo_backup::run_incremental_backup(
                &mount_root,
                &dest_dir,
                &pid_bg,
                &pname_bg,
                include_videos,
                &state_path,
            )
        })
        .await
        .unwrap_or_else(|e| Err(anyhow::anyhow!(e.to_string())));

        shared.photo_backup_running.store(false, Ordering::SeqCst);

        match res {
            Ok(summary) => {
                let fail_suffix = if summary.failed > 0 {
                    format!(" · {} hata", summary.failed)
                } else {
                    String::new()
                };
                let msg = if summary.copied > 0 {
                    format!(
                        "{} yeni medya yedeklendi ({}) · {} zaten güncel{}",
                        summary.copied,
                        format_bytes_human(summary.bytes_copied),
                        summary.skipped,
                        fail_suffix
                    )
                } else {
                    format!(
                        "Tüm fotoğraflar güncel ({} dosya zaten yedekli){}",
                        summary.skipped, fail_suffix
                    )
                };
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::PhotoBackupStatus {
                        running: false,
                        message: msg.clone(),
                    },
                );
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::Log(format!(
                        "[YEDEK] {} ({}): {} -> {}",
                        peer_name,
                        if is_auto { "otomatik" } else { "manuel" },
                        msg,
                        summary.dest_dir.display()
                    )),
                );
                if summary.copied > 0 {
                    shared.play_sound(SoundCue::Done);
                    shared.notify(
                        format!("Fotoğraf Yedeklendi — {}", peer_name),
                        msg.clone(),
                    );
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Toast(format!("📸 {}", msg)),
                    );
                } else if !is_auto {
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Toast(format!("✓ {}", msg)),
                    );
                }
            }
            Err(e) => {
                let msg = format!("Yedekleme hatası: {}", e);
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::PhotoBackupStatus {
                        running: false,
                        message: msg.clone(),
                    },
                );
                emit(&shared.ev_tx, &shared.ctx, NetEvent::Log(format!("[YEDEK] {}", msg)));
                if !is_auto {
                    emit(&shared.ev_tx, &shared.ctx, NetEvent::Toast(msg));
                }
            }
        }
    });
}

async fn sync_initial_paired_capabilities(
    shared: &SharedRuntime,
    tx: &mpsc::Sender<NetworkPacket>,
    auto_backup_sftp: bool,
) {
    let (remote_input, remote_cmds_en, remote_cmds, vol_en, mpris_en, lock_en, auto_sftp) = {
        let cfg = shared.config.read().unwrap();
        (
            cfg.remote_input_enabled,
            cfg.remote_commands_enabled,
            cfg.remote_commands.clone(),
            cfg.system_volume_enabled,
            cfg.mpris_expose_enabled,
            cfg.remote_lock_enabled,
            cfg.auto_mount_sftp_on_connect,
        )
    };

    let _ = tx.send(NetworkPacket::contacts_request_uids()).await;
    let _ = tx.send(NetworkPacket::sms_request_conversations()).await;
    let _ = tx.send(NetworkPacket::battery_request()).await;
    let _ = tx.send(NetworkPacket::connectivity_request()).await;
    let _ = tx.send(NetworkPacket::notification_request_all()).await;
    let _ = tx.send(NetworkPacket::mpris_request_players()).await;
    let _ = tx
        .send(NetworkPacket::mousepad_keyboard_state(remote_input))
        .await;

    if remote_cmds_en {
        let _ = tx.send(NetworkPacket::runcommand_list(&remote_cmds)).await;
    }

    if auto_sftp || auto_backup_sftp {
        let _ = tx.send(NetworkPacket::sftp_start_browsing()).await;
    }

    if vol_en || mpris_en || lock_en {
        let tx_bg = tx.clone();
        tokio::task::spawn_blocking(move || {
            if lock_en {
                let locked = system_ops::is_session_locked();
                let _ = tx_bg.blocking_send(NetworkPacket::lock_state(locked));
            }
            if vol_en {
                let body = volume::build_sink_list_body();
                let _ = tx_bg.blocking_send(NetworkPacket::systemvolume_body(body));
            }
            if mpris_en {
                let names: Vec<String> = media::list_local_mpris_players()
                    .into_iter()
                    .map(|p| p.display_name)
                    .collect();
                let body = serde_json::json!({
                    "playerList": names,
                    "supportAlbumArtPayload": false
                });
                let _ = tx_bg.blocking_send(NetworkPacket::mpris_body(body));
            }
        });
    }
}

async fn probe_network_and_tailscale(
    udp: &UdpSocket,
    shared: &SharedRuntime,
    send_unicast: bool,
) -> (Option<String>, TailscaleInfo, Vec<LocalIpv4Iface>) {
    let (lan_ip, ts, ifaces) = tokio::task::spawn_blocking(|| {
        (
            tailscale::detect_lan_ip(),
            tailscale::query_tailscale(),
            tailscale::list_local_ipv4_interfaces(),
        )
    })
    .await
    .unwrap_or((None, TailscaleInfo::default(), Vec::new()));

    emit(
        &shared.ev_tx,
        &shared.ctx,
        NetEvent::NetworkInfo {
            lan_ip: lan_ip.clone(),
            tailscale: ts.clone(),
        },
    );

    if send_unicast && shared.flags.auto_tailscale.load(Ordering::Relaxed) && ts.available {
        let dev_name = shared.device_name();
        for peer in &ts.peers {
            if peer.online {
                let _ = udp_send_unicast(
                    udp,
                    &peer.ip,
                    &shared.device_id,
                    &dev_name,
                    shared.tcp_port,
                )
                .await;
            }
        }
    }

    (lan_ip, ts, ifaces)
}

async fn run_discovery_scan(
    udp: Arc<UdpSocket>,
    shared: SharedRuntime,
    deep_tcp_sweep: bool,
) {
    if shared
        .scan_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    emit(&shared.ev_tx, &shared.ctx, NetEvent::Scanning(true));

    let dev_name = shared.device_name();
    let (_lan_ip, ts, ifaces) = probe_network_and_tailscale(&udp, &shared, true).await;
    let initial_sessions = shared.sessions.read().await.len();

    // 1. Tüm aktif IPv4 arayüzlerinden hem 255.255.255.255 hem de yönlendirilmiş alt ağ (.255) yayını
    let bcast_count =
        broadcast_identity_all_ifaces(&udp, &ifaces, &shared.device_id, &dev_name, shared.tcp_port)
            .await;

    // 2. mDNS (_kdeconnect._udp.local) sorgusu + duyurusu
    let mdns_count =
        mdns::send_mdns_probe(&ifaces, &shared.device_id, &dev_name, shared.tcp_port).await;

    // 3. Bilinen IP'ler, Manuel IP, ARP komşuları ve Tailscale cihazlarına doğrudan unicast UDP
    let local_ips: Vec<Ipv4Addr> = ifaces.iter().map(|i| i.ip).collect();
    let arp_ips = tokio::task::spawn_blocking(move || tailscale::list_arp_neighbors(&local_ips))
        .await
        .unwrap_or_default();

    let mut unicast_targets: Vec<(IpAddr, u16)> = Vec::new();
    let mut seen_targets: HashSet<(IpAddr, u16)> = HashSet::new();

    let manual = shared.config.read().unwrap().manual_ip.trim().to_string();
    if let Ok(ip) = manual.parse::<IpAddr>() {
        if !shared.is_ip_connected(ip).await && seen_targets.insert((ip, PORT)) {
            unicast_targets.push((ip, PORT));
        }
    }
    for (ip, port) in shared.known_peer_targets() {
        if !shared.is_ip_connected(ip).await && seen_targets.insert((ip, port)) {
            unicast_targets.push((ip, port));
        }
    }
    if shared.flags.auto_tailscale.load(Ordering::Relaxed) && ts.available {
        for peer in &ts.peers {
            if peer.online {
                if let Ok(ip) = peer.ip.parse::<IpAddr>() {
                    if !shared.is_ip_connected(ip).await && seen_targets.insert((ip, PORT)) {
                        unicast_targets.push((ip, PORT));
                    }
                }
            }
        }
    }
    for ip in &arp_ips {
        let ip_addr = IpAddr::V4(*ip);
        if !shared.is_ip_connected(ip_addr).await && seen_targets.insert((ip_addr, PORT)) {
            unicast_targets.push((ip_addr, PORT));
        }
    }

    for (ip, _) in &unicast_targets {
        let _ = udp_send_unicast(
            &udp,
            &ip.to_string(),
            &shared.device_id,
            &dev_name,
            shared.tcp_port,
        )
        .await;
    }

    if deep_tcp_sweep {
        let ts_msg = if ts.available {
            let online_cnt = ts.peers.iter().filter(|p| p.online).count();
            format!(", {} Tailscale", online_cnt)
        } else {
            String::new()
        };
        emit(
            &shared.ev_tx,
            &shared.ctx,
            NetEvent::Log(format!(
                "Tarama başlatıldı: {} UDP yayın, {} mDNS, {} ARP komşusu{}",
                bcast_count,
                mdns_count,
                arp_ips.len(),
                ts_msg
            )),
        );
    }

    // 4. UDP/mDNS yanıtları için kısa bekleme; ardından bağlı olmayan aday IP'lere doğrudan giden TCP dene
    tokio::time::sleep(Duration::from_millis(450)).await;

    if !unicast_targets.is_empty() {
        let mut remaining = Vec::new();
        for (ip, port) in &unicast_targets {
            if !shared.is_ip_connected(*ip).await {
                remaining.push((*ip, *port));
            }
        }
        if !remaining.is_empty() {
            probe_tcp_candidates(
                remaining,
                shared.clone(),
                udp.clone(),
                Duration::from_millis(900),
                32,
                false,
                !deep_tcp_sweep,
            )
            .await;
        }
    }

    // 5. Manuel "Ağı Tara" basıldıysa ve yeni cihaz henüz bulunamadıysa yerel /24 alt ağını hızlı tara
    if deep_tcp_sweep && shared.sessions.read().await.len() <= initial_sessions {
        let mut exclude_v4: Vec<Ipv4Addr> = ifaces.iter().map(|i| i.ip).collect();
        for (ip, _) in &unicast_targets {
            if let IpAddr::V4(v4) = ip {
                exclude_v4.push(*v4);
            }
        }
        for s in shared.sessions.read().await.values() {
            if let IpAddr::V4(v4) = s.peer_ip {
                exclude_v4.push(v4);
            }
        }
        let ifaces_clone = ifaces.clone();
        let subnet_hosts = tokio::task::spawn_blocking(move || {
            tailscale::lan_subnet_hosts(&ifaces_clone, &exclude_v4)
        })
        .await
        .unwrap_or_default();

        if !subnet_hosts.is_empty() {
            emit(
                &shared.ev_tx,
                &shared.ctx,
                NetEvent::Log(format!(
                    "Yerel alt ağda {} IP için doğrudan TCP:{} taraması yapılıyor...",
                    subnet_hosts.len(),
                    PORT
                )),
            );
            let subnet_targets: Vec<(IpAddr, u16)> = subnet_hosts
                .into_iter()
                .map(|ip| (IpAddr::V4(ip), PORT))
                .collect();
            probe_tcp_candidates(
                subnet_targets,
                shared.clone(),
                udp.clone(),
                Duration::from_millis(450),
                64,
                true,
                false,
            )
            .await;
        }
    }

    if deep_tcp_sweep && !shared.has_any_session().await {
        emit(
            &shared.ev_tx,
            &shared.ctx,
            NetEvent::Log(
                "Tarama tamamlandı, bağlı cihaz yok. Telefonun aynı Wi-Fi'de olduğundan ve KDE Connect uygulamasının açık olduğundan emin olun (veya 'QR / Ağ' ile bağlayın)."
                    .into(),
            ),
        );
    }

    shared.scan_running.store(false, Ordering::SeqCst);
    emit(&shared.ev_tx, &shared.ctx, NetEvent::Scanning(false));
}

async fn probe_tcp_candidates(
    targets: Vec<(IpAddr, u16)>,
    shared: SharedRuntime,
    udp: Arc<UdpSocket>,
    connect_timeout: Duration,
    max_concurrency: usize,
    quiet_errors: bool,
    stop_on_first_session: bool,
) {
    let sem = Arc::new(Semaphore::new(max_concurrency.max(1)));
    let connected_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let start_count = shared.sessions.read().await.len();
    let mut handles = Vec::with_capacity(targets.len());

    for (ip, port) in targets {
        if stop_on_first_session && shared.has_any_session().await {
            break;
        }
        if shared.is_ip_connected(ip).await {
            continue;
        }
        let Ok(permit) = sem.clone().acquire_owned().await else {
            break;
        };
        if (stop_on_first_session && shared.has_any_session().await)
            || shared.is_ip_connected(ip).await
        {
            drop(permit);
            continue;
        }
        let shared_c = shared.clone();
        let udp_c = udp.clone();
        let hits_c = connected_hits.clone();
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            if shared_c.is_ip_connected(ip).await {
                return;
            }
            let addr = SocketAddr::new(ip, port);
            if let Ok(Ok(tcp)) = tokio::time::timeout(connect_timeout, TcpStream::connect(addr)).await
            {
                if !shared_c.try_claim_in_flight(ip, Duration::from_millis(1200)) {
                    return;
                }
                hits_c.fetch_add(1, Ordering::Relaxed);
                let shared_sess = shared_c.clone();
                let udp_sess = udp_c.clone();
                tokio::spawn(async move {
                    complete_outgoing_tcp_session(
                        tcp,
                        ip,
                        port,
                        None,
                        None,
                        None,
                        "Doğrudan TCP",
                        shared_sess,
                        udp_sess,
                        quiet_errors,
                    )
                    .await;
                });
            }
        }));
    }

    for h in handles {
        let _ = h.await;
    }

    if connected_hits.load(Ordering::Relaxed) > 0 {
        for _ in 0..15 {
            if shared.sessions.read().await.len() > start_count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

pub fn spawn_network_thread(
    ctx: egui::Context,
    flags: AppFlags,
    daemon_tx: Option<std_mpsc::Sender<DaemonAction>>,
) -> (
    mpsc::UnboundedSender<UiCommand>,
    std_mpsc::Receiver<NetEvent>,
) {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<UiCommand>();
    let (ev_tx, ev_rx) = std_mpsc::channel::<NetEvent>();

    let clipboard_to_pc_tx =
        spawn_clipboard_thread(cmd_tx.clone(), flags.clipboard_enabled.clone());

    let cmd_tx_for_tray = cmd_tx.clone();
    let cmd_tx_for_ipc = cmd_tx.clone();
    let cmd_tx_for_picker = cmd_tx.clone();

    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Runtime::new() else {
            emit(&ev_tx, &ctx, NetEvent::Log("Tokio runtime başlatılamadı.".into()));
            return;
        };

        rt.block_on(async move {
            let local = match tls::load_or_create_tls() {
                Ok(v) => v,
                Err(e) => {
                    emit(&ev_tx, &ctx, NetEvent::Log(format!("TLS kurulum hatası: {e}")));
                    return;
                }
            };

            let notif_icon = prepare_notification_icon(&local.dir);
            let cfg = AppConfig::load(&local.dir);
            flags
                .clipboard_enabled
                .store(cfg.clipboard_sync, Ordering::Relaxed);
            flags
                .desktop_notifications
                .store(cfg.desktop_notifications, Ordering::Relaxed);
            flags
                .auto_copy_otp
                .store(cfg.auto_copy_otp, Ordering::Relaxed);
            flags
                .auto_pause_media
                .store(cfg.auto_pause_media_on_call, Ordering::Relaxed);
            flags
                .auto_open_urls
                .store(cfg.auto_open_shared_urls, Ordering::Relaxed);
            flags
                .auto_tailscale
                .store(cfg.auto_tailscale_discovery, Ordering::Relaxed);

            let contacts_path = local.dir.join("contacts_cache.json");
            let initial_contacts = ContactBook::load_cache(&contacts_path);
            let contacts_arc = Arc::new(StdRwLock::new(initial_contacts.clone()));
            let known_peers_arc = Arc::new(StdRwLock::new(load_known_peers(&local.dir)));
            let initial_calls = CallHistory::load(&local.dir);
            let call_history_arc = Arc::new(StdRwLock::new(initial_calls.clone()));

            emit(
                &ev_tx,
                &ctx,
                NetEvent::LocalInfo {
                    fingerprint: local.local_fingerprint.clone(),
                    trusted_peers: local.trusted_store.list(),
                    contacts: initial_contacts,
                    config: cfg.clone(),
                },
            );
            emit(
                &ev_tx,
                &ctx,
                NetEvent::CallHistoryUpdated(initial_calls.entries),
            );

            let tray_handle_opt = spawn_tray(
                cmd_tx_for_tray,
                ctx.clone(),
                flags.window_visible.clone(),
                flags.allow_quit.clone(),
                daemon_tx.clone(),
            )
            .await;

            if tray_handle_opt.is_some() {
                emit(
                    &ev_tx,
                    &ctx,
                    NetEvent::Log("COSMIC sistem tepsisi simgesi aktif.".into()),
                );
            }

            let acceptor = TlsAcceptor::from(local.server_cfg);
            let connector = TlsConnector::from(local.client_cfg);

            // 1. TCP Sunucu (1716..=1764)
            let (tcp_listener, local_tcp_port) = match bind_tcp_listener() {
                Ok(v) => v,
                Err(e) => {
                    emit(
                        &ev_tx,
                        &ctx,
                        NetEvent::Log(format!(
                            "TCP portu açılamadı (başka KDE Connect çalışıyor olabilir): {}",
                            e
                        )),
                    );
                    return;
                }
            };

            // 2. UDP Keşif (1716)
            let udp = match bind_udp_discovery_socket() {
                Ok(u) => Arc::new(u),
                Err(e) => {
                    emit(
                        &ev_tx,
                        &ctx,
                        NetEvent::Log(format!("UDP {} açılamadı: {}", PORT, e)),
                    );
                    return;
                }
            };

            let input_engine = tokio::task::spawn_blocking(RemoteInputEngine::new)
                .await
                .unwrap_or_else(|_| RemoteInputEngine::new());

            let shared = SharedRuntime {
                device_id: local.device_id.clone(),
                tcp_port: local_tcp_port,
                state_dir: local.dir.clone(),
                notif_icon,
                config: Arc::new(StdRwLock::new(cfg)),
                sessions: Arc::new(RwLock::new(HashMap::new())),
                selected_peer_id: Arc::new(StdRwLock::new(None)),
                active_transfers: Arc::new(StdMutex::new(HashMap::new())),
                input_engine: Arc::new(StdMutex::new(input_engine)),
                trusted_store: local.trusted_store.clone(),
                contacts: contacts_arc,
                contacts_path,
                contacts_sync_seq: Arc::new(AtomicU64::new(0)),
                discovered: Arc::new(StdRwLock::new(HashMap::new())),
                known_peers: known_peers_arc,
                in_flight: Arc::new(StdMutex::new(HashMap::new())),
                scan_running: Arc::new(AtomicBool::new(false)),
                ev_tx: ev_tx.clone(),
                ctx: ctx.clone(),
                flags: flags.clone(),
                clipboard_to_pc_tx,
                tray_handle: Arc::new(RwLock::new(tray_handle_opt)),
                acceptor: acceptor.clone(),
                connector: connector.clone(),
                paused_players: Arc::new(StdRwLock::new(Vec::new())),
                call_muted_by_us: Arc::new(AtomicBool::new(false)),
                disconnect_generation: Arc::new(AtomicU64::new(0)),
                guest_drop: Arc::new(RwLock::new(None)),
                call_history: call_history_arc,
                photo_backup_running: Arc::new(AtomicBool::new(false)),
                last_auto_backup_by_peer: Arc::new(StdMutex::new(HashMap::new())),
            };

            shared.emit_local_system_state();

            // 1a. Tek-örnek Unix soketi IPC sunucusu (sağ tık menüsü & global kısayollar)
            {
                let (ipc_tx, mut ipc_rx) = mpsc::unbounded_channel::<IpcCommand>();
                ipc::spawn_ipc_server(ipc_tx);
                let cmd_ipc = cmd_tx_for_ipc.clone();
                let ev_ipc = ev_tx.clone();
                let ctx_ipc = ctx.clone();
                let flags_ipc = flags.clone();
                let daemon_ipc = daemon_tx.clone();
                tokio::spawn(async move {
                    while let Some(cmd) = ipc_rx.recv().await {
                        match cmd {
                            IpcCommand::ShowWindow => {
                                if let Some(ref dtx) = daemon_ipc {
                                    let _ = dtx.send(DaemonAction::OpenGui);
                                } else {
                                    flags_ipc.window_visible.store(true, Ordering::Relaxed);
                                    emit(&ev_ipc, &ctx_ipc, NetEvent::ShowWindowRequested);
                                }
                            }
                            IpcCommand::SendFiles(paths) => {
                                for p in paths {
                                    let _ = cmd_ipc.send(UiCommand::SendFile(PathBuf::from(p)));
                                }
                            }
                            IpcCommand::SendUrl(url) => {
                                let _ = cmd_ipc.send(UiCommand::SendUrl(url));
                            }
                            IpcCommand::RingPhone => {
                                let _ = cmd_ipc.send(UiCommand::FindMyPhone);
                            }
                            IpcCommand::SendClipboard => {
                                let _ = cmd_ipc.send(UiCommand::SendCurrentClipboard);
                            }
                            IpcCommand::TakePhoto => {
                                let _ = cmd_ipc.send(UiCommand::RequestPhonePhoto);
                            }
                            IpcCommand::TakeScreenshot { region } => {
                                let _ = cmd_ipc.send(UiCommand::SendScreenshot { region });
                            }
                            IpcCommand::NotifyPhone { message } => {
                                let _ = cmd_ipc.send(UiCommand::Ping(message));
                            }
                            IpcCommand::MirrorScreen { wireless } => {
                                let _ = cmd_ipc.send(UiCommand::LaunchScrcpy { wireless });
                            }
                        }
                    }
                });
            }

            if local_tcp_port != PORT {
                emit(
                    &ev_tx,
                    &ctx,
                    NetEvent::Log(format!(
                        "TCP {} meşguldü; alternatif KDE Connect portu TCP:{} kullanılıyor.",
                        PORT, local_tcp_port
                    )),
                );
            }

            // 1b. Gelen TCP bağlantıları (Telefon bize bağlanır -> biz TLS İstemci oluruz)
            {
                let shared = shared.clone();
                tokio::spawn(async move {
                    loop {
                        if let Ok((mut socket, addr)) = tcp_listener.accept().await {
                            let shared = shared.clone();
                            tokio::spawn(async move {
                                configure_tcp_stream(&socket);
                                let line = match tokio::time::timeout(
                                    Duration::from_secs(3),
                                    read_identity_line(&mut socket),
                                )
                                .await
                                {
                                    Ok(Ok(l)) => l,
                                    Ok(Err(e)) => {
                                        emit(
                                            &shared.ev_tx,
                                            &shared.ctx,
                                            NetEvent::Log(format!(
                                                "Gelen TCP kimlik okunamadı ({}): {}",
                                                addr, e
                                            )),
                                        );
                                        return;
                                    }
                                    Err(_) => {
                                        emit(
                                            &shared.ev_tx,
                                            &shared.ctx,
                                            NetEvent::Log(format!(
                                                "Gelen TCP kimlik zaman aşımı ({})",
                                                addr
                                            )),
                                        );
                                        return;
                                    }
                                };

                                let Ok(ident) = serde_json::from_str::<NetworkPacket>(&line) else {
                                    emit(
                                        &shared.ev_tx,
                                        &shared.ctx,
                                        NetEvent::Log(format!(
                                            "Geçersiz TCP kimlik paketi ({})",
                                            addr
                                        )),
                                    );
                                    return;
                                };
                                if ident.packet_type != "kdeconnect.identity" {
                                    return;
                                }
                                if let Some(target_id) = ident.body["targetDeviceId"].as_str() {
                                    if !target_id.is_empty() && target_id != shared.device_id {
                                        return;
                                    }
                                }
                                let peer_id = ident.body["deviceId"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_string();
                                if peer_id.is_empty() || peer_id == shared.device_id {
                                    return;
                                }
                                let peer_proto =
                                    ident.body["protocolVersion"].as_u64().unwrap_or(7);
                                let mut peer_name = ident.body["deviceName"]
                                    .as_str()
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                let remote_tcp_port =
                                    ident.body["tcpPort"].as_u64().unwrap_or(PORT as u64) as u16;

                                emit(
                                    &shared.ev_tx,
                                    &shared.ctx,
                                    NetEvent::Log(format!(
                                        "Gelen bağlantı: {} ({}, v{})",
                                        if peer_name.is_empty() {
                                            &peer_id
                                        } else {
                                            &peer_name
                                        },
                                        addr,
                                        peer_proto
                                    )),
                                );

                                let server_name =
                                    ServerName::try_from("kdeconnect.local").unwrap();
                                match tokio::time::timeout(
                                    Duration::from_secs(5),
                                    shared.connector.connect(server_name, socket),
                                )
                                .await
                                {
                                    Ok(Ok(mut tls_stream)) => {
                                        let peer_cert = tls_stream
                                            .get_ref()
                                            .1
                                            .peer_certificates()
                                            .and_then(|c| c.first())
                                            .map(|c| c.as_ref().to_vec());

                                        let mut negotiated_proto = peer_proto.min(8);
                                        let mut initial_pkt = None;

                                        // Protokol v8: TLS kurulduktan sonra şifreli kimlik değişimi
                                        if peer_proto >= 8 {
                                            if let Ok(wire) = NetworkPacket::encrypted_identity(
                                                &shared.device_id,
                                                &shared.device_name(),
                                            )
                                            .to_wire()
                                            {
                                                if tls_stream
                                                    .write_all(wire.as_bytes())
                                                    .await
                                                    .is_err()
                                                    || tls_stream.flush().await.is_err()
                                                {
                                                    return;
                                                }
                                            }
                                            match read_encrypted_identity_line(
                                                &mut tls_stream,
                                                Duration::from_secs(2),
                                            )
                                            .await
                                            {
                                                Ok(Some(enc_pkt)) => {
                                                    if enc_pkt.packet_type == "kdeconnect.identity"
                                                    {
                                                        let enc_id = enc_pkt.body["deviceId"]
                                                            .as_str()
                                                            .unwrap_or_default();
                                                        if enc_id != peer_id {
                                                            emit(
                                                                &shared.ev_tx,
                                                                &shared.ctx,
                                                                NetEvent::SecurityAlert(
                                                                    "TLS sonrası cihaz kimliği uyuşmadı; bağlantı kesildi."
                                                                        .into(),
                                                                ),
                                                            );
                                                            return;
                                                        }
                                                        if let Some(n) = enc_pkt.body["deviceName"]
                                                            .as_str()
                                                            .filter(|s| !s.trim().is_empty())
                                                        {
                                                            peer_name = n.trim().to_string();
                                                        }
                                                        negotiated_proto = enc_pkt.body
                                                            ["protocolVersion"]
                                                            .as_u64()
                                                            .unwrap_or(8)
                                                            .min(8);
                                                    } else {
                                                        negotiated_proto = 7;
                                                        initial_pkt = Some(enc_pkt);
                                                    }
                                                }
                                                Ok(None) => {
                                                    negotiated_proto = 7;
                                                }
                                                Err(e) => {
                                                    emit(
                                                        &shared.ev_tx,
                                                        &shared.ctx,
                                                        NetEvent::Log(format!(
                                                            "v8 şifreli kimlik hatası ({}): {}",
                                                            addr, e
                                                        )),
                                                    );
                                                    return;
                                                }
                                            }
                                        }

                                        if peer_name.is_empty() {
                                            peer_name = shared
                                                .trusted_store
                                                .lookup_name(&peer_id)
                                                .unwrap_or_else(|| "Telefon".to_string());
                                        }
                                        shared.record_discovered(
                                            peer_id.clone(),
                                            peer_name.clone(),
                                            addr.ip(),
                                            remote_tcp_port,
                                            negotiated_proto,
                                            "Gelen TCP",
                                        );

                                        handle_session(
                                            tls_stream,
                                            peer_id,
                                            peer_name,
                                            addr.ip(),
                                            peer_cert,
                                            negotiated_proto,
                                            initial_pkt,
                                            shared,
                                        )
                                        .await;
                                    }
                                    Ok(Err(e)) => emit(
                                        &shared.ev_tx,
                                        &shared.ctx,
                                        NetEvent::Log(format!("TLS İstemci hatası ({}): {e}", addr)),
                                    ),
                                    Err(_) => emit(
                                        &shared.ev_tx,
                                        &shared.ctx,
                                        NetEvent::Log(format!(
                                            "TLS İstemci zaman aşımı ({})",
                                            addr
                                        )),
                                    ),
                                }
                            });
                        }
                    }
                });
            }

            // 2b. mDNS (_kdeconnect._udp.local) Dinleyici + Yanıtlayıcı
            {
                let init_ifaces =
                    tokio::task::spawn_blocking(tailscale::list_local_ipv4_interfaces)
                        .await
                        .unwrap_or_default();
                if let Some(mdns_sock) = mdns::bind_mdns_socket(&init_ifaces) {
                    let mdns_sock = Arc::new(mdns_sock);
                    let shared_mdns = shared.clone();
                    let udp_mdns = udp.clone();
                    emit(
                        &ev_tx,
                        &ctx,
                        NetEvent::Log(
                            "mDNS (_kdeconnect._udp.local) keşif dinleyicisi aktif.".into(),
                        ),
                    );
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        loop {
                            let Ok((len, src)) = mdns_sock.recv_from(&mut buf).await else {
                                continue;
                            };
                            let pkt = &buf[..len];
                            let src_v4 = match src.ip() {
                                IpAddr::V4(v4) => v4,
                                IpAddr::V6(_) => continue,
                            };

                            if mdns::is_kdeconnect_query(pkt) {
                                let dev_name = shared_mdns.device_name();
                                let ifaces = tokio::task::spawn_blocking(
                                    tailscale::list_local_ipv4_interfaces,
                                )
                                .await
                                .unwrap_or_default();
                                for iface in &ifaces {
                                    let ann = mdns::build_announcement(
                                        &shared_mdns.device_id,
                                        &dev_name,
                                        shared_mdns.tcp_port,
                                        iface.ip,
                                    );
                                    let _ = mdns_sock
                                        .send_to(
                                            &ann,
                                            SocketAddrV4::new(
                                                mdns::MDNS_MULTICAST_IP,
                                                mdns::MDNS_PORT,
                                            ),
                                        )
                                        .await;
                                }
                                continue;
                            }

                            let peers = mdns::parse_mdns_response(pkt, src_v4);
                            for peer in peers {
                                if peer.device_id == shared_mdns.device_id {
                                    continue;
                                }
                                let peer_ip = IpAddr::V4(peer.ip);
                                let display_name = peer
                                    .device_name
                                    .clone()
                                    .unwrap_or_else(|| "Telefon".to_string());
                                shared_mdns.record_discovered(
                                    peer.device_id.clone(),
                                    display_name.clone(),
                                    peer_ip,
                                    peer.tcp_port,
                                    peer.protocol_version,
                                    "mDNS",
                                );

                                if shared_mdns.is_peer_connected(&peer.device_id).await {
                                    continue;
                                }
                                if !shared_mdns.try_claim_in_flight(peer_ip, Duration::from_secs(2))
                                {
                                    continue;
                                }

                                emit(
                                    &shared_mdns.ev_tx,
                                    &shared_mdns.ctx,
                                    NetEvent::Log(format!(
                                        "mDNS ile cihaz bulundu: {} ({}:{}, v{})",
                                        display_name,
                                        peer_ip,
                                        peer.tcp_port,
                                        peer.protocol_version
                                    )),
                                );

                                let shared_conn = shared_mdns.clone();
                                let udp_conn = udp_mdns.clone();
                                tokio::spawn(async move {
                                    connect_to_peer_tcp(
                                        peer_ip,
                                        peer.tcp_port,
                                        Some(peer.device_id),
                                        peer.device_name,
                                        Some(peer.protocol_version),
                                        "mDNS",
                                        shared_conn,
                                        udp_conn,
                                        Duration::from_secs(3),
                                        false,
                                    )
                                    .await;
                                });
                            }
                        }
                    });
                }
            }

            // 2c. UDP Dinleyici (16 KB tampon)
            {
                let udp_rx = udp.clone();
                let shared = shared.clone();

                tokio::spawn(async move {
                    let mut buf = [0u8; 16384];
                    loop {
                        if let Ok((len, src)) = udp_rx.recv_from(&mut buf).await {
                            let Ok(text) = std::str::from_utf8(&buf[..len]) else {
                                continue;
                            };
                            let Ok(pkt) = serde_json::from_str::<NetworkPacket>(text) else {
                                continue;
                            };
                            if pkt.packet_type != "kdeconnect.identity" {
                                continue;
                            }
                            let peer_id = pkt.body["deviceId"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string();
                            if peer_id.is_empty() || peer_id == shared.device_id {
                                continue;
                            }

                            let peer_name_opt = pkt.body["deviceName"]
                                .as_str()
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty());
                            let peer_name_log = peer_name_opt
                                .clone()
                                .or_else(|| shared.trusted_store.lookup_name(&peer_id))
                                .unwrap_or_else(|| "Telefon".to_string());
                            let tcp_port =
                                pkt.body["tcpPort"].as_u64().unwrap_or(PORT as u64) as u16;
                            let peer_proto = pkt.body["protocolVersion"].as_u64().unwrap_or(7);

                            shared.record_discovered(
                                peer_id.clone(),
                                peer_name_log.clone(),
                                src.ip(),
                                tcp_port,
                                peer_proto,
                                "UDP",
                            );

                            if shared.is_peer_connected(&peer_id).await {
                                continue;
                            }
                            if !shared.try_claim_in_flight(src.ip(), Duration::from_secs(2)) {
                                continue;
                            }

                            emit(
                                &shared.ev_tx,
                                &shared.ctx,
                                NetEvent::Log(format!(
                                    "UDP ile cihaz bulundu: {} ({}:{}, v{})",
                                    peer_name_log,
                                    src.ip(),
                                    tcp_port,
                                    peer_proto
                                )),
                            );

                            let shared_conn = shared.clone();
                            let udp_conn = udp_rx.clone();
                            tokio::spawn(async move {
                                connect_to_peer_tcp(
                                    src.ip(),
                                    tcp_port,
                                    Some(peer_id),
                                    peer_name_opt,
                                    Some(peer_proto),
                                    "UDP",
                                    shared_conn,
                                    udp_conn,
                                    Duration::from_secs(3),
                                    false,
                                )
                                .await;
                            });
                        }
                    }
                });
            }

            // İlk başlangıç taraması
            {
                let (lan_ip, ts_init, _) =
                    probe_network_and_tailscale(&udp, &shared, false).await;
                if let Some(ip) = lan_ip {
                    emit(&ev_tx, &ctx, NetEvent::Log(format!("Yerel ağ IP: {}", ip)));
                }
                if let Some(ts_ip) = ts_init.self_ip {
                    let online_cnt = ts_init.peers.iter().filter(|p| p.online).count();
                    emit(
                        &ev_tx,
                        &ctx,
                        NetEvent::Log(format!(
                            "Tailscale aktif: {} ({} çevrimiçi cihaz)",
                            ts_ip, online_cnt
                        )),
                    );
                }
                let udp_init = udp.clone();
                let shared_init = shared.clone();
                tokio::spawn(async move {
                    run_discovery_scan(udp_init, shared_init, false).await;
                });
            }

            // Arka planda 15 sn aralıkla otomatik yeniden bağlanma (çoklu cihaz destekli)
            {
                let udp_auto = udp.clone();
                let shared_auto = shared.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_secs(15)).await;
                        let need_scan = {
                            let sess = shared_auto.sessions.read().await;
                            if sess.is_empty() {
                                true
                            } else {
                                let trusted = shared_auto.trusted_store.list();
                                trusted.iter().any(|tp| !sess.contains_key(&tp.device_id))
                            }
                        };
                        if need_scan {
                            run_discovery_scan(udp_auto.clone(), shared_auto.clone(), false).await;
                        }
                    }
                });
            }

            // 3. Komut Döngüsü
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    UiCommand::Scan => {
                        let udp_s = udp.clone();
                        let shared_s = shared.clone();
                        tokio::spawn(async move {
                            run_discovery_scan(udp_s, shared_s, true).await;
                        });
                    }
                    UiCommand::RefreshNetworkInfo => {
                        let _ = probe_network_and_tailscale(&udp, &shared, false).await;
                    }
                    UiCommand::RefreshLocalSystemState => {
                        shared.emit_local_system_state();
                    }
                    UiCommand::SelectPeer(peer_id) => {
                        if shared.is_peer_connected(&peer_id).await {
                            *shared.selected_peer_id.write().unwrap() = Some(peer_id);
                            shared.emit_sessions_snapshot().await;
                        }
                    }
                    UiCommand::DisconnectPeer(target_opt) => {
                        if let Some(pid) =
                            shared.resolve_target_peer_id(target_opt.as_deref()).await
                        {
                            let removed = shared.sessions.write().await.remove(&pid);
                            if let Some(sess) = removed {
                                if let Some(ref sftp_info) = sess.sftp {
                                    if let Some(ref mnt) = sftp_info.local_mount {
                                        sftp::unmount_sftp_path(mnt);
                                    }
                                }
                                let _ = sess.close_tx.try_send(());
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!("Bağlantı kesildi: {}", sess.peer_name)),
                                );
                                shared.emit_sessions_snapshot().await;
                            }
                        }
                    }
                    UiCommand::ConnectPeer { ip, port } => {
                        let clean_ip = ip.trim().to_string();
                        if let Ok(parsed_ip) = clean_ip.parse::<IpAddr>() {
                            let discovered_hint = {
                                let guard = shared.discovered.read().unwrap();
                                guard
                                    .values()
                                    .find(|p| p.ip == clean_ip && p.tcp_port == port)
                                    .cloned()
                            };
                            let _ = udp_send_unicast(
                                &udp,
                                &clean_ip,
                                &shared.device_id,
                                &shared.device_name(),
                                shared.tcp_port,
                            )
                            .await;
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::Log(format!(
                                    "Doğrudan bağlanılıyor -> {}:{}...",
                                    clean_ip, port
                                )),
                            );
                            let shared_c = shared.clone();
                            let udp_c = udp.clone();
                            tokio::spawn(async move {
                                connect_to_peer_tcp(
                                    parsed_ip,
                                    port,
                                    discovered_hint.as_ref().map(|p| p.device_id.clone()),
                                    discovered_hint.as_ref().map(|p| p.name.clone()),
                                    discovered_hint.as_ref().map(|p| p.protocol_version),
                                    "Manuel",
                                    shared_c,
                                    udp_c,
                                    Duration::from_secs(3),
                                    false,
                                )
                                .await;
                            });
                        }
                    }
                    UiCommand::ConnectManualIp(ip_str) => {
                        let clean_ip = ip_str.trim().to_string();
                        if !clean_ip.is_empty() {
                            let discovered_hint = {
                                let guard = shared.discovered.read().unwrap();
                                guard.values().find(|p| p.ip == clean_ip).cloned()
                            };
                            let target_port = discovered_hint
                                .as_ref()
                                .map(|p| p.tcp_port)
                                .unwrap_or(PORT);
                            match udp_send_unicast(
                                &udp,
                                &clean_ip,
                                &shared.device_id,
                                &shared.device_name(),
                                shared.tcp_port,
                            )
                            .await
                            {
                                Ok(_) => emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!(
                                        "Doğrudan kimlik paketi + TCP bağlantısı deneniyor -> {}:{}",
                                        clean_ip, target_port
                                    )),
                                ),
                                Err(e) => emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!(
                                        "Doğrudan IP UDP hatası ({}): {}",
                                        clean_ip, e
                                    )),
                                ),
                            }
                            if let Ok(parsed_ip) = clean_ip.parse::<IpAddr>() {
                                let shared_c = shared.clone();
                                let udp_c = udp.clone();
                                tokio::spawn(async move {
                                    connect_to_peer_tcp(
                                        parsed_ip,
                                        target_port,
                                        discovered_hint.as_ref().map(|p| p.device_id.clone()),
                                        discovered_hint.as_ref().map(|p| p.name.clone()),
                                        discovered_hint.as_ref().map(|p| p.protocol_version),
                                        "Manuel IP",
                                        shared_c,
                                        udp_c,
                                        Duration::from_secs(3),
                                        false,
                                    )
                                    .await;
                                });
                            }
                        }
                    }
                    UiCommand::CancelTransfer(transfer_id) => {
                        if let Some(flag) = shared
                            .active_transfers
                            .lock()
                            .unwrap()
                            .get(&transfer_id)
                            .cloned()
                        {
                            flag.store(true, Ordering::Relaxed);
                        }
                    }
                    UiCommand::CopyLocal(text) => {
                        let _ = shared
                            .clipboard_to_pc_tx
                            .send(LocalClipboardMsg::SetLocalOnly(text));
                    }
                    UiCommand::SaveConfig(new_cfg) => {
                        flags
                            .clipboard_enabled
                            .store(new_cfg.clipboard_sync, Ordering::Relaxed);
                        flags
                            .desktop_notifications
                            .store(new_cfg.desktop_notifications, Ordering::Relaxed);
                        flags
                            .auto_copy_otp
                            .store(new_cfg.auto_copy_otp, Ordering::Relaxed);
                        flags
                            .auto_pause_media
                            .store(new_cfg.auto_pause_media_on_call, Ordering::Relaxed);
                        flags
                            .auto_open_urls
                            .store(new_cfg.auto_open_shared_urls, Ordering::Relaxed);
                        flags
                            .auto_tailscale
                            .store(new_cfg.auto_tailscale_discovery, Ordering::Relaxed);
                        new_cfg.save(&shared.state_dir);

                        let cmds_pkt = if new_cfg.remote_commands_enabled {
                            Some(NetworkPacket::runcommand_list(&new_cfg.remote_commands))
                        } else {
                            Some(NetworkPacket::runcommand_list(&[]))
                        };
                        let kbd_pkt =
                            NetworkPacket::mousepad_keyboard_state(new_cfg.remote_input_enabled);

                        *shared.config.write().unwrap() = new_cfg;

                        // Bağlı ve eşleşmiş tüm cihazlara güncel komut listesi ve klavye durumunu anında bildir
                        let senders: Vec<mpsc::Sender<NetworkPacket>> = shared
                            .sessions
                            .read()
                            .await
                            .values()
                            .filter(|s| s.paired)
                            .map(|s| s.tx.clone())
                            .collect();
                        for tx in senders {
                            let _ = tx.send(kbd_pkt.clone()).await;
                            if let Some(ref cp) = cmds_pkt {
                                let _ = tx.send(cp.clone()).await;
                            }
                        }
                    }
                    UiCommand::RunLocalCommand(cmd_str) => {
                        let trimmed = cmd_str.trim().to_string();
                        if !trimmed.is_empty() {
                            let _ = StdCommand::new("sh")
                                .args(["-c", &trimmed])
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .spawn();
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::Log(format!("Yerel komut çalıştırıldı: {}", trimmed)),
                            );
                        }
                    }
                    UiCommand::EnableUinputPermission => {
                        let shared_u = shared.clone();
                        tokio::task::spawn_blocking(move || {
                            let ok = remote_input::install_uinput_permission_via_pkexec();
                            if ok {
                                emit(
                                    &shared_u.ev_tx,
                                    &shared_u.ctx,
                                    NetEvent::Log(
                                        "/dev/uinput yetkisi etkinleştirildi; COSMIC Wayland touchpad & klavye hazır."
                                            .into(),
                                    ),
                                );
                            } else {
                                emit(
                                    &shared_u.ev_tx,
                                    &shared_u.ctx,
                                    NetEvent::Log(
                                        "/dev/uinput yetki işlemi iptal edildi veya başarısız oldu."
                                            .into(),
                                    ),
                                );
                            }
                            shared_u.emit_local_system_state();
                        });
                    }
                    UiCommand::OpenUfwPorts => {
                        let shared_u = shared.clone();
                        tokio::task::spawn_blocking(move || match diagnostics::open_ufw_ports_via_pkexec() {
                            Ok(()) => {
                                emit(
                                    &shared_u.ev_tx,
                                    &shared_u.ctx,
                                    NetEvent::Log(
                                        "UFW güvenlik duvarında 1714:1764 ve 5353/udp portları açıldı."
                                            .into(),
                                    ),
                                );
                            }
                            Err(e) => {
                                emit(
                                    &shared_u.ev_tx,
                                    &shared_u.ctx,
                                    NetEvent::Log(format!("UFW port açma hatası: {}", e)),
                                );
                            }
                        });
                    }
                    UiCommand::LaunchScrcpy { wireless } => {
                        let shared_sc = shared.clone();
                        tokio::spawn(async move {
                            let (peer_ip, peer_name) = {
                                let target_id = shared_sc.resolve_target_peer_id(None).await;
                                let guard = shared_sc.sessions.read().await;
                                target_id
                                    .and_then(|id| guard.get(&id))
                                    .map(|s| (Some(s.peer_ip.to_string()), Some(s.peer_name.clone())))
                                    .unwrap_or((None, None))
                            };
                            let opts = {
                                let cfg = shared_sc.config.read().unwrap();
                                ScrcpyOptions {
                                    wireless,
                                    peer_ip,
                                    peer_name,
                                    audio: cfg.scrcpy_audio,
                                    turn_screen_off: cfg.scrcpy_turn_screen_off,
                                    max_size: cfg.scrcpy_max_size,
                                    max_fps: cfg.scrcpy_max_fps,
                                }
                            };
                            let res = tokio::task::spawn_blocking(move || scrcpy::launch_scrcpy(&opts))
                                .await;
                            match res {
                                Ok(Ok(msg)) => emit(&shared_sc.ev_tx, &shared_sc.ctx, NetEvent::Log(msg)),
                                Ok(Err(e)) => emit(
                                    &shared_sc.ev_tx,
                                    &shared_sc.ctx,
                                    NetEvent::Log(format!("Ekran yansıtma: {}", e)),
                                ),
                                Err(e) => emit(
                                    &shared_sc.ev_tx,
                                    &shared_sc.ctx,
                                    NetEvent::Log(format!("Ekran yansıtma hatası: {}", e)),
                                ),
                            }
                        });
                    }
                    UiCommand::StartGuestDrop(path) => {
                        let shared_gd = shared.clone();
                        tokio::spawn(async move {
                            if let Some(prev) = shared_gd.guest_drop.write().await.take() {
                                prev.stop();
                            }
                            let host_ip = tokio::task::spawn_blocking(|| {
                                tailscale::detect_lan_ip()
                                    .or_else(|| tailscale::query_tailscale().self_ip)
                                    .unwrap_or_else(|| "127.0.0.1".to_string())
                            })
                            .await
                            .unwrap_or_else(|_| "127.0.0.1".to_string());

                            let shared_cb = shared_gd.clone();
                            match guest_drop::start_guest_drop(path, host_ip, move |fname, count| {
                                emit(
                                    &shared_cb.ev_tx,
                                    &shared_cb.ctx,
                                    NetEvent::GuestDropDownloadCount(count),
                                );
                                emit(
                                    &shared_cb.ev_tx,
                                    &shared_cb.ctx,
                                    NetEvent::Log(format!(
                                        "Misafir QR indirme: {} ({}. indirme tamamlandı)",
                                        fname, count
                                    )),
                                );
                                shared_cb.play_sound(SoundCue::Done);
                            })
                            .await
                            {
                                Ok(handle) => {
                                    let info = handle.info.clone();
                                    *shared_gd.guest_drop.write().await = Some(handle);
                                    emit(
                                        &shared_gd.ev_tx,
                                        &shared_gd.ctx,
                                        NetEvent::Log(format!(
                                            "Misafir QR paylaşımı aktif: {} -> {}",
                                            info.filename, info.url
                                        )),
                                    );
                                    emit(
                                        &shared_gd.ev_tx,
                                        &shared_gd.ctx,
                                        NetEvent::GuestDropChanged(Some(info)),
                                    );
                                }
                                Err(e) => {
                                    emit(
                                        &shared_gd.ev_tx,
                                        &shared_gd.ctx,
                                        NetEvent::Log(format!("Misafir QR paylaşım hatası: {}", e)),
                                    );
                                    emit(
                                        &shared_gd.ev_tx,
                                        &shared_gd.ctx,
                                        NetEvent::GuestDropChanged(None),
                                    );
                                }
                            }
                        });
                    }
                    UiCommand::StopGuestDrop => {
                        let shared_gd = shared.clone();
                        tokio::spawn(async move {
                            if let Some(prev) = shared_gd.guest_drop.write().await.take() {
                                prev.stop();
                                emit(
                                    &shared_gd.ev_tx,
                                    &shared_gd.ctx,
                                    NetEvent::Log("Misafir QR paylaşımı durduruldu.".into()),
                                );
                            }
                            emit(
                                &shared_gd.ev_tx,
                                &shared_gd.ctx,
                                NetEvent::GuestDropChanged(None),
                            );
                        });
                    }
                    UiCommand::PickFilesToSend { directory } => {
                        let shared_pk = shared.clone();
                        let cmd_pk = cmd_tx_for_picker.clone();
                        tokio::spawn(async move {
                            let (title, accept) = if directory {
                                ("Telefona Gönderilecek Klasörü Seç (ZIP)", "Gönder")
                            } else {
                                ("Telefona Gönderilecek Dosyaları Seç", "Gönder")
                            };
                            match file_picker::pick_paths(title, accept, !directory, directory).await
                            {
                                Ok(paths) if !paths.is_empty() => {
                                    let count = paths.len();
                                    for p in paths {
                                        let _ = cmd_pk.send(UiCommand::SendFile(p));
                                    }
                                    emit(
                                        &shared_pk.ev_tx,
                                        &shared_pk.ctx,
                                        NetEvent::Toast(format!(
                                            "📤 {} öğe telefona gönderiliyor...",
                                            count
                                        )),
                                    );
                                }
                                Ok(_) => {}
                                Err(e) => {
                                    emit(
                                        &shared_pk.ev_tx,
                                        &shared_pk.ctx,
                                        NetEvent::Log(format!("Dosya seçici hatası: {}", e)),
                                    );
                                    emit(
                                        &shared_pk.ev_tx,
                                        &shared_pk.ctx,
                                        NetEvent::Toast(format!("Dosya seçici açılamadı: {}", e)),
                                    );
                                }
                            }
                        });
                    }
                    UiCommand::PickFolderForConfig { target } => {
                        let shared_pk = shared.clone();
                        tokio::spawn(async move {
                            let title = match target {
                                FolderPickTarget::DownloadDir => "İndirme Klasörünü Seç",
                                FolderPickTarget::PhotoBackupDir => {
                                    "Fotoğraf Yedekleme Klasörünü Seç"
                                }
                            };
                            match file_picker::pick_paths(title, "Seç", false, true).await {
                                Ok(paths) => {
                                    if let Some(p) = paths.into_iter().next() {
                                        let path_str = p.to_string_lossy().into_owned();
                                        emit(
                                            &shared_pk.ev_tx,
                                            &shared_pk.ctx,
                                            NetEvent::FolderPicked {
                                                target,
                                                path: path_str,
                                            },
                                        );
                                        emit(
                                            &shared_pk.ev_tx,
                                            &shared_pk.ctx,
                                            NetEvent::Toast("📁 Klasör güncellendi".into()),
                                        );
                                    }
                                }
                                Err(e) => {
                                    emit(
                                        &shared_pk.ev_tx,
                                        &shared_pk.ctx,
                                        NetEvent::Toast(format!("Klasör seçici açılamadı: {}", e)),
                                    );
                                }
                            }
                        });
                    }
                    UiCommand::RunPhotoBackupNow => {
                        let shared_bk = shared.clone();
                        tokio::spawn(async move {
                            let Some(target_id) = shared_bk.resolve_target_peer_id(None).await
                            else {
                                emit(
                                    &shared_bk.ev_tx,
                                    &shared_bk.ctx,
                                    NetEvent::Toast(
                                        "Yedekleme için önce bir telefon bağlayın".into(),
                                    ),
                                );
                                return;
                            };
                            let existing_mount = {
                                let guard = shared_bk.sessions.read().await;
                                guard.get(&target_id).and_then(|s| {
                                    if !s.paired {
                                        return None;
                                    }
                                    let m = s
                                        .sftp
                                        .as_ref()
                                        .and_then(|info| info.local_mount.as_deref())
                                        .filter(|m| !m.starts_with("sftp://"))
                                        .map(PathBuf::from)?;
                                    Some((s.peer_name.clone(), m))
                                })
                            };
                            if let Some((pname, mount_root)) = existing_mount {
                                spawn_photo_backup_task(
                                    shared_bk,
                                    mount_root,
                                    target_id,
                                    pname,
                                    false,
                                );
                            } else {
                                let mut requested = false;
                                {
                                    let mut guard = shared_bk.sessions.write().await;
                                    if let Some(sess) = guard.get_mut(&target_id) {
                                        if sess.paired {
                                            sess.sftp_auto_mount_pending = true;
                                            sess.sftp_backup_pending = true;
                                            let _ = sess
                                                .tx
                                                .try_send(NetworkPacket::sftp_start_browsing());
                                            requested = true;
                                        }
                                    }
                                }
                                if requested {
                                    emit(
                                        &shared_bk.ev_tx,
                                        &shared_bk.ctx,
                                        NetEvent::PhotoBackupStatus {
                                            running: true,
                                            message:
                                                "Telefon hafızası (SFTP) bağlanıyor, ardından yedekleme başlayacak..."
                                                    .into(),
                                        },
                                    );
                                    emit(
                                        &shared_bk.ev_tx,
                                        &shared_bk.ctx,
                                        NetEvent::Toast(
                                            "📸 SFTP bağlanıyor, yedekleme birazdan başlayacak..."
                                                .into(),
                                        ),
                                    );
                                } else {
                                    emit(
                                        &shared_bk.ev_tx,
                                        &shared_bk.ctx,
                                        NetEvent::Toast(
                                            "Önce cihazı eşleştirip SFTP izni verin".into(),
                                        ),
                                    );
                                }
                            }
                        });
                    }
                    UiCommand::RecordCallSmsReply {
                        peer_name,
                        caller,
                        number,
                        reply_text,
                    } => {
                        let entries = {
                            let mut hist = shared.call_history.write().unwrap();
                            hist.record_sms_reply(
                                &peer_name,
                                &caller,
                                &number,
                                &reply_text,
                                now_ms(),
                            );
                            hist.save(&shared.state_dir);
                            hist.entries.clone()
                        };
                        emit(
                            &ev_tx,
                            &ctx,
                            NetEvent::CallHistoryUpdated(entries),
                        );
                    }
                    UiCommand::ClearCallHistory => {
                        let entries = {
                            let mut hist = shared.call_history.write().unwrap();
                            hist.clear();
                            hist.save(&shared.state_dir);
                            hist.entries.clone()
                        };
                        emit(&ev_tx, &ctx, NetEvent::CallHistoryUpdated(entries));
                        emit(&ev_tx, &ctx, NetEvent::Toast("Arama geçmişi temizlendi".into()));
                    }
                    UiCommand::RefreshGallery => {
                        let shared_gal = shared.clone();
                        tokio::spawn(async move {
                            let target_id = shared_gal.resolve_target_peer_id(None).await;
                            let mount_opt: Option<PathBuf> = {
                                let guard = shared_gal.sessions.read().await;
                                target_id
                                    .as_ref()
                                    .and_then(|id| guard.get(id))
                                    .and_then(|s| s.sftp.as_ref())
                                    .and_then(|info| info.local_mount.as_deref())
                                    .filter(|m| !m.starts_with("sftp://"))
                                    .map(PathBuf::from)
                            };

                            let Some(mount_root) = mount_opt else {
                                // Eğer bağlı telefon varsa sessizce SFTP başlatmayı dene
                                if let Some(pid) = target_id {
                                    let mut guard = shared_gal.sessions.write().await;
                                    if let Some(sess) = guard.get_mut(&pid) {
                                        if sess.paired {
                                            sess.sftp_auto_mount_pending = true;
                                            let _ = sess
                                                .tx
                                                .try_send(NetworkPacket::sftp_start_browsing());
                                        }
                                    }
                                }
                                emit(
                                    &shared_gal.ev_tx,
                                    &shared_gal.ctx,
                                    NetEvent::GalleryLoaded {
                                        photos: Vec::new(),
                                        error: Some(
                                            "Telefon hafızası henüz yerel olarak bağlı değil. SFTP isteği gönderildi — birkaç saniye sonra 'Yenile' butonuna basın (sshfs kurulu olmalıdır)."
                                                .into(),
                                        ),
                                    },
                                );
                                return;
                            };

                            let res = tokio::task::spawn_blocking(move || {
                                gallery::scan_phone_gallery(&mount_root, 36)
                            })
                            .await;
                            match res {
                                Ok(Ok(photos)) => {
                                    emit(
                                        &shared_gal.ev_tx,
                                        &shared_gal.ctx,
                                        NetEvent::GalleryLoaded {
                                            photos,
                                            error: None,
                                        },
                                    );
                                }
                                Ok(Err(e)) => {
                                    emit(
                                        &shared_gal.ev_tx,
                                        &shared_gal.ctx,
                                        NetEvent::GalleryLoaded {
                                            photos: Vec::new(),
                                            error: Some(e.to_string()),
                                        },
                                    );
                                }
                                Err(e) => {
                                    emit(
                                        &shared_gal.ev_tx,
                                        &shared_gal.ctx,
                                        NetEvent::GalleryLoaded {
                                            photos: Vec::new(),
                                            error: Some(e.to_string()),
                                        },
                                    );
                                }
                            }
                        });
                    }
                    UiCommand::DownloadGalleryPhoto(src) => {
                        let shared_dl = shared.clone();
                        let dl_dir = shared.download_dir();
                        tokio::task::spawn_blocking(move || {
                            match gallery::download_gallery_photo(&src, &dl_dir) {
                                Ok(dest) => {
                                    shared_dl.play_sound(SoundCue::Done);
                                    emit(
                                        &shared_dl.ev_tx,
                                        &shared_dl.ctx,
                                        NetEvent::Log(format!(
                                            "Galeri fotoğrafı indirildi: {}",
                                            dest.display()
                                        )),
                                    );
                                    shared_dl.notify(
                                        "Fotoğraf İndirildi".into(),
                                        dest.file_name()
                                            .and_then(|n| n.to_str())
                                            .unwrap_or("foto")
                                            .to_string(),
                                    );
                                }
                                Err(e) => {
                                    emit(
                                        &shared_dl.ev_tx,
                                        &shared_dl.ctx,
                                        NetEvent::Log(format!("Fotoğraf indirme hatası: {}", e)),
                                    );
                                }
                            }
                        });
                    }
                    UiCommand::CopyGalleryPhoto(src) => {
                        let shared_cp = shared.clone();
                        tokio::task::spawn_blocking(move || {
                            match gallery::copy_image_file_to_clipboard(&src) {
                                Ok(()) => {
                                    emit(
                                        &shared_cp.ev_tx,
                                        &shared_cp.ctx,
                                        NetEvent::Log(
                                            "Fotoğraf PC panosuna kopyalandı (Ctrl+V ile yapıştırabilirsin)."
                                                .into(),
                                        ),
                                    );
                                }
                                Err(e) => {
                                    emit(
                                        &shared_cp.ev_tx,
                                        &shared_cp.ctx,
                                        NetEvent::Log(format!("Fotoğraf kopyalama hatası: {}", e)),
                                    );
                                }
                            }
                        });
                    }
                    UiCommand::ControlLocalMpris { player, action } => {
                        let shared_m = shared.clone();
                        tokio::spawn(async move {
                            let req = serde_json::json!({
                                "player": player,
                                "action": action,
                                "requestNowPlaying": true
                            });
                            let responses = tokio::task::spawn_blocking(move || {
                                media::handle_incoming_mpris_request(&req)
                            })
                            .await
                            .unwrap_or_default();

                            let senders: Vec<mpsc::Sender<NetworkPacket>> = shared_m
                                .sessions
                                .read()
                                .await
                                .values()
                                .filter(|s| s.paired)
                                .map(|s| s.tx.clone())
                                .collect();
                            for resp in responses {
                                for tx in &senders {
                                    let _ = tx.send(NetworkPacket::mpris_body(resp.clone())).await;
                                }
                            }
                            shared_m.emit_local_system_state();
                        });
                    }
                    UiCommand::SetLocalSinkVolume {
                        name,
                        volume,
                        muted,
                        make_default,
                    } => {
                        let shared_v = shared.clone();
                        tokio::spawn(async move {
                            let mut req = serde_json::json!({ "name": name });
                            if let Some(obj) = req.as_object_mut() {
                                if let Some(v) = volume {
                                    obj.insert("volume".into(), serde_json::json!(v));
                                }
                                if let Some(m) = muted {
                                    obj.insert("muted".into(), serde_json::json!(m));
                                }
                                if make_default {
                                    obj.insert("enabled".into(), serde_json::json!(true));
                                }
                            }
                            let resp_opt = tokio::task::spawn_blocking(move || {
                                volume::apply_systemvolume_request(&req)
                            })
                            .await
                            .ok()
                            .flatten();

                            if let Some(resp) = resp_opt {
                                let senders: Vec<mpsc::Sender<NetworkPacket>> = shared_v
                                    .sessions
                                    .read()
                                    .await
                                    .values()
                                    .filter(|s| s.paired)
                                    .map(|s| s.tx.clone())
                                    .collect();
                                for tx in senders {
                                    let _ = tx
                                        .send(NetworkPacket::systemvolume_body(resp.clone()))
                                        .await;
                                }
                            }
                            shared_v.emit_local_system_state();
                        });
                    }
                    UiCommand::Unpair(target_id) => {
                        let _ = shared.trusted_store.unpin_peer(&target_id);
                        {
                            let mut guard = shared.sessions.write().await;
                            if let Some(sess) = guard.get_mut(&target_id) {
                                let _ = sess.tx.send(NetworkPacket::pair(false)).await;
                                sess.paired = false;
                                sess.local_approved = false;
                                sess.remote_approved = false;
                            }
                        }
                        emit(
                            &ev_tx,
                            &ctx,
                            NetEvent::TrustedListUpdated {
                                peers: shared.trusted_store.list(),
                            },
                        );
                        shared.emit_sessions_snapshot().await;
                        emit(
                            &ev_tx,
                            &ctx,
                            NetEvent::Log(format!("Cihaz güveni kaldırıldı: {}", target_id)),
                        );
                    }
                    UiCommand::PairPeer(target_opt) => {
                        let resolved_id =
                            shared.resolve_target_peer_id(target_opt.as_deref()).await;
                        let Some(target_id) = resolved_id else {
                            // Henüz TCP oturumu yoksa keşfedilen cihazlardan ilkine otomatik bağlanıp eşleştirme isteği gönder
                            let cand = {
                                let guard = shared.discovered.read().unwrap();
                                if let Some(ref wanted) = target_opt {
                                    guard.get(wanted).cloned()
                                } else {
                                    guard
                                        .values()
                                        .max_by_key(|p| p.last_seen_ms)
                                        .cloned()
                                }
                            };
                            if let Some(peer) = cand {
                                if let Ok(parsed_ip) = peer.ip.parse::<IpAddr>() {
                                    emit(
                                        &ev_tx,
                                        &ctx,
                                        NetEvent::Log(format!(
                                            "{} ({}:{}) cihazına bağlanılıp eşleştirme isteği gönderiliyor...",
                                            peer.name, peer.ip, peer.tcp_port
                                        )),
                                    );
                                    let shared_p = shared.clone();
                                    let udp_p = udp.clone();
                                    let pid = peer.device_id.clone();
                                    let pname = peer.name.clone();
                                    let proto = peer.protocol_version;
                                    let port = peer.tcp_port;
                                    tokio::spawn(async move {
                                        let shared_conn = shared_p.clone();
                                        let pid_c = pid.clone();
                                        let pname_c = pname.clone();
                                        tokio::spawn(async move {
                                            connect_to_peer_tcp(
                                                parsed_ip,
                                                port,
                                                Some(pid_c),
                                                Some(pname_c),
                                                Some(proto),
                                                "Eşleştir",
                                                shared_conn,
                                                udp_p,
                                                Duration::from_secs(3),
                                                false,
                                            )
                                            .await;
                                        });
                                        // Oturumun açılmasını bekle ve eşleştirme paketini yolla
                                        for _ in 0..35 {
                                            tokio::time::sleep(Duration::from_millis(100)).await;
                                            let mut guard = shared_p.sessions.write().await;
                                            if let Some(sess) = guard.get_mut(&pid) {
                                                if !sess.paired {
                                                    sess.local_approved = true;
                                                    let pkt = NetworkPacket::pair_request(
                                                        sess.protocol_version,
                                                    );
                                                    let _ = sess.tx.send(pkt).await;
                                                    emit(
                                                        &shared_p.ev_tx,
                                                        &shared_p.ctx,
                                                        NetEvent::Log(format!(
                                                            "{} cihazına eşleştirme isteği gönderildi; telefondan onaylayın.",
                                                            sess.peer_name
                                                        )),
                                                    );
                                                }
                                                return;
                                            }
                                        }
                                        emit(
                                            &shared_p.ev_tx,
                                            &shared_p.ctx,
                                            NetEvent::Log(format!(
                                                "{} cihazına bağlanılamadı; telefondan eşleştirme isteği göndermeyi veya 'QR / Ağ'dan Yeniden Tara'yı deneyin.",
                                                pname
                                            )),
                                        );
                                    });
                                    continue;
                                }
                            }
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::Log("Bağlı telefon yok. Önce 'QR / Ağ' -> 'Yeniden Tara'ya basın.".into()),
                            );
                            continue;
                        };
                        let mut newly_pinned: Option<(
                            String,
                            String,
                            String,
                            mpsc::Sender<NetworkPacket>,
                        )> = None;
                        let mut sent_info: Option<(String, u64)> = None;
                        {
                            let mut guard = shared.sessions.write().await;
                            if let Some(sess) = guard.get_mut(&target_id) {
                                sess.local_approved = true;
                                let pkt = if sess.remote_approved {
                                    NetworkPacket::pair(true)
                                } else {
                                    NetworkPacket::pair_request(sess.protocol_version)
                                };
                                let _ = sess.tx.send(pkt).await;
                                sent_info = Some((sess.peer_name.clone(), sess.protocol_version));
                                if sess.remote_approved && !sess.paired {
                                    sess.paired = true;
                                    newly_pinned = Some((
                                        sess.peer_id.clone(),
                                        sess.peer_name.clone(),
                                        sess.fingerprint.clone(),
                                        sess.tx.clone(),
                                    ));
                                }
                            }
                        }
                        if let Some((sent_name, sent_proto)) = sent_info {
                            if let Some((pid, pname, fp, tx)) = newly_pinned {
                                finalize_pin(&shared, &pid, &pname, &fp, &tx).await;
                            } else {
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!(
                                        "{} (v{}) cihazına eşleştirme isteği gönderildi; telefondan onay bekleniyor...",
                                        sent_name, sent_proto
                                    )),
                                );
                            }
                        }
                    }
                    UiCommand::DismissNotification { peer_id, notif_id } => {
                        if !notif_id.is_empty() {
                            if let Some(tx) = shared
                                .sessions
                                .read()
                                .await
                                .get(&peer_id)
                                .filter(|s| s.paired)
                                .map(|s| s.tx.clone())
                            {
                                let _ = tx
                                    .send(NetworkPacket::notification_cancel(&notif_id))
                                    .await;
                            }
                        }
                        emit(
                            &ev_tx,
                            &ctx,
                            NetEvent::NotificationRemoved { peer_id, notif_id },
                        );
                    }
                    UiCommand::TriggerNotificationAction {
                        peer_id,
                        notif_id,
                        action,
                    } => {
                        if let Some(tx) = shared
                            .sessions
                            .read()
                            .await
                            .get(&peer_id)
                            .filter(|s| s.paired)
                            .map(|s| s.tx.clone())
                        {
                            let _ = tx
                                .send(NetworkPacket::notification_action(&notif_id, &action))
                                .await;
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::Log(format!("Bildirim aksiyonu gönderildi: {}", action)),
                            );
                        }
                    }
                    UiCommand::OpenSftpFolder {
                        peer_id,
                        folder_index,
                    } => {
                        let sftp_target = {
                            let guard = shared.sessions.read().await;
                            guard.get(&peer_id).and_then(|s| {
                                let info = s.sftp.clone()?;
                                let folder = info.folders.get(folder_index)?.clone();
                                Some((s.peer_name.clone(), info, folder))
                            })
                        };
                        if let Some((pname, info, folder)) = sftp_target {
                            let shared_sftp = shared.clone();
                            tokio::spawn(async move {
                                let res = tokio::task::spawn_blocking(move || {
                                    sftp::open_sftp_folder(&pname, &info, &folder)
                                })
                                .await
                                .unwrap_or_else(|e| Err(e.to_string()));

                                match res {
                                    Ok(mounted_at) => {
                                        {
                                            let mut guard = shared_sftp.sessions.write().await;
                                            if let Some(sess) = guard.get_mut(&peer_id) {
                                                if let Some(ref mut sftp_state) = sess.sftp {
                                                    sftp_state.local_mount =
                                                        Some(mounted_at.clone());
                                                }
                                            }
                                        }
                                        shared_sftp.emit_sessions_snapshot().await;
                                        emit(
                                            &shared_sftp.ev_tx,
                                            &shared_sftp.ctx,
                                            NetEvent::Log(format!(
                                                "Telefon klasörü açıldı: {}",
                                                mounted_at
                                            )),
                                        );
                                        emit(
                                            &shared_sftp.ev_tx,
                                            &shared_sftp.ctx,
                                            NetEvent::Toast("📁 Telefon klasörü açıldı".into()),
                                        );
                                    }
                                    Err(err) => {
                                        emit(
                                            &shared_sftp.ev_tx,
                                            &shared_sftp.ctx,
                                            NetEvent::Log(format!("SFTP açma hatası: {}", err)),
                                        );
                                        emit(
                                            &shared_sftp.ev_tx,
                                            &shared_sftp.ctx,
                                            NetEvent::Toast(format!("SFTP hatası: {}", err)),
                                        );
                                    }
                                }
                            });
                        }
                    }
                    UiCommand::UnmountSftp { peer_id } => {
                        let mut mount_to_close = None;
                        {
                            let mut guard = shared.sessions.write().await;
                            if let Some(sess) = guard.get_mut(&peer_id) {
                                if let Some(ref mut info) = sess.sftp {
                                    mount_to_close = info.local_mount.take();
                                }
                            }
                        }
                        if let Some(mnt) = mount_to_close {
                            sftp::unmount_sftp_path(&mnt);
                            shared.emit_sessions_snapshot().await;
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::Log(format!("SFTP bağlantısı ayrıldı: {}", mnt)),
                            );
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::Toast("Telefon hafızası ayrıldı".into()),
                            );
                        }
                    }
                    UiCommand::SendClipboard(content) => {
                        // Pano metnini bağlı ve eşleşmiş tüm cihazlara eşitle
                        let targets: Vec<(String, mpsc::Sender<NetworkPacket>)> = shared
                            .sessions
                            .read()
                            .await
                            .values()
                            .filter(|s| s.paired)
                            .map(|s| (s.peer_name.clone(), s.tx.clone()))
                            .collect();
                        if !targets.is_empty() {
                            let names: Vec<String> =
                                targets.iter().map(|(n, _)| n.clone()).collect();
                            for (_, tx) in targets {
                                let _ = tx.send(NetworkPacket::clipboard(&content)).await;
                            }
                            let label_peer = names.join(", ");
                            let preview: String = content.chars().take(48).collect();
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::ClipboardSynced(format!(
                                    "PC → {}: {}",
                                    label_peer, preview
                                )),
                            );
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::ClipboardEntryAdded(ClipboardEntry {
                                    text: content,
                                    from_phone: false,
                                    peer_name: label_peer,
                                    date_ms: now_ms(),
                                }),
                            );
                        }
                    }
                    other => {
                        let preferred_id = match &other {
                            UiCommand::ReplyNotification { peer_id, .. } => peer_id.as_deref(),
                            _ => None,
                        };
                        let Some(target_id) = shared.resolve_target_peer_id(preferred_id).await
                        else {
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::Log("Bağlı telefon yok. Önce 'Ağı Tara'ya basın.".into()),
                            );
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::Toast(
                                    "Bağlı telefon yok — önce 'Ağı Tara'ya basın".into(),
                                ),
                            );
                            continue;
                        };

                        let peer_info = {
                            let guard = shared.sessions.read().await;
                            guard.get(&target_id).map(|s| {
                                (
                                    s.paired,
                                    s.peer_name.clone(),
                                    s.fingerprint.clone(),
                                    s.tx.clone(),
                                )
                            })
                        };
                        let Some((paired, peer_name, expected_fp, tx)) = peer_info else {
                            continue;
                        };
                        if !paired {
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::Log(
                                    "Cihaz sertifikası henüz sabitlenmedi; önce 'Eşleştir'e basın."
                                        .into(),
                                ),
                            );
                            emit(
                                &ev_tx,
                                &ctx,
                                NetEvent::Toast(
                                    "Cihaz eşli değil — önce 'Eşleştir'e basın".into(),
                                ),
                            );
                            continue;
                        }

                        match other {
                            UiCommand::Ping(msg) => {
                                let _ = tx.send(NetworkPacket::ping(&msg)).await;
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!(
                                        "Ping gönderildi ({}): {}",
                                        peer_name, msg
                                    )),
                                );
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Toast(format!(
                                        "🔔 {} cihazına bildirim atıldı",
                                        peer_name
                                    )),
                                );
                            }
                            UiCommand::FindMyPhone => {
                                let _ = tx.send(NetworkPacket::find_my_phone()).await;
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!(
                                        "{} için çaldırma sinyali gönderildi.",
                                        peer_name
                                    )),
                                );
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Toast(format!("📳 {} çaldırılıyor...", peer_name)),
                                );
                            }
                            UiCommand::MutePhoneRinger => {
                                let _ = tx.send(NetworkPacket::telephony_mute()).await;
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!(
                                        "{} zil sesi susturma isteği gönderildi.",
                                        peer_name
                                    )),
                                );
                            }
                            UiCommand::SyncContacts => {
                                let before_seq =
                                    shared.contacts_sync_seq.load(Ordering::SeqCst);
                                let _ = tx.send(NetworkPacket::contacts_request_uids()).await;
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!(
                                        "{} cihazından rehber eşitleme istendi...",
                                        peer_name
                                    )),
                                );
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Toast("👥 Rehber eşitleniyor...".into()),
                                );
                                let seq_watch = shared.contacts_sync_seq.clone();
                                let ev_watch = ev_tx.clone();
                                let ctx_watch = ctx.clone();
                                let pname_watch = peer_name.clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(Duration::from_secs(5)).await;
                                    if seq_watch.load(Ordering::SeqCst) == before_seq {
                                        emit(
                                            &ev_watch,
                                            &ctx_watch,
                                            NetEvent::Log(format!(
                                                "{} rehber yanıtı vermedi — Android KDE Connect -> Eklenti Ayarları -> 'Kişiler eşitleme' açık ve Android Kişiler izni verilmiş olmalı.",
                                                pname_watch
                                            )),
                                        );
                                        emit(
                                            &ev_watch,
                                            &ctx_watch,
                                            NetEvent::Toast(
                                                "Rehber yanıtı gelmedi — telefonda Kişiler iznini kontrol edin".into(),
                                            ),
                                        );
                                    }
                                });
                            }
                            UiCommand::RequestConversations => {
                                let _ = tx.send(NetworkPacket::sms_request_conversations()).await;
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log("SMS sohbetleri istendi.".into()),
                                );
                            }
                            UiCommand::RequestSmsAttachment {
                                part_id,
                                unique_identifier,
                            } => {
                                let _ = tx
                                    .send(NetworkPacket::sms_request_attachment(
                                        part_id,
                                        &unique_identifier,
                                    ))
                                    .await;
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!(
                                        "MMS eki istendi (part_id={})...",
                                        part_id
                                    )),
                                );
                            }
                            UiCommand::RequestConversation(tid) => {
                                let _ =
                                    tx.send(NetworkPacket::sms_request_conversation(tid)).await;
                            }
                            UiCommand::SendSms { phone, body } => {
                                let _ = tx.send(NetworkPacket::sms_send(&phone, &body)).await;
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!("SMS gönderildi -> {}", phone)),
                                );
                            }
                            UiCommand::ReplyNotification {
                                reply_id, message, ..
                            } => {
                                let _ = tx
                                    .send(NetworkPacket::notification_reply(&reply_id, &message))
                                    .await;
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log("Bildirime hızlı yanıt gönderildi.".into()),
                                );
                            }
                            UiCommand::SendUrl(url) => {
                                let _ = tx.send(NetworkPacket::share_url(&url)).await;
                                let tid = NEXT_TRANSFER_ID.fetch_add(1, Ordering::Relaxed);
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::TransferUpdated(TransferItem {
                                        id: tid,
                                        peer_name: peer_name.clone(),
                                        outgoing: true,
                                        name: url.clone(),
                                        path_or_url: url,
                                        is_url: true,
                                        transferred_bytes: 0,
                                        total_bytes: 0,
                                        speed_bps: 0,
                                        state: TransferState::Completed,
                                        status: format!("{} cihazına gönderildi", peer_name),
                                        date_ms: now_ms(),
                                    }),
                                );
                            }
                            UiCommand::SendFile(path) => {
                                let shared_up = shared.clone();
                                tokio::spawn(async move {
                                    if path.is_dir() {
                                        let dir_label = path
                                            .file_name()
                                            .and_then(|s| s.to_str())
                                            .unwrap_or("klasor")
                                            .to_string();
                                        emit(
                                            &shared_up.ev_tx,
                                            &shared_up.ctx,
                                            NetEvent::Log(format!(
                                                "Klasör sıkıştırılıyor: {}...",
                                                dir_label
                                            )),
                                        );
                                        let zip_res = tokio::task::spawn_blocking(move || {
                                            system_ops::zip_directory_to_temp(&path)
                                        })
                                        .await;
                                        match zip_res {
                                            Ok(Ok(zip_path)) => {
                                                send_file_payload(
                                                    zip_path.clone(),
                                                    peer_name,
                                                    tx,
                                                    expected_fp,
                                                    shared_up,
                                                )
                                                .await;
                                                let _ = std::fs::remove_file(zip_path);
                                            }
                                            Ok(Err(e)) => {
                                                emit(
                                                    &shared_up.ev_tx,
                                                    &shared_up.ctx,
                                                    NetEvent::Log(format!(
                                                        "Klasör ZIP hatası: {}",
                                                        e
                                                    )),
                                                );
                                            }
                                            Err(e) => {
                                                emit(
                                                    &shared_up.ev_tx,
                                                    &shared_up.ctx,
                                                    NetEvent::Log(format!(
                                                        "Klasör ZIP görevi hatası: {}",
                                                        e
                                                    )),
                                                );
                                            }
                                        }
                                    } else {
                                        send_file_payload(
                                            path,
                                            peer_name,
                                            tx,
                                            expected_fp,
                                            shared_up,
                                        )
                                        .await;
                                    }
                                });
                            }
                            UiCommand::RequestPhonePhoto => {
                                let _ = tx.send(NetworkPacket::photo_request()).await;
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!(
                                        "{} cihazında kamera açılması istendi — fotoğraf çekince otomatik PC'ye inecek. (Android 10+ cihazlarda kamera açılmazsa telefonda KDE Connect'i öne alın veya 'Diğer uygulamaların üzerinde göster' iznini açın.)",
                                        peer_name
                                    )),
                                );
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Toast(
                                        "📷 Telefona kamera komutu gönderildi — açılmazsa KDE Connect'i öne alın".into(),
                                    ),
                                );
                            }
                            UiCommand::SendScreenshot { region } => {
                                let shared_ss = shared.clone();
                                tokio::spawn(async move {
                                    let res = tokio::task::spawn_blocking(move || {
                                        system_ops::capture_screenshot_png(region)
                                    })
                                    .await;
                                    match res {
                                        Ok(Ok(png_path)) => {
                                            send_file_payload(
                                                png_path.clone(),
                                                peer_name,
                                                tx,
                                                expected_fp,
                                                shared_ss,
                                            )
                                            .await;
                                            let _ = std::fs::remove_file(png_path);
                                        }
                                        Ok(Err(e)) => {
                                            emit(
                                                &shared_ss.ev_tx,
                                                &shared_ss.ctx,
                                                NetEvent::Log(format!("Ekran görüntüsü: {}", e)),
                                            );
                                        }
                                        Err(e) => {
                                            emit(
                                                &shared_ss.ev_tx,
                                                &shared_ss.ctx,
                                                NetEvent::Log(format!(
                                                    "Ekran görüntüsü hatası: {}",
                                                    e
                                                )),
                                            );
                                        }
                                    }
                                });
                            }
                            UiCommand::SendCurrentClipboard => {
                                let state_dir = shared.state_dir.clone();
                                let shared_cb = shared.clone();
                                tokio::spawn(async move {
                                    let text_opt = tokio::task::spawn_blocking(|| {
                                        arboard::Clipboard::new()
                                            .ok()
                                            .and_then(|mut cb| cb.get_text().ok())
                                            .filter(|s| !s.trim().is_empty())
                                    })
                                    .await
                                    .ok()
                                    .flatten();

                                    if let Some(txt) = text_opt {
                                        let _ = tx.send(NetworkPacket::clipboard(&txt)).await;
                                        emit(
                                            &shared_cb.ev_tx,
                                            &shared_cb.ctx,
                                            NetEvent::Log(format!(
                                                "Pano metni {} cihazına gönderildi.",
                                                peer_name
                                            )),
                                        );
                                    } else {
                                        let img_res = tokio::task::spawn_blocking(move || {
                                            capture_clipboard_image_png(&state_dir)
                                        })
                                        .await;
                                        if let Ok(Ok(img_path)) = img_res {
                                            send_file_payload(
                                                img_path,
                                                peer_name,
                                                tx,
                                                expected_fp,
                                                shared_cb,
                                            )
                                            .await;
                                        }
                                    }
                                });
                            }
                            UiCommand::SendClipboardImage => {
                                let state_dir = shared.state_dir.clone();
                                let shared_img = shared.clone();
                                tokio::spawn(async move {
                                    let img_res = tokio::task::spawn_blocking(move || {
                                        capture_clipboard_image_png(&state_dir)
                                    })
                                    .await;
                                    match img_res {
                                        Ok(Ok(img_path)) => {
                                            send_file_payload(
                                                img_path,
                                                peer_name,
                                                tx,
                                                expected_fp,
                                                shared_img,
                                            )
                                            .await;
                                        }
                                        Ok(Err(e)) => {
                                            emit(
                                                &shared_img.ev_tx,
                                                &shared_img.ctx,
                                                NetEvent::Log(format!("Görsel pano: {}", e)),
                                            );
                                        }
                                        Err(e) => {
                                            emit(
                                                &shared_img.ev_tx,
                                                &shared_img.ctx,
                                                NetEvent::Log(format!("Görsel pano hatası: {}", e)),
                                            );
                                        }
                                    }
                                });
                            }
                            UiCommand::RemoteMediaControl { player, action } => {
                                if action == "Refresh" {
                                    if player.is_empty() {
                                        let _ =
                                            tx.send(NetworkPacket::mpris_request_players()).await;
                                    } else {
                                        let _ = tx
                                            .send(NetworkPacket::mpris_request_state(&player))
                                            .await;
                                    }
                                } else if action == "SelectPlayer" {
                                    {
                                        let mut guard = shared.sessions.write().await;
                                        if let Some(sess) = guard.get_mut(&target_id) {
                                            sess.remote_media.player = player.clone();
                                        }
                                    }
                                    shared.emit_sessions_snapshot().await;
                                    let _ = tx
                                        .send(NetworkPacket::mpris_request_state(&player))
                                        .await;
                                } else {
                                    let _ = tx
                                        .send(NetworkPacket::mpris_action(&player, &action))
                                        .await;
                                    let _ = tx
                                        .send(NetworkPacket::mpris_request_state(&player))
                                        .await;
                                }
                            }
                            UiCommand::RemoteMediaVolume { player, volume } => {
                                {
                                    let mut guard = shared.sessions.write().await;
                                    if let Some(sess) = guard.get_mut(&target_id) {
                                        sess.remote_media.volume = volume;
                                    }
                                }
                                shared.emit_sessions_snapshot().await;
                                let _ = tx
                                    .send(NetworkPacket::mpris_set_volume(&player, volume))
                                    .await;
                            }
                            UiCommand::StartSftpBrowsing => {
                                {
                                    let mut guard = shared.sessions.write().await;
                                    if let Some(sess) = guard.get_mut(&target_id) {
                                        sess.sftp_auto_open_pending = true;
                                    }
                                }
                                let _ = tx.send(NetworkPacket::sftp_start_browsing()).await;
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!(
                                        "{} cihazından kablosuz SFTP erişimi istendi...",
                                        peer_name
                                    )),
                                );
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Toast("📁 Telefon hafızası isteniyor...".into()),
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
        });
    });

    (cmd_tx, ev_rx)
}

async fn bind_transfer_port() -> Result<(TcpListener, u16)> {
    for port in 1739..=1764 {
        if let Ok(listener) = TcpListener::bind(("0.0.0.0", port)).await {
            return Ok((listener, port));
        }
    }
    let listener = TcpListener::bind(("0.0.0.0", 0)).await?;
    let port = listener.local_addr()?.port();
    Ok((listener, port))
}

async fn send_file_payload(
    path: PathBuf,
    peer_name: String,
    tx: mpsc::Sender<NetworkPacket>,
    expected_fp: String,
    shared: SharedRuntime,
) {
    let Ok(meta) = tokio::fs::metadata(&path).await else {
        emit(
            &shared.ev_tx,
            &shared.ctx,
            NetEvent::Log(format!("Dosya okunamadı: {}", path.display())),
        );
        return;
    };
    if !meta.is_file() {
        emit(
            &shared.ev_tx,
            &shared.ctx,
            NetEvent::Log("Yalnızca tekil dosyalar gönderilebilir.".into()),
        );
        return;
    }

    let total_bytes = meta.len();
    let size = total_bytes as i64;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or_else(now_ms);

    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("dosya.bin")
        .to_string();

    let Ok((listener, port)) = bind_transfer_port().await else {
        emit(
            &shared.ev_tx,
            &shared.ctx,
            NetEvent::Log("Dosya aktarım portu açılamadı.".into()),
        );
        return;
    };

    let transfer_id = NEXT_TRANSFER_ID.fetch_add(1, Ordering::Relaxed);
    let cancel_flag = shared.register_transfer_cancel(transfer_id);
    let path_str = path.to_string_lossy().into_owned();

    emit(
        &shared.ev_tx,
        &shared.ctx,
        NetEvent::TransferUpdated(TransferItem {
            id: transfer_id,
            peer_name: peer_name.clone(),
            outgoing: true,
            name: filename.clone(),
            path_or_url: path_str.clone(),
            is_url: false,
            transferred_bytes: 0,
            total_bytes,
            speed_bps: 0,
            state: TransferState::InProgress,
            status: format!("{} bağlantısı bekleniyor...", peer_name),
            date_ms: now_ms(),
        }),
    );

    let pkt = NetworkPacket::share_file(&filename, size, port, mtime_ms);
    if tx.send(pkt).await.is_err() {
        shared.unregister_transfer(transfer_id);
        return;
    }

    let Ok(Ok((tcp, _))) = tokio::time::timeout(Duration::from_secs(25), listener.accept()).await
    else {
        shared.unregister_transfer(transfer_id);
        emit(
            &shared.ev_tx,
            &shared.ctx,
            NetEvent::TransferUpdated(TransferItem {
                id: transfer_id,
                peer_name,
                outgoing: true,
                name: filename.clone(),
                path_or_url: path_str,
                is_url: false,
                transferred_bytes: 0,
                total_bytes,
                speed_bps: 0,
                state: TransferState::Failed,
                status: "Zaman aşımı: telefon aktarım portuna bağlanmadı".into(),
                date_ms: now_ms(),
            }),
        );
        return;
    };

    match shared.acceptor.accept(tcp).await {
        Ok(mut tls_stream) => {
            let peer_fp = tls_stream
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|c| c.first())
                .map(|c| tls::sha256_fingerprint(c.as_ref()))
                .unwrap_or_default();

            if !peer_fp.eq_ignore_ascii_case(&expected_fp) {
                shared.unregister_transfer(transfer_id);
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::SecurityAlert(
                        "Dosya yükleme kanalında sertifika uyuşmazlığı tespit edildi; aktarım iptal edildi.".into(),
                    ),
                );
                return;
            }

            let Ok(mut file) = tokio::fs::File::open(&path).await else {
                shared.unregister_transfer(transfer_id);
                return;
            };

            let mut buf = vec![0u8; 32 * 1024];
            let mut sent_bytes = 0u64;
            let started = Instant::now();
            let mut last_ui_tick = Instant::now();

            loop {
                if cancel_flag.load(Ordering::Relaxed) {
                    shared.unregister_transfer(transfer_id);
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::TransferUpdated(TransferItem {
                            id: transfer_id,
                            peer_name,
                            outgoing: true,
                            name: filename,
                            path_or_url: path_str,
                            is_url: false,
                            transferred_bytes: sent_bytes,
                            total_bytes,
                            speed_bps: 0,
                            state: TransferState::Cancelled,
                            status: "Aktarım kullanıcı tarafından iptal edildi".into(),
                            date_ms: now_ms(),
                        }),
                    );
                    return;
                }

                let n = match file.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) => {
                        shared.unregister_transfer(transfer_id);
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::TransferUpdated(TransferItem {
                                id: transfer_id,
                                peer_name,
                                outgoing: true,
                                name: filename,
                                path_or_url: path_str,
                                is_url: false,
                                transferred_bytes: sent_bytes,
                                total_bytes,
                                speed_bps: 0,
                                state: TransferState::Failed,
                                status: format!("Okuma hatası: {}", e),
                                date_ms: now_ms(),
                            }),
                        );
                        return;
                    }
                };

                if let Err(e) = tls_stream.write_all(&buf[..n]).await {
                    shared.unregister_transfer(transfer_id);
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::TransferUpdated(TransferItem {
                            id: transfer_id,
                            peer_name,
                            outgoing: true,
                            name: filename,
                            path_or_url: path_str,
                            is_url: false,
                            transferred_bytes: sent_bytes,
                            total_bytes,
                            speed_bps: 0,
                            state: TransferState::Failed,
                            status: format!("Ağ yazma hatası: {}", e),
                            date_ms: now_ms(),
                        }),
                    );
                    return;
                }

                sent_bytes += n as u64;
                if last_ui_tick.elapsed() >= Duration::from_millis(120) {
                    let secs = started.elapsed().as_secs_f64().max(0.05);
                    let speed_bps = (sent_bytes as f64 / secs) as u64;
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::TransferUpdated(TransferItem {
                            id: transfer_id,
                            peer_name: peer_name.clone(),
                            outgoing: true,
                            name: filename.clone(),
                            path_or_url: path_str.clone(),
                            is_url: false,
                            transferred_bytes: sent_bytes,
                            total_bytes,
                            speed_bps,
                            state: TransferState::InProgress,
                            status: format!(
                                "Gönderiliyor ({} / {})",
                                format_bytes_human(sent_bytes),
                                format_bytes_human(total_bytes)
                            ),
                            date_ms: now_ms(),
                        }),
                    );
                    last_ui_tick = Instant::now();
                }
            }

            let _ = tls_stream.flush().await;
            let _ = tls_stream.shutdown().await;
            shared.unregister_transfer(transfer_id);

            let secs = started.elapsed().as_secs_f64().max(0.05);
            let avg_speed = (sent_bytes as f64 / secs) as u64;
            emit(
                &shared.ev_tx,
                &shared.ctx,
                NetEvent::TransferUpdated(TransferItem {
                    id: transfer_id,
                    peer_name: peer_name.clone(),
                    outgoing: true,
                    name: filename.clone(),
                    path_or_url: path_str,
                    is_url: false,
                    transferred_bytes: sent_bytes,
                    total_bytes,
                    speed_bps: avg_speed,
                    state: TransferState::Completed,
                    status: format!(
                        "{} cihazına gönderildi ({})",
                        peer_name,
                        format_bytes_human(sent_bytes)
                    ),
                    date_ms: now_ms(),
                }),
            );
            emit(
                &shared.ev_tx,
                &shared.ctx,
                NetEvent::Log(format!("Dosya gönderildi: {}", filename)),
            );
        }
        Err(e) => {
            shared.unregister_transfer(transfer_id);
            emit(
                &shared.ev_tx,
                &shared.ctx,
                NetEvent::Log(format!("Dosya gönderim TLS hatası: {e}")),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn receive_file_payload(
    peer_name: String,
    peer_ip: IpAddr,
    port: u16,
    filename: String,
    expected_size: i64,
    expected_fp: String,
    shared: SharedRuntime,
    auto_open_on_complete: bool,
) {
    let safe_name = sanitize_filename(&filename);
    let dl_dir = shared.download_dir();
    let dest_path = unique_download_path(&dl_dir, &safe_name);
    let saved_str = dest_path.to_string_lossy().into_owned();
    let total_bytes = expected_size.max(0) as u64;

    let transfer_id = NEXT_TRANSFER_ID.fetch_add(1, Ordering::Relaxed);
    let cancel_flag = shared.register_transfer_cancel(transfer_id);

    emit(
        &shared.ev_tx,
        &shared.ctx,
        NetEvent::TransferUpdated(TransferItem {
            id: transfer_id,
            peer_name: peer_name.clone(),
            outgoing: false,
            name: safe_name.clone(),
            path_or_url: saved_str.clone(),
            is_url: false,
            transferred_bytes: 0,
            total_bytes,
            speed_bps: 0,
            state: TransferState::InProgress,
            status: format!("{} üzerinden indiriliyor...", peer_name),
            date_ms: now_ms(),
        }),
    );

    let Ok(tcp) = TcpStream::connect((peer_ip, port)).await else {
        shared.unregister_transfer(transfer_id);
        emit(
            &shared.ev_tx,
            &shared.ctx,
            NetEvent::TransferUpdated(TransferItem {
                id: transfer_id,
                peer_name,
                outgoing: false,
                name: safe_name,
                path_or_url: saved_str,
                is_url: false,
                transferred_bytes: 0,
                total_bytes,
                speed_bps: 0,
                state: TransferState::Failed,
                status: format!("Aktarım portu açılamadı ({}:{})", peer_ip, port),
                date_ms: now_ms(),
            }),
        );
        return;
    };

    let server_name = ServerName::try_from("kdeconnect.local").unwrap();
    match shared.connector.connect(server_name, tcp).await {
        Ok(mut tls_stream) => {
            let peer_fp = tls_stream
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|c| c.first())
                .map(|c| tls::sha256_fingerprint(c.as_ref()))
                .unwrap_or_default();

            if !peer_fp.eq_ignore_ascii_case(&expected_fp) {
                shared.unregister_transfer(transfer_id);
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::SecurityAlert(
                        "Dosya indirme kanalında sertifika uyuşmazlığı tespit edildi; aktarım iptal edildi.".into(),
                    ),
                );
                return;
            }

            let Ok(mut file) = tokio::fs::File::create(&dest_path).await else {
                shared.unregister_transfer(transfer_id);
                return;
            };

            let mut buf = vec![0u8; 32 * 1024];
            let mut recvd_bytes = 0u64;
            let started = Instant::now();
            let mut last_ui_tick = Instant::now();

            loop {
                if cancel_flag.load(Ordering::Relaxed) {
                    drop(file);
                    let _ = tokio::fs::remove_file(&dest_path).await;
                    shared.unregister_transfer(transfer_id);
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::TransferUpdated(TransferItem {
                            id: transfer_id,
                            peer_name,
                            outgoing: false,
                            name: safe_name,
                            path_or_url: saved_str,
                            is_url: false,
                            transferred_bytes: recvd_bytes,
                            total_bytes,
                            speed_bps: 0,
                            state: TransferState::Cancelled,
                            status: "İndirme iptal edildi".into(),
                            date_ms: now_ms(),
                        }),
                    );
                    return;
                }

                if expected_size > 0 && recvd_bytes >= total_bytes {
                    break;
                }
                let max_to_read = if expected_size > 0 {
                    ((total_bytes - recvd_bytes) as usize).min(buf.len())
                } else {
                    buf.len()
                };

                let n = match tls_stream.read(&mut buf[..max_to_read]).await {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) => {
                        drop(file);
                        let _ = tokio::fs::remove_file(&dest_path).await;
                        shared.unregister_transfer(transfer_id);
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::TransferUpdated(TransferItem {
                                id: transfer_id,
                                peer_name,
                                outgoing: false,
                                name: safe_name,
                                path_or_url: saved_str,
                                is_url: false,
                                transferred_bytes: recvd_bytes,
                                total_bytes,
                                speed_bps: 0,
                                state: TransferState::Failed,
                                status: format!("İndirme hatası: {}", e),
                                date_ms: now_ms(),
                            }),
                        );
                        return;
                    }
                };

                if file.write_all(&buf[..n]).await.is_err() {
                    break;
                }
                recvd_bytes += n as u64;

                if last_ui_tick.elapsed() >= Duration::from_millis(120) {
                    let secs = started.elapsed().as_secs_f64().max(0.05);
                    let speed_bps = (recvd_bytes as f64 / secs) as u64;
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::TransferUpdated(TransferItem {
                            id: transfer_id,
                            peer_name: peer_name.clone(),
                            outgoing: false,
                            name: safe_name.clone(),
                            path_or_url: saved_str.clone(),
                            is_url: false,
                            transferred_bytes: recvd_bytes,
                            total_bytes,
                            speed_bps,
                            state: TransferState::InProgress,
                            status: format!(
                                "İndiriliyor ({} / {})",
                                format_bytes_human(recvd_bytes),
                                format_bytes_human(total_bytes)
                            ),
                            date_ms: now_ms(),
                        }),
                    );
                    last_ui_tick = Instant::now();
                }
            }

            let _ = file.flush().await;
            shared.unregister_transfer(transfer_id);

            let secs = started.elapsed().as_secs_f64().max(0.05);
            let avg_speed = (recvd_bytes as f64 / secs) as u64;
            emit(
                &shared.ev_tx,
                &shared.ctx,
                NetEvent::TransferUpdated(TransferItem {
                    id: transfer_id,
                    peer_name,
                    outgoing: false,
                    name: safe_name.clone(),
                    path_or_url: saved_str.clone(),
                    is_url: false,
                    transferred_bytes: recvd_bytes,
                    total_bytes: total_bytes.max(recvd_bytes),
                    speed_bps: avg_speed,
                    state: TransferState::Completed,
                    status: format!("İndirildi ({})", format_bytes_human(recvd_bytes)),
                    date_ms: now_ms(),
                }),
            );
            emit(
                &shared.ev_tx,
                &shared.ctx,
                NetEvent::Log(format!("Dosya kaydedildi: {}", saved_str)),
            );
            shared.play_sound(SoundCue::Done);
            if auto_open_on_complete {
                shared.notify(
                    "Fotoğraf Alındı".into(),
                    format!("{} kaydedildi ve açılıyor.", safe_name),
                );
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::Toast(format!("📷 Fotoğraf alındı: {}", safe_name)),
                );
                if let Err(e) = media::open_external(&saved_str) {
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Log(format!("Fotoğraf açılamadı: {}", e)),
                    );
                }
            } else {
                shared.notify("Dosya Alındı".into(), format!("{} kaydedildi.", safe_name));
            }
        }
        Err(e) => {
            shared.unregister_transfer(transfer_id);
            emit(
                &shared.ev_tx,
                &shared.ctx,
                NetEvent::Log(format!("Dosya indirme TLS hatası: {e}")),
            );
        }
    }
}

async fn finalize_pin(
    shared: &SharedRuntime,
    peer_id: &str,
    peer_name: &str,
    fingerprint: &str,
    tx: &mpsc::Sender<NetworkPacket>,
) {
    if let Err(e) = shared.trusted_store.pin_peer(peer_id, peer_name, fingerprint) {
        emit(
            &shared.ev_tx,
            &shared.ctx,
            NetEvent::Log(format!("Sertifika kaydedilemedi: {e}")),
        );
        return;
    }
    emit(
        &shared.ev_tx,
        &shared.ctx,
        NetEvent::TrustedListUpdated {
            peers: shared.trusted_store.list(),
        },
    );
    shared.emit_sessions_snapshot().await;
    emit(
        &shared.ev_tx,
        &shared.ctx,
        NetEvent::Log(format!(
            "Sertifika sabitlendi (SHA-256): {} [{}]",
            peer_name,
            tls::short_fingerprint(fingerprint)
        )),
    );
    shared.notify(
        "Cihaz Eşleştirildi ve Sabitlendi".into(),
        format!("{} sertifikası güvenli listeye eklendi.", peer_name),
    );
    sync_initial_paired_capabilities(shared, tx, false).await;
}

async fn update_tray(shared: &SharedRuntime, peer: Option<String>, battery: Option<(i64, bool)>) {
    let guard = shared.tray_handle.read().await;
    if let Some(handle) = guard.as_ref() {
        let _ = handle
            .update(move |t| {
                t.connected_peer = peer;
                t.battery = battery;
            })
            .await;
    }
}

async fn broadcast_identity_all_ifaces(
    main_udp: &UdpSocket,
    ifaces: &[LocalIpv4Iface],
    device_id: &str,
    device_name: &str,
    tcp_port: u16,
) -> usize {
    let Ok(pkt) = NetworkPacket::identity(device_id, device_name, tcp_port).to_wire() else {
        return 0;
    };
    let bytes = pkt.as_bytes();
    let mut sent = 0usize;
    let mut seen_directed = HashSet::new();

    if main_udp
        .send_to(bytes, ("255.255.255.255", PORT))
        .await
        .is_ok()
    {
        sent += 1;
    }
    for iface in ifaces {
        if let Some(brd) = iface.broadcast {
            if seen_directed.insert(brd)
                && main_udp
                    .send_to(bytes, SocketAddrV4::new(brd, PORT))
                    .await
                    .is_ok()
            {
                sent += 1;
            }
        }
    }

    for iface in ifaces {
        let Ok(sock) = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)) else {
            continue;
        };
        let _ = sock.set_broadcast(true);
        let _ = sock.set_nonblocking(true);
        if sock.bind(&SocketAddrV4::new(iface.ip, 0).into()).is_err() {
            continue;
        }
        let std_udp: std::net::UdpSocket = sock.into();
        let Ok(u) = UdpSocket::from_std(std_udp) else {
            continue;
        };
        if u.send_to(bytes, ("255.255.255.255", PORT)).await.is_ok() {
            sent += 1;
        }
        if let Some(brd) = iface.broadcast {
            if u.send_to(bytes, SocketAddrV4::new(brd, PORT)).await.is_ok() {
                sent += 1;
            }
        }
    }

    sent
}

async fn udp_send_unicast(
    udp: &UdpSocket,
    ip: &str,
    device_id: &str,
    device_name: &str,
    tcp_port: u16,
) -> Result<()> {
    let pkt = NetworkPacket::identity(device_id, device_name, tcp_port).to_wire()?;
    udp.send_to(pkt.as_bytes(), (ip, PORT)).await?;
    Ok(())
}

async fn read_encrypted_identity_line<S>(
    stream: &mut S,
    timeout: Duration,
) -> Result<Option<NetworkPacket>>
where
    S: AsyncRead + Unpin,
{
    let read_fut = async {
        let mut buf = Vec::with_capacity(512);
        while buf.len() < 32768 {
            let b = stream.read_u8().await?;
            buf.push(b);
            if b == b'\n' {
                break;
            }
        }
        let text = String::from_utf8(buf)?;
        let pkt = serde_json::from_str::<NetworkPacket>(&text)?;
        Ok::<NetworkPacket, anyhow::Error>(pkt)
    };

    match tokio::time::timeout(timeout, read_fut).await {
        Ok(Ok(pkt)) => Ok(Some(pkt)),
        Ok(Err(e)) => Err(e),
        Err(_) => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
async fn connect_to_peer_tcp(
    target_ip: IpAddr,
    tcp_port: u16,
    known_peer_id: Option<String>,
    known_peer_name: Option<String>,
    known_proto: Option<u64>,
    source: &str,
    shared: SharedRuntime,
    udp: Arc<UdpSocket>,
    connect_timeout: Duration,
    quiet_errors: bool,
) {
    let addr = SocketAddr::new(target_ip, tcp_port);
    let tcp = match tokio::time::timeout(connect_timeout, TcpStream::connect(addr)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            if !quiet_errors {
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::Log(format!(
                        "TCP bağlantı hatası ({}:{}): {} — ters bağlantı için UDP kimlik gönderiliyor",
                        target_ip, tcp_port, e
                    )),
                );
            }
            let _ = udp_send_unicast(
                &udp,
                &target_ip.to_string(),
                &shared.device_id,
                &shared.device_name(),
                shared.tcp_port,
            )
            .await;
            return;
        }
        Err(_) => {
            if !quiet_errors {
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::Log(format!(
                        "TCP bağlantı zaman aşımı ({}:{}) — ters bağlantı için UDP kimlik gönderiliyor",
                        target_ip, tcp_port
                    )),
                );
            }
            let _ = udp_send_unicast(
                &udp,
                &target_ip.to_string(),
                &shared.device_id,
                &shared.device_name(),
                shared.tcp_port,
            )
            .await;
            return;
        }
    };

    complete_outgoing_tcp_session(
        tcp,
        target_ip,
        tcp_port,
        known_peer_id,
        known_peer_name,
        known_proto,
        source,
        shared,
        udp,
        quiet_errors,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn complete_outgoing_tcp_session(
    mut tcp: TcpStream,
    target_ip: IpAddr,
    tcp_port: u16,
    known_peer_id: Option<String>,
    known_peer_name: Option<String>,
    known_proto: Option<u64>,
    source: &str,
    shared: SharedRuntime,
    udp: Arc<UdpSocket>,
    quiet_errors: bool,
) {
    configure_tcp_stream(&tcp);

    let my_ident = NetworkPacket::connection_identity(
        &shared.device_id,
        &shared.device_name(),
        shared.tcp_port,
        known_peer_id.as_deref(),
        known_proto,
    );
    if let Ok(wire) = my_ident.to_wire() {
        if tcp.write_all(wire.as_bytes()).await.is_err() || tcp.flush().await.is_err() {
            let _ = udp_send_unicast(
                &udp,
                &target_ip.to_string(),
                &shared.device_id,
                &shared.device_name(),
                shared.tcp_port,
            )
            .await;
            return;
        }
    }

    let mut tls_stream = match tokio::time::timeout(
        Duration::from_secs(4),
        shared.acceptor.accept(tcp),
    )
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            if !quiet_errors {
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::Log(format!(
                        "TLS Sunucu hatası ({}:{}): {e}",
                        target_ip, tcp_port
                    )),
                );
            }
            return;
        }
        Err(_) => {
            if !quiet_errors {
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::Log(format!(
                        "TLS Sunucu zaman aşımı ({}:{})",
                        target_ip, tcp_port
                    )),
                );
            }
            return;
        }
    };

    let peer_cert = tls_stream
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .map(|c| c.as_ref().to_vec());

    let cert_cn = peer_cert.as_deref().and_then(tls::extract_cn_from_cert_der);

    let mut peer_id = known_peer_id.clone().or(cert_cn.clone()).unwrap_or_default();
    let mut peer_name = known_peer_name.unwrap_or_default();
    let negotiated_proto;
    let mut initial_pkt = None;

    match known_proto {
        Some(p) if p >= 8 => {
            if let Ok(wire) =
                NetworkPacket::encrypted_identity(&shared.device_id, &shared.device_name())
                    .to_wire()
            {
                if tls_stream.write_all(wire.as_bytes()).await.is_err()
                    || tls_stream.flush().await.is_err()
                {
                    return;
                }
            }
            match read_encrypted_identity_line(&mut tls_stream, Duration::from_secs(2)).await {
                Ok(Some(enc_pkt)) => {
                    if enc_pkt.packet_type == "kdeconnect.identity" {
                        let enc_id = enc_pkt.body["deviceId"].as_str().unwrap_or_default();
                        if !peer_id.is_empty() && !enc_id.is_empty() && enc_id != peer_id {
                            emit(
                                &shared.ev_tx,
                                &shared.ctx,
                                NetEvent::SecurityAlert(
                                    "TLS sonrası cihaz kimliği uyuşmadı; bağlantı engellendi."
                                        .into(),
                                ),
                            );
                            return;
                        }
                        if !enc_id.is_empty() {
                            peer_id = enc_id.to_string();
                        }
                        if let Some(n) = enc_pkt.body["deviceName"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                        {
                            peer_name = n.trim().to_string();
                        }
                        negotiated_proto = enc_pkt.body["protocolVersion"]
                            .as_u64()
                            .unwrap_or(8)
                            .min(8);
                    } else {
                        negotiated_proto = 7;
                        initial_pkt = Some(enc_pkt);
                    }
                }
                Ok(None) => {
                    negotiated_proto = 7;
                }
                Err(e) => {
                    if !quiet_errors {
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::Log(format!("v8 şifreli kimlik hatası ({}): {}", target_ip, e)),
                        );
                    }
                    return;
                }
            }
        }
        Some(_) => {
            negotiated_proto = 7;
        }
        None => {
            // Protokol v8 istemciler (Android KDE Connect) TLS sonrası bizim şifreli
            // kimlik paketimizi bekleyebilir; hemen gönderip karşıdan yanıt bekliyoruz.
            // v7 cihazlar fazladan gelen identity paketini yok sayar ve normal paketlerini gönderir.
            if let Ok(wire) =
                NetworkPacket::encrypted_identity(&shared.device_id, &shared.device_name())
                    .to_wire()
            {
                if tls_stream.write_all(wire.as_bytes()).await.is_err()
                    || tls_stream.flush().await.is_err()
                {
                    return;
                }
            }
            match read_encrypted_identity_line(&mut tls_stream, Duration::from_millis(1500)).await {
                Ok(Some(enc_pkt)) => {
                    if enc_pkt.packet_type == "kdeconnect.identity" {
                        let enc_id = enc_pkt.body["deviceId"].as_str().unwrap_or_default();
                        if !enc_id.is_empty() {
                            if let Some(ref cn) = cert_cn {
                                if cn != enc_id {
                                    emit(
                                        &shared.ev_tx,
                                        &shared.ctx,
                                        NetEvent::SecurityAlert(
                                            "Sertifika CN ile şifreli kimlik uyuşmadı; bağlantı kesildi."
                                                .into(),
                                        ),
                                    );
                                    return;
                                }
                            }
                            peer_id = enc_id.to_string();
                        }
                        if let Some(n) = enc_pkt.body["deviceName"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                        {
                            peer_name = n.trim().to_string();
                        }
                        negotiated_proto = enc_pkt.body["protocolVersion"]
                            .as_u64()
                            .unwrap_or(8)
                            .min(8);
                    } else {
                        negotiated_proto = 7;
                        initial_pkt = Some(enc_pkt);
                    }
                }
                Ok(None) => {
                    negotiated_proto = 7;
                }
                Err(_) => {
                    return;
                }
            }
        }
    }

    if peer_id.is_empty() || peer_id == shared.device_id {
        return;
    }

    if peer_name.is_empty() {
        peer_name = shared
            .trusted_store
            .lookup_name(&peer_id)
            .or_else(|| {
                shared
                    .known_peers
                    .read()
                    .unwrap()
                    .get(&peer_id)
                    .map(|h| h.name.clone())
            })
            .unwrap_or_else(|| "Telefon".to_string());
    }

    shared.record_discovered(
        peer_id.clone(),
        peer_name.clone(),
        target_ip,
        tcp_port,
        negotiated_proto,
        source,
    );

    if shared.is_peer_connected(&peer_id).await {
        return;
    }

    emit(
        &shared.ev_tx,
        &shared.ctx,
        NetEvent::Log(format!(
            "{} ile bağlandı: {} ({}:{}, v{})",
            source, peer_name, target_ip, tcp_port, negotiated_proto
        )),
    );

    handle_session(
        tls_stream,
        peer_id,
        peer_name,
        target_ip,
        peer_cert,
        negotiated_proto,
        initial_pkt,
        shared,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn handle_session<S>(
    stream: S,
    peer_id: String,
    peer_name: String,
    peer_ip: IpAddr,
    peer_cert_der: Option<Vec<u8>>,
    protocol_version: u64,
    initial_packet: Option<NetworkPacket>,
    shared: SharedRuntime,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Some(cert_bytes) = peer_cert_der else {
        emit(
            &shared.ev_tx,
            &shared.ctx,
            NetEvent::SecurityAlert(format!(
                "{} istemci sertifikası sunmadı; bağlantı reddedildi.",
                peer_name
            )),
        );
        return;
    };

    let fingerprint = tls::sha256_fingerprint(&cert_bytes);

    let initially_paired = match shared.trusted_store.verify(&peer_id, &fingerprint) {
        PinStatus::Trusted => true,
        PinStatus::Untrusted => false,
        PinStatus::Mismatch { expected } => {
            let msg = format!(
                "SERTİFİKA UYUŞMAZLIĞI! {} ({}) beklenen parmak iziyle eşleşmiyor! Beklenen: {} | Gelen: {}. Bağlantı engellendi.",
                peer_name,
                peer_id,
                tls::short_fingerprint(&expected),
                tls::short_fingerprint(&fingerprint)
            );
            emit(&shared.ev_tx, &shared.ctx, NetEvent::SecurityAlert(msg));
            shared.notify(
                "Güvenlik Uyarısı: Sertifika Uyuşmazlığı".into(),
                format!("{} bağlantısı reddedildi.", peer_name),
            );
            return;
        }
    };

    let (reader, mut writer) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::channel::<NetworkPacket>(256);
    let (close_tx, mut close_rx) = mpsc::channel::<()>(1);
    let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
    let session_start_ms = now_ms();

    let auto_backup_eligible = {
        let cfg = shared.config.read().unwrap();
        initially_paired
            && cfg.auto_photo_backup
            && (!cfg.photo_backup_wifi_only || photo_backup::is_local_lan_ip(peer_ip))
    };

    {
        let mut guard = shared.sessions.write().await;
        if let Some(prev) = guard.remove(&peer_id) {
            let _ = prev.close_tx.try_send(());
        }
        let auto_mount_sftp = (initially_paired
            && shared.config.read().unwrap().auto_mount_sftp_on_connect)
            || auto_backup_eligible;
        if initially_paired {
            shared.disconnect_generation.fetch_add(1, Ordering::Relaxed);
        }
        guard.insert(
            peer_id.clone(),
            PeerSession {
                session_id,
                peer_id: peer_id.clone(),
                peer_name: peer_name.clone(),
                peer_ip,
                fingerprint: fingerprint.clone(),
                protocol_version,
                paired: initially_paired,
                local_approved: initially_paired,
                remote_approved: initially_paired,
                battery: None,
                low_battery_alerted: false,
                high_battery_alerted: false,
                signal: None,
                remote_media: MediaTrackState::default(),
                sftp: None,
                sftp_auto_open_pending: false,
                sftp_auto_mount_pending: auto_mount_sftp,
                sftp_backup_pending: auto_backup_eligible,
                tx: tx.clone(),
                close_tx,
            },
        );
    }

    {
        let mut sel = shared.selected_peer_id.write().unwrap();
        if sel.is_none() {
            *sel = Some(peer_id.clone());
        }
    }

    shared.emit_sessions_snapshot().await;

    if initially_paired {
        sync_initial_paired_capabilities(&shared, &tx, auto_backup_eligible).await;
    }

    let write_task = tokio::spawn(async move {
        while let Some(pkt) = rx.recv().await {
            if let Ok(wire) = pkt.to_wire() {
                if writer.write_all(wire.as_bytes()).await.is_err() {
                    break;
                }
                let _ = writer.flush().await;
            }
        }
    });

    let mut lines = BufReader::new(reader).lines();
    let mut pending_pkt = initial_packet;

    loop {
        let pkt = if let Some(p) = pending_pkt.take() {
            p
        } else {
            tokio::select! {
                _ = close_rx.recv() => break,
                res = lines.next_line() => {
                    match res {
                        Ok(Some(line)) => {
                            let Ok(parsed) = serde_json::from_str::<NetworkPacket>(&line) else {
                                continue;
                            };
                            parsed
                        }
                        _ => break,
                    }
                }
            }
        };

        if pkt.packet_type == "kdeconnect.pair" {
            let wants_pair = pkt.body["pair"].as_bool().unwrap_or(false);
            if wants_pair {
                let mut should_pin = false;
                let mut already_paired = false;
                {
                    let mut guard = shared.sessions.write().await;
                    if let Some(sess) = guard.get_mut(&peer_id) {
                        if sess.session_id == session_id {
                            sess.remote_approved = true;
                            already_paired = sess.paired;
                            if sess.local_approved && !sess.paired {
                                sess.paired = true;
                                should_pin = true;
                            }
                        }
                    }
                }
                if should_pin {
                    finalize_pin(&shared, &peer_id, &peer_name, &fingerprint, &tx).await;
                } else if !already_paired {
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::PairRequested {
                            peer_id: peer_id.clone(),
                            peer_name: peer_name.clone(),
                            fingerprint: fingerprint.clone(),
                        },
                    );
                    shared.notify(
                        "Eşleştirme İsteği".into(),
                        format!(
                            "{} eşleştirmek istiyor (SHA-256: {})",
                            peer_name,
                            tls::short_fingerprint(&fingerprint)
                        ),
                    );
                }
            } else {
                let _ = shared.trusted_store.unpin_peer(&peer_id);
                {
                    let mut guard = shared.sessions.write().await;
                    if let Some(sess) = guard.get_mut(&peer_id) {
                        if sess.session_id == session_id {
                            sess.paired = false;
                            sess.local_approved = false;
                            sess.remote_approved = false;
                        }
                    }
                }
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::TrustedListUpdated {
                        peers: shared.trusted_store.list(),
                    },
                );
                shared.emit_sessions_snapshot().await;
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::Log(format!("{} eşleştirmeyi kaldırdı.", peer_name)),
                );
            }
            continue;
        }

        let is_paired_now = {
            shared
                .sessions
                .read()
                .await
                .get(&peer_id)
                .map(|s| s.session_id == session_id && s.paired)
                .unwrap_or(false)
        };
        if !is_paired_now {
            continue;
        }

        match pkt.packet_type.as_str() {
            "kdeconnect.ping" => {
                let msg = pkt.body["message"].as_str().unwrap_or("Ping!").to_string();
                emit(
                    &shared.ev_tx,
                    &shared.ctx,
                    NetEvent::Log(format!("[PING] {}: {}", peer_name, msg)),
                );
                shared.play_sound(SoundCue::Ping);
                shared.notify(format!("Ping — {}", peer_name), msg);
            }
            "kdeconnect.lock.request" => {
                let lock_enabled = shared.config.read().unwrap().remote_lock_enabled;
                if !lock_enabled {
                    continue;
                }
                let set_locked = pkt.body["setLocked"].as_bool();
                let req_locked = pkt.body["requestLocked"].as_bool().unwrap_or(false);
                let tx_lock = tx.clone();
                let ev_lock = shared.ev_tx.clone();
                let ctx_lock = shared.ctx.clone();
                let pname_lock = peer_name.clone();
                tokio::task::spawn_blocking(move || {
                    if let Some(target_lock) = set_locked {
                        if target_lock {
                            match system_ops::lock_screen() {
                                Ok(()) => {
                                    emit(
                                        &ev_lock,
                                        &ctx_lock,
                                        NetEvent::Log(format!(
                                            "{} isteğiyle PC ekranı kilitlendi.",
                                            pname_lock
                                        )),
                                    );
                                    let _ = tx_lock.blocking_send(NetworkPacket::lock_state(true));
                                }
                                Err(e) => {
                                    emit(
                                        &ev_lock,
                                        &ctx_lock,
                                        NetEvent::Log(format!("Ekran kilitleme hatası: {}", e)),
                                    );
                                    let cur = system_ops::is_session_locked();
                                    let _ = tx_lock.blocking_send(NetworkPacket::lock_state(cur));
                                }
                            }
                        } else {
                            let _ = system_ops::unlock_screen();
                            let cur = system_ops::is_session_locked();
                            let _ = tx_lock.blocking_send(NetworkPacket::lock_state(cur));
                        }
                    } else if req_locked {
                        let cur = system_ops::is_session_locked();
                        let _ = tx_lock.blocking_send(NetworkPacket::lock_state(cur));
                    }
                });
            }
            "kdeconnect.battery" => {
                let charge = pkt.body["currentCharge"].as_i64().unwrap_or(-1);
                let charging = pkt.body["isCharging"].as_bool().unwrap_or(false);
                let (low_alert_enabled, high_alert_enabled, high_threshold) = {
                    let cfg = shared.config.read().unwrap();
                    (
                        cfg.low_battery_alert,
                        cfg.high_battery_alert,
                        cfg.high_battery_threshold as i64,
                    )
                };
                let mut trigger_low_alert = false;
                let mut trigger_high_alert = false;

                {
                    let mut guard = shared.sessions.write().await;
                    if let Some(sess) = guard.get_mut(&peer_id) {
                        if sess.session_id == session_id {
                            sess.battery = Some((charge, charging));
                            if charging || charge > 20 {
                                sess.low_battery_alerted = false;
                            } else if low_alert_enabled
                                && (1..=15).contains(&charge)
                                && !sess.low_battery_alerted
                            {
                                sess.low_battery_alerted = true;
                                trigger_low_alert = true;
                            }

                            if !charging || charge < (high_threshold - 5).max(50) {
                                sess.high_battery_alerted = false;
                            } else if high_alert_enabled
                                && charging
                                && charge >= high_threshold
                                && !sess.high_battery_alerted
                            {
                                sess.high_battery_alerted = true;
                                trigger_high_alert = true;
                            }
                        }
                    }
                }

                if trigger_low_alert {
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Log(format!(
                            "[DÜŞÜK PİL] {} pili %{} seviyesine düştü!",
                            peer_name, charge
                        )),
                    );
                    shared.play_sound(SoundCue::Alert);
                    shared.notify(
                        format!("Düşük Pil — {}", peer_name),
                        format!("Telefonunuzun pili %{} seviyesinde (şarj olmuyor).", charge),
                    );
                }

                if trigger_high_alert {
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Log(format!(
                            "[ŞARJ DOLDU] {} pili %{} seviyesine ulaştı — şarjdan çıkarabilirsin.",
                            peer_name, charge
                        )),
                    );
                    shared.play_sound(SoundCue::Done);
                    shared.notify(
                        format!("Şarj Doldu — {}", peer_name),
                        format!("Pil %{} oldu, şarjdan çıkarabilirsin.", charge),
                    );
                }

                shared.emit_sessions_snapshot().await;
            }
            "kdeconnect.connectivity_report" => {
                if let Some(sig) = parse_connectivity_signal(&pkt.body) {
                    {
                        let mut guard = shared.sessions.write().await;
                        if let Some(sess) = guard.get_mut(&peer_id) {
                            if sess.session_id == session_id {
                                sess.signal = Some(sig);
                            }
                        }
                    }
                    shared.emit_sessions_snapshot().await;
                }
            }
            "kdeconnect.mpris" => {
                let mut ask_player_state: Option<String> = None;
                {
                    let mut guard = shared.sessions.write().await;
                    if let Some(sess) = guard.get_mut(&peer_id) {
                        if sess.session_id == session_id {
                            let rm = &mut sess.remote_media;
                            if let Some(arr) = pkt.body["playerList"].as_array() {
                                rm.players = arr
                                    .iter()
                                    .filter_map(|v| v.as_str().map(ToString::to_string))
                                    .collect();
                                if (rm.player.is_empty() || !rm.players.contains(&rm.player))
                                    && !rm.players.is_empty()
                                {
                                    rm.player = rm.players[0].clone();
                                    ask_player_state = Some(rm.player.clone());
                                }
                            }
                            if let Some(p) = pkt.body["player"].as_str() {
                                if !p.is_empty() {
                                    rm.player = p.to_string();
                                    if !rm.players.contains(&rm.player) {
                                        rm.players.push(rm.player.clone());
                                    }
                                }
                            }
                            if let Some(title) = pkt.body["title"].as_str() {
                                rm.title = title.to_string();
                            } else if let Some(np) = pkt.body["nowPlaying"].as_str() {
                                if rm.title.is_empty() {
                                    rm.title = np.to_string();
                                }
                            }
                            if let Some(artist) = pkt.body["artist"].as_str() {
                                rm.artist = artist.to_string();
                            }
                            if let Some(album) = pkt.body["album"].as_str() {
                                rm.album = album.to_string();
                            }
                            if let Some(playing) = pkt.body["isPlaying"].as_bool() {
                                rm.is_playing = playing;
                            }
                            if let Some(pos) = pkt.body["pos"].as_i64() {
                                rm.pos_ms = pos;
                            }
                            if let Some(len) = pkt.body["length"].as_i64() {
                                rm.length_ms = len;
                            }
                            if let Some(vol) = pkt.body["volume"].as_i64() {
                                rm.volume = vol;
                            }
                            if let Some(v) = pkt.body["canPlay"].as_bool() {
                                rm.can_play = v;
                            }
                            if let Some(v) = pkt.body["canPause"].as_bool() {
                                rm.can_pause = v;
                            }
                            if let Some(v) = pkt.body["canGoNext"].as_bool() {
                                rm.can_next = v;
                            }
                            if let Some(v) = pkt.body["canGoPrevious"].as_bool() {
                                rm.can_prev = v;
                            }
                            if let Some(v) = pkt.body["canSeek"].as_bool() {
                                rm.can_seek = v;
                            }
                        }
                    }
                }
                if let Some(p) = ask_player_state {
                    let _ = tx.send(NetworkPacket::mpris_request_state(&p)).await;
                }
                shared.emit_sessions_snapshot().await;
            }
            "kdeconnect.mpris.request" => {
                if shared.config.read().unwrap().mpris_expose_enabled {
                    let req_body = pkt.body.clone();
                    let tx_m = tx.clone();
                    let shared_m = shared.clone();
                    tokio::spawn(async move {
                        let responses = tokio::task::spawn_blocking(move || {
                            media::handle_incoming_mpris_request(&req_body)
                        })
                        .await
                        .unwrap_or_default();
                        for resp in responses {
                            let _ = tx_m.send(NetworkPacket::mpris_body(resp)).await;
                        }
                        shared_m.emit_local_system_state();
                    });
                }
            }
            "kdeconnect.systemvolume.request" => {
                if shared.config.read().unwrap().system_volume_enabled {
                    let req_body = pkt.body.clone();
                    let tx_v = tx.clone();
                    let shared_v = shared.clone();
                    tokio::spawn(async move {
                        let resp_opt = tokio::task::spawn_blocking(move || {
                            volume::apply_systemvolume_request(&req_body)
                        })
                        .await
                        .ok()
                        .flatten();
                        if let Some(resp) = resp_opt {
                            let _ = tx_v.send(NetworkPacket::systemvolume_body(resp)).await;
                        }
                        shared_v.emit_local_system_state();
                    });
                }
            }
            "kdeconnect.runcommand.request" => {
                let (enabled, commands) = {
                    let cfg = shared.config.read().unwrap();
                    (cfg.remote_commands_enabled, cfg.remote_commands.clone())
                };
                if pkt.body["requestCommandList"].as_bool().unwrap_or(false) {
                    let list = if enabled { &commands[..] } else { &[] };
                    let _ = tx.send(NetworkPacket::runcommand_list(list)).await;
                }
                if pkt.body["setup"].as_bool().unwrap_or(false) {
                    shared.flags.window_visible.store(true, Ordering::SeqCst);
                    shared
                        .ctx
                        .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    shared
                        .ctx
                        .send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    shared.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    emit(&shared.ev_tx, &shared.ctx, NetEvent::OpenRemoteTab);
                }
                if enabled {
                    if let Some(key) = pkt.body["key"].as_str() {
                        if let Some(found) = commands.iter().find(|c| c.id == key) {
                            let _ = StdCommand::new("sh")
                                .args(["-c", &found.command])
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .spawn();
                            emit(
                                &shared.ev_tx,
                                &shared.ctx,
                                NetEvent::Log(format!(
                                    "[KOMUT] {} tarafından çalıştırıldı: {}",
                                    peer_name, found.name
                                )),
                            );
                            shared.notify(
                                format!("Uzaktan Komut — {}", peer_name),
                                format!("Çalıştırıldı: {}", found.name),
                            );
                        }
                    }
                }
            }
            "kdeconnect.mousepad.request" => {
                let (enabled, sensitivity) = {
                    let cfg = shared.config.read().unwrap();
                    (cfg.remote_input_enabled, cfg.pointer_sensitivity)
                };
                if enabled {
                    let body = pkt.body.clone();
                    let eng = shared.input_engine.clone();
                    let tx_echo = tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let echo_opt = eng
                            .lock()
                            .unwrap()
                            .handle_mousepad_packet(&body, sensitivity);
                        if let Some(echo) = echo_opt {
                            let _ = tx_echo.blocking_send(NetworkPacket::mousepad_echo(echo));
                        }
                    });
                }
            }
            "kdeconnect.presenter" => {
                let (enabled, sensitivity) = {
                    let cfg = shared.config.read().unwrap();
                    (cfg.remote_input_enabled, cfg.pointer_sensitivity)
                };
                if enabled {
                    let body = pkt.body.clone();
                    let eng = shared.input_engine.clone();
                    tokio::task::spawn_blocking(move || {
                        eng.lock()
                            .unwrap()
                            .handle_presenter_packet(&body, sensitivity);
                    });
                }
            }
            "kdeconnect.sftp" => {
                let info = sftp::parse_sftp_packet(&pkt.body, peer_ip);
                let mut auto_open = false;
                let mut auto_mount_silent = false;
                let mut backup_pending = false;
                {
                    let mut guard = shared.sessions.write().await;
                    if let Some(sess) = guard.get_mut(&peer_id) {
                        if sess.session_id == session_id {
                            auto_open = sess.sftp_auto_open_pending;
                            auto_mount_silent = sess.sftp_auto_mount_pending && !auto_open;
                            backup_pending = sess.sftp_backup_pending;
                            sess.sftp_auto_open_pending = false;
                            sess.sftp_auto_mount_pending = false;
                            sess.sftp_backup_pending = false;
                            sess.sftp = Some(info.clone());
                        }
                    }
                }
                shared.emit_sessions_snapshot().await;

                if let Some(err) = &info.error_message {
                    if backup_pending {
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::PhotoBackupStatus {
                                running: false,
                                message: format!("SFTP izni gerekli: {}", err),
                            },
                        );
                    }
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Log(format!(
                            "SFTP hatası ({}): {} — Android KDE Connect -> Eklenti Ayarları -> Dosya sistemi paylaşımı -> '+ Konum ekle' ile DCIM/Download klasörlerini seçin.",
                            peer_name, err
                        )),
                    );
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Toast(format!("SFTP Hatası: {} — Android'de konum ekleyin", err)),
                    );
                } else {
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Log(format!(
                            "Kablosuz telefon hafızası hazır ({}): {}:{} ({} klasör)",
                            peer_name,
                            info.host,
                            info.port,
                            info.folders.len()
                        )),
                    );
                    if auto_open || auto_mount_silent || backup_pending {
                        if let Some(first_folder) = info.folders.first().cloned() {
                            let pname = peer_name.clone();
                            let pname_bk = peer_name.clone();
                            let pid = peer_id.clone();
                            let shared_sftp = shared.clone();
                            tokio::spawn(async move {
                                let res = tokio::task::spawn_blocking(move || {
                                    if auto_open {
                                        sftp::open_sftp_folder(&pname, &info, &first_folder)
                                    } else {
                                        sftp::mount_sftp_folder_silent(&pname, &info, &first_folder)
                                    }
                                })
                                .await;
                                if let Ok(Ok(mounted_at)) = res {
                                    {
                                        let mut guard = shared_sftp.sessions.write().await;
                                        if let Some(sess) = guard.get_mut(&pid) {
                                            if let Some(ref mut st) = sess.sftp {
                                                st.local_mount = Some(mounted_at.clone());
                                            }
                                        }
                                    }
                                    if auto_mount_silent {
                                        emit(
                                            &shared_sftp.ev_tx,
                                            &shared_sftp.ctx,
                                            NetEvent::Log(format!(
                                                "SFTP otomatik bağlandı: {}",
                                                mounted_at
                                            )),
                                        );
                                        if !mounted_at.starts_with("sftp://") {
                                            let mpath = PathBuf::from(&mounted_at);
                                            let sh_g = shared_sftp.clone();
                                            tokio::spawn(async move {
                                                if let Ok(Ok(photos)) =
                                                    tokio::task::spawn_blocking(move || {
                                                        gallery::scan_phone_gallery(&mpath, 36)
                                                    })
                                                    .await
                                                {
                                                    emit(
                                                        &sh_g.ev_tx,
                                                        &sh_g.ctx,
                                                        NetEvent::GalleryLoaded {
                                                            photos,
                                                            error: None,
                                                        },
                                                    );
                                                }
                                            });
                                        }
                                    }
                                    if backup_pending && !mounted_at.starts_with("sftp://") {
                                        let is_auto =
                                            shared_sftp.config.read().unwrap().auto_photo_backup;
                                        spawn_photo_backup_task(
                                            shared_sftp.clone(),
                                            PathBuf::from(&mounted_at),
                                            pid.clone(),
                                            pname_bk,
                                            is_auto,
                                        );
                                    } else if backup_pending {
                                        emit(
                                            &shared_sftp.ev_tx,
                                            &shared_sftp.ctx,
                                            NetEvent::PhotoBackupStatus {
                                                running: false,
                                                message: "Otomatik yedekleme için sshfs yerel bağlama gereklidir.".into(),
                                            },
                                        );
                                    }
                                    shared_sftp.emit_sessions_snapshot().await;
                                }
                            });
                        }
                    }
                }
            }
            "kdeconnect.telephony" => {
                let event = pkt.body["event"].as_str().unwrap_or("");
                let is_cancel = pkt.body["isCancel"].as_bool().unwrap_or(false);
                let raw_num = pkt.body["phoneNumber"].as_str().unwrap_or("").to_string();
                let raw_name = pkt.body["contactName"].as_str().unwrap_or("").to_string();

                let caller = if !raw_name.is_empty() {
                    raw_name
                } else if !raw_num.is_empty() {
                    shared
                        .contacts
                        .read()
                        .unwrap()
                        .resolve(&raw_num)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| raw_num.clone())
                } else {
                    "Bilinmeyen Arayan".to_string()
                };

                if is_cancel {
                    emit(&shared.ev_tx, &shared.ctx, NetEvent::CallEnded);
                    if shared.call_muted_by_us.swap(false, Ordering::Relaxed) {
                        tokio::task::spawn_blocking(|| {
                            volume::set_default_sink_muted(false);
                        });
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::Log(
                                "Arama bitti; susturulan PC sesi geri açıldı.".into(),
                            ),
                        );
                    }
                    let to_resume = {
                        let mut p = shared.paused_players.write().unwrap();
                        std::mem::take(&mut *p)
                    };
                    if !to_resume.is_empty() {
                        tokio::task::spawn_blocking(move || {
                            media::resume_mpris(&to_resume);
                        });
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::Log(
                                "Arama bitti; duraklatılan medya devam ettirildi.".into(),
                            ),
                        );
                    }
                } else if event == "ringing" {
                    let entries = {
                        let mut hist = shared.call_history.write().unwrap();
                        hist.record_ringing(&peer_name, &caller, &raw_num, now_ms());
                        hist.save(&shared.state_dir);
                        hist.entries.clone()
                    };
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::CallHistoryUpdated(entries),
                    );
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::IncomingCall {
                            caller: caller.clone(),
                            number: raw_num.clone(),
                        },
                    );
                    shared.play_sound(SoundCue::Ping);
                    shared.notify(
                        format!("Gelen Arama ({}) — {}", peer_name, caller),
                        if raw_num.is_empty() || raw_num == caller {
                            "Telefon çalıyor...".into()
                        } else {
                            raw_num
                        },
                    );
                    if shared.config.read().unwrap().mute_system_on_call {
                        let muted_flag = shared.call_muted_by_us.clone();
                        let ev_tx = shared.ev_tx.clone();
                        let ctx = shared.ctx.clone();
                        tokio::task::spawn_blocking(move || {
                            if volume::get_default_sink_muted() == Some(false) {
                                volume::set_default_sink_muted(true);
                                muted_flag.store(true, Ordering::Relaxed);
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(
                                        "Gelen arama nedeniyle PC sistem sesi geçici olarak susturuldu."
                                            .into(),
                                    ),
                                );
                            }
                        });
                    }
                    if shared.flags.auto_pause_media.load(Ordering::Relaxed) {
                        let paused_arc = shared.paused_players.clone();
                        let ev_tx = shared.ev_tx.clone();
                        let ctx = shared.ctx.clone();
                        tokio::task::spawn_blocking(move || {
                            let paused = media::pause_playing_mpris();
                            if !paused.is_empty() {
                                let count = paused.len();
                                paused_arc.write().unwrap().extend(paused);
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    NetEvent::Log(format!(
                                        "Gelen arama nedeniyle {} medya oynatıcı duraklatıldı.",
                                        count
                                    )),
                                );
                            }
                        });
                    }
                } else if event == "missedCall" {
                    let entries = {
                        let mut hist = shared.call_history.write().unwrap();
                        hist.record_missed(&peer_name, &caller, &raw_num, now_ms());
                        hist.save(&shared.state_dir);
                        hist.entries.clone()
                    };
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::CallHistoryUpdated(entries),
                    );
                    emit(&shared.ev_tx, &shared.ctx, NetEvent::CallEnded);
                    if shared.call_muted_by_us.swap(false, Ordering::Relaxed) {
                        tokio::task::spawn_blocking(|| {
                            volume::set_default_sink_muted(false);
                        });
                    }
                    shared.notify(format!("Cevapsız Arama — {}", peer_name), caller);
                }
            }
            "kdeconnect.photo" => {
                if let Some(port) = pkt
                    .payload_transfer_info
                    .as_ref()
                    .and_then(|v| v["port"].as_u64())
                {
                    let filename = pkt.body["filename"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("telefon-foto-{}.jpg", now_ms()));
                    let size = pkt.payload_size.unwrap_or(-1);
                    let auto_open = shared.config.read().unwrap().auto_open_received_photos;
                    let shared_dl = shared.clone();
                    let fp_dl = fingerprint.clone();
                    let pname_dl = peer_name.clone();
                    tokio::spawn(async move {
                        receive_file_payload(
                            pname_dl,
                            peer_ip,
                            port as u16,
                            filename,
                            size,
                            fp_dl,
                            shared_dl,
                            auto_open,
                        )
                        .await;
                    });
                } else if pkt.body["cancel"].as_bool() == Some(true) {
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Log(format!(
                            "{} üzerinde fotoğraf çekimi iptal edildi.",
                            peer_name
                        )),
                    );
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Toast("Fotoğraf çekimi telefonda iptal edildi".into()),
                    );
                }
            }
            "kdeconnect.share.request" => {
                if let Some(port) = pkt
                    .payload_transfer_info
                    .as_ref()
                    .and_then(|v| v["port"].as_u64())
                {
                    let filename = pkt.body["filename"]
                        .as_str()
                        .unwrap_or("dosya.bin")
                        .to_string();
                    let size = pkt.payload_size.unwrap_or(-1);
                    let shared_dl = shared.clone();
                    let fp_dl = fingerprint.clone();
                    let pname_dl = peer_name.clone();
                    tokio::spawn(async move {
                        receive_file_payload(
                            pname_dl,
                            peer_ip,
                            port as u16,
                            filename,
                            size,
                            fp_dl,
                            shared_dl,
                            false,
                        )
                        .await;
                    });
                } else if let Some(url) = pkt.body["url"].as_str() {
                    let url_str = url.to_string();
                    let tid = NEXT_TRANSFER_ID.fetch_add(1, Ordering::Relaxed);
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::TransferUpdated(TransferItem {
                            id: tid,
                            peer_name: peer_name.clone(),
                            outgoing: false,
                            name: url_str.clone(),
                            path_or_url: url_str.clone(),
                            is_url: true,
                            transferred_bytes: 0,
                            total_bytes: 0,
                            speed_bps: 0,
                            state: TransferState::Completed,
                            status: format!("{} bağlantısı alındı", peer_name),
                            date_ms: now_ms(),
                        }),
                    );
                    shared.notify(format!("Bağlantı — {}", peer_name), url_str.clone());
                    if shared.flags.auto_open_urls.load(Ordering::Relaxed) {
                        let _ = media::open_external(&url_str);
                    }
                } else if let Some(text) = pkt.body["text"].as_str() {
                    let _ = shared
                        .clipboard_to_pc_tx
                        .send(LocalClipboardMsg::SetLocalOnly(text.to_string()));
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::ClipboardEntryAdded(ClipboardEntry {
                            text: text.to_string(),
                            from_phone: true,
                            peer_name: peer_name.clone(),
                            date_ms: now_ms(),
                        }),
                    );
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Log(format!("Paylaşılan metin panoya kopyalandı: {}", text)),
                    );
                }
            }
            "kdeconnect.notification" => {
                let notif_id = pkt.body["id"].as_str().unwrap_or("").to_string();
                let is_cancel = pkt.body["isCancel"].as_bool().unwrap_or(false);
                if is_cancel {
                    if !notif_id.is_empty() {
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::NotificationRemoved {
                                peer_id: peer_id.clone(),
                                notif_id,
                            },
                        );
                    }
                    continue;
                }
                let app_name = pkt.body["appName"]
                    .as_str()
                    .unwrap_or("Uygulama")
                    .to_string();
                let title = pkt.body["title"].as_str().unwrap_or("").to_string();
                let text = pkt.body["text"].as_str().unwrap_or("").to_string();
                let is_silent = pkt.body["silent"].as_bool().unwrap_or(false);
                let is_clearable = pkt.body["isClearable"].as_bool().unwrap_or(true);
                let reply_id = pkt.body["requestReplyId"]
                    .as_str()
                    .or_else(|| pkt.body["replyId"].as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                let actions: Vec<String> = pkt.body["actions"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();

                if !title.is_empty() || !text.is_empty() {
                    let is_muted = shared.config.read().unwrap().is_app_muted(&app_name);
                    let combined = format!("{} {}", title, text);
                    let otp_code = otp::extract_otp(&combined);

                    if let Some(code) = &otp_code {
                        if !is_silent {
                            let auto_copied = shared.flags.auto_copy_otp.load(Ordering::Relaxed);
                            if auto_copied {
                                let _ = shared
                                    .clipboard_to_pc_tx
                                    .send(LocalClipboardMsg::SetLocalOnly(code.clone()));
                            }
                            emit(
                                &shared.ev_tx,
                                &shared.ctx,
                                NetEvent::OtpDetected {
                                    sender: if title.is_empty() {
                                        app_name.clone()
                                    } else {
                                        format!("{} ({})", title, app_name)
                                    },
                                    code: code.clone(),
                                    auto_copied,
                                },
                            );
                        }
                    }

                    if !is_muted && !is_silent {
                        let summary = if title.is_empty() {
                            app_name.clone()
                        } else {
                            format!("{} — {}", app_name, title)
                        };
                        shared.notify(summary, text.clone());
                    }

                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Notification(PhoneNotification {
                            peer_id: peer_id.clone(),
                            peer_name: peer_name.clone(),
                            notif_id,
                            app_name,
                            title,
                            text,
                            reply_id,
                            actions,
                            is_clearable,
                            otp_code,
                            date_ms: now_ms(),
                        }),
                    );
                }
            }
            "kdeconnect.clipboard" | "kdeconnect.clipboard.connect" => {
                if pkt.packet_type == "kdeconnect.clipboard.connect" {
                    let ts = pkt.body["timestamp"].as_i64().unwrap_or(0);
                    if ts == 0 {
                        continue;
                    }
                }
                if let Some(content) = pkt.body["content"].as_str() {
                    if !content.is_empty()
                        && shared.flags.clipboard_enabled.load(Ordering::Relaxed)
                    {
                        let _ = shared
                            .clipboard_to_pc_tx
                            .send(LocalClipboardMsg::FromPhone(content.to_string()));
                        let preview: String = content.chars().take(48).collect();
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::ClipboardSynced(format!(
                                "{} → PC: {}",
                                peer_name, preview
                            )),
                        );
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::ClipboardEntryAdded(ClipboardEntry {
                                text: content.to_string(),
                                from_phone: true,
                                peer_name: peer_name.clone(),
                                date_ms: now_ms(),
                            }),
                        );
                    }
                }
            }
            "kdeconnect.contacts.response_uids_timestamps"
            | "kdeconnect.contacts.response_all_uids_timestamps" => {
                shared.contacts_sync_seq.fetch_add(1, Ordering::SeqCst);
                let mut uids: Vec<String> = Vec::new();
                if let Some(arr) = pkt.body["uids"].as_array() {
                    for u in arr {
                        if let Some(s) = u.as_str() {
                            if !s.is_empty() {
                                uids.push(s.to_string());
                            }
                        } else if let Some(n) = u.as_i64() {
                            uids.push(n.to_string());
                        } else if let Some(n) = u.as_u64() {
                            uids.push(n.to_string());
                        }
                    }
                }
                if uids.is_empty() {
                    if let Some(obj) = pkt.body.as_object() {
                        for k in obj.keys() {
                            if k != "uids" && !k.is_empty() {
                                uids.push(k.clone());
                            }
                        }
                    }
                }
                uids.sort();
                uids.dedup();
                if uids.is_empty() {
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Log(
                            "Telefon boş rehber listesi döndürdü — Android KDE Connect'te 'Kişiler eşitleme' eklentisini ve Kişiler iznini kontrol edin.".into(),
                        ),
                    );
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Toast(
                            "Boş rehber döndü — telefonda Kişiler iznini kontrol edin".into(),
                        ),
                    );
                } else {
                    emit(
                        &shared.ev_tx,
                        &shared.ctx,
                        NetEvent::Log(format!(
                            "{} rehber kaydı bulundu, indiriliyor...",
                            uids.len()
                        )),
                    );
                    let tx_vcards = tx.clone();
                    tokio::spawn(async move {
                        for chunk in uids.chunks(25) {
                            if tx_vcards
                                .send(NetworkPacket::contacts_request_vcards(chunk))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    });
                }
            }
            "kdeconnect.contacts.response_vcards" => {
                shared.contacts_sync_seq.fetch_add(1, Ordering::SeqCst);
                if let Some(obj) = pkt.body.as_object() {
                    let mut received_vcards = 0usize;
                    let mut added = 0usize;
                    let (snapshot, total_count) = {
                        let mut book = shared.contacts.write().unwrap();
                        for (k, v) in obj {
                            if k == "uids" {
                                continue;
                            }
                            if let Some(vcard) = v.as_str() {
                                received_vcards += 1;
                                if book.merge_vcard(vcard) {
                                    added += 1;
                                }
                            }
                        }
                        if added > 0 {
                            book.save_cache(&shared.contacts_path);
                        }
                        let total = book.len();
                        (book.clone(), total)
                    };
                    if added > 0 {
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::ContactsUpdated(snapshot),
                        );
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::Log(format!(
                                "{} kişi eklendi (toplam {} numara rehberde).",
                                added, total_count
                            )),
                        );
                    } else if received_vcards > 0 {
                        emit(
                            &shared.ev_tx,
                            &shared.ctx,
                            NetEvent::Log(format!(
                                "{} vCard alındı ancak telefon numarası içeren yeni kayıt bulunamadı.",
                                received_vcards
                            )),
                        );
                    }
                }
            }
            "kdeconnect.sms.messages" => {
                if let Some(arr) = pkt.body["messages"].as_array() {
                    let mut parsed = Vec::with_capacity(arr.len());
                    for m in arr {
                        let address = m["addresses"]
                            .as_array()
                            .and_then(|a| a.first())
                            .and_then(|o| o["address"].as_str())
                            .unwrap_or("Bilinmeyen")
                            .to_string();
                        let body = m["body"].as_str().unwrap_or("").to_string();
                        let mut attachments: Vec<SmsAttachment> = Vec::new();
                        if let Some(att_arr) = m["attachments"].as_array() {
                            for att in att_arr {
                                let part_id = att["part_id"].as_i64().unwrap_or(-1);
                                let mime_type = att["mime_type"]
                                    .as_str()
                                    .unwrap_or("application/octet-stream")
                                    .to_string();
                                let unique_identifier = att["unique_identifier"]
                                    .as_str()
                                    .map(ToString::to_string)
                                    .or_else(|| {
                                        att["unique_identifier"]
                                            .as_i64()
                                            .map(|n| n.to_string())
                                    })
                                    .unwrap_or_else(|| part_id.to_string());
                                if part_id >= 0 || !unique_identifier.is_empty() {
                                    attachments.push(SmsAttachment {
                                        part_id,
                                        mime_type,
                                        unique_identifier,
                                    });
                                }
                            }
                        }

                        if body.is_empty() && attachments.is_empty() {
                            continue;
                        }
                        let id = m["_id"].as_i64().unwrap_or(0);
                        let thread_id = m["thread_id"].as_i64();
                        let date_ms = m["date"].as_i64().unwrap_or(0);
                        let msg_type = m["type"].as_i64().unwrap_or(1);
                        let is_outgoing = msg_type == 2;
                        let otp_code = if is_outgoing {
                            None
                        } else {
                            otp::extract_otp(&body)
                        };

                        if !is_outgoing && date_ms >= session_start_ms - 15_000 {
                            let sender_display = {
                                let book = shared.contacts.read().unwrap();
                                book.resolve(&address)
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| address.clone())
                            };

                            if let Some(code) = &otp_code {
                                let auto_copied =
                                    shared.flags.auto_copy_otp.load(Ordering::Relaxed);
                                if auto_copied {
                                    let _ = shared
                                        .clipboard_to_pc_tx
                                        .send(LocalClipboardMsg::SetLocalOnly(code.clone()));
                                }
                                emit(
                                    &shared.ev_tx,
                                    &shared.ctx,
                                    NetEvent::OtpDetected {
                                        sender: sender_display.clone(),
                                        code: code.clone(),
                                        auto_copied,
                                    },
                                );
                                let notif_title = if auto_copied {
                                    format!(
                                        "Onay Kodu Kopyalandı: {} ({})",
                                        code, sender_display
                                    )
                                } else {
                                    format!("Onay Kodu: {} ({})", code, sender_display)
                                };
                                shared.notify(notif_title, body.clone());
                            } else {
                                let preview = if body.is_empty() {
                                    format!("[MMS Eki: {} dosya]", attachments.len())
                                } else {
                                    body.clone()
                                };
                                shared.notify(
                                    format!("Yeni SMS — {}", sender_display),
                                    preview,
                                );
                            }
                        }

                        parsed.push(SmsMessage {
                            id,
                            thread_id,
                            address,
                            body,
                            date_ms,
                            is_outgoing,
                            otp_code,
                            attachments,
                        });
                    }
                    if !parsed.is_empty() {
                        emit(&shared.ev_tx, &shared.ctx, NetEvent::SmsMessages(parsed));
                    }
                }
            }
            "kdeconnect.sms.attachment_file" => {
                if let Some(port) = pkt
                    .payload_transfer_info
                    .as_ref()
                    .and_then(|v| v["port"].as_u64())
                {
                    let filename = pkt.body["filename"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("mms-ek-{}.bin", now_ms()));
                    let size = pkt.payload_size.unwrap_or(-1);
                    let shared_dl = shared.clone();
                    let fp_dl = fingerprint.clone();
                    let pname_dl = peer_name.clone();
                    tokio::spawn(async move {
                        receive_file_payload(
                            pname_dl,
                            peer_ip,
                            port as u16,
                            filename,
                            size,
                            fp_dl,
                            shared_dl,
                            true,
                        )
                        .await;
                    });
                }
            }
            _ => {}
        }
    }

    write_task.abort();
    let (cleared_self, was_paired, remaining_paired) = {
        let mut guard = shared.sessions.write().await;
        if guard.get(&peer_id).map(|s| s.session_id) == Some(session_id) {
            let mut paired_flag = false;
            if let Some(removed) = guard.remove(&peer_id) {
                paired_flag = removed.paired;
                if let Some(ref info) = removed.sftp {
                    if let Some(ref mnt) = info.local_mount {
                        sftp::unmount_sftp_path(mnt);
                    }
                }
            }
            let rem = guard.values().filter(|s| s.paired).count();
            (true, paired_flag, rem)
        } else {
            (false, false, 0)
        }
    };
    if cleared_self {
        emit(
            &shared.ev_tx,
            &shared.ctx,
            NetEvent::Log(format!("Bağlantı kesildi: {}", peer_name)),
        );
        shared.emit_sessions_snapshot().await;

        if was_paired && remaining_paired == 0 {
            let (auto_lock, auto_pause, grace_secs) = {
                let cfg = shared.config.read().unwrap();
                (
                    cfg.auto_lock_on_disconnect,
                    cfg.auto_pause_on_disconnect,
                    cfg.disconnect_grace_secs,
                )
            };
            if auto_lock || auto_pause {
                let gen = shared.disconnect_generation.fetch_add(1, Ordering::Relaxed) + 1;
                let shared_dc = shared.clone();
                let pname_dc = peer_name.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(grace_secs)).await;
                    if shared_dc.disconnect_generation.load(Ordering::Relaxed) != gen {
                        return;
                    }
                    let still_none = shared_dc
                        .sessions
                        .read()
                        .await
                        .values()
                        .filter(|s| s.paired)
                        .count()
                        == 0;
                    if !still_none {
                        return;
                    }
                    tokio::task::spawn_blocking(move || {
                        if auto_pause {
                            let paused = media::pause_playing_mpris();
                            if !paused.is_empty() {
                                emit(
                                    &shared_dc.ev_tx,
                                    &shared_dc.ctx,
                                    NetEvent::Log(format!(
                                        "{} bağlantısı {} sn koptu; PC medyası otomatik duraklatıldı.",
                                        pname_dc, grace_secs
                                    )),
                                );
                            }
                        }
                        if auto_lock && system_ops::lock_screen().is_ok() {
                            emit(
                                &shared_dc.ev_tx,
                                &shared_dc.ctx,
                                NetEvent::Log(format!(
                                    "{} bağlantısı {} sn koptu; PC ekranı otomatik kilitlendi.",
                                    pname_dc, grace_secs
                                )),
                            );
                        }
                    });
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{
        CertificateParams, DistinguishedName as RcgenDn, DnType, KeyPair, PKCS_ECDSA_P256_SHA256,
    };
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
    use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
    use rustls::{
        ClientConfig, DigitallySignedStruct, DistinguishedName, Error as TlsError, ServerConfig,
        SignatureScheme,
    };
    use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, UnixTime};
    use serde_json::json;

    #[derive(Debug)]
    struct TestVerifier(Arc<CryptoProvider>);

    impl ServerCertVerifier for TestVerifier {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> std::result::Result<ServerCertVerified, TlsError> {
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
            verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn verify_tls13_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
            verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    impl ClientCertVerifier for TestVerifier {
        fn root_hint_subjects(&self) -> &[DistinguishedName] {
            &[]
        }
        fn verify_client_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: UnixTime,
        ) -> std::result::Result<ClientCertVerified, TlsError> {
            Ok(ClientCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
            verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn verify_tls13_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
            verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
        fn offer_client_auth(&self) -> bool {
            true
        }
        fn client_auth_mandatory(&self) -> bool {
            true
        }
    }

    #[allow(deprecated)]
    fn make_test_tls(device_id: &str) -> (TlsAcceptor, TlsConnector, String) {
        let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let mut params = CertificateParams::new(vec!["kdeconnect.local".to_string()]).unwrap();
        let mut dn = RcgenDn::new();
        dn.push(DnType::CommonName, device_id);
        params.distinguished_name = dn;
        let cert = params.self_signed(&key_pair).unwrap();
        let cert_bytes = cert.der().to_vec();
        let fp = tls::sha256_fingerprint(&cert_bytes);
        let cert_der = CertificateDer::from(cert_bytes);
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pair.serialize_der()));

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = Arc::new(TestVerifier(provider.clone()));

        let server_cfg = ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_client_cert_verifier(verifier.clone())
            .with_single_cert(vec![cert_der.clone()], key_der.clone_key())
            .unwrap();
        let client_cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_auth_cert(vec![cert_der], key_der)
            .unwrap();
        (
            TlsAcceptor::from(Arc::new(server_cfg)),
            TlsConnector::from(Arc::new(client_cfg)),
            fp,
        )
    }

    fn make_test_runtime(
        pc_id: &str,
        acceptor: TlsAcceptor,
        connector: TlsConnector,
        temp_dir: &Path,
    ) -> (SharedRuntime, std_mpsc::Receiver<NetEvent>) {
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let (clip_tx, _clip_rx) = std_mpsc::channel();
        let flags = AppFlags {
            clipboard_enabled: Arc::new(AtomicBool::new(false)),
            desktop_notifications: Arc::new(AtomicBool::new(false)),
            auto_copy_otp: Arc::new(AtomicBool::new(false)),
            auto_pause_media: Arc::new(AtomicBool::new(false)),
            auto_open_urls: Arc::new(AtomicBool::new(false)),
            auto_tailscale: Arc::new(AtomicBool::new(false)),
            window_visible: Arc::new(AtomicBool::new(true)),
            allow_quit: Arc::new(AtomicBool::new(false)),
        };
        let cfg = AppConfig {
            system_volume_enabled: false,
            mpris_expose_enabled: false,
            remote_commands_enabled: false,
            ..Default::default()
        };

        let shared = SharedRuntime {
            device_id: pc_id.to_string(),
            tcp_port: PORT,
            state_dir: temp_dir.to_path_buf(),
            notif_icon: String::new(),
            config: Arc::new(StdRwLock::new(cfg)),
            sessions: Arc::new(RwLock::new(HashMap::new())),
            selected_peer_id: Arc::new(StdRwLock::new(None)),
            active_transfers: Arc::new(StdMutex::new(HashMap::new())),
            input_engine: Arc::new(StdMutex::new(RemoteInputEngine::new())),
            trusted_store: TrustedStore::load(temp_dir),
            contacts: Arc::new(StdRwLock::new(ContactBook::default())),
            contacts_path: temp_dir.join("contacts_cache.json"),
            contacts_sync_seq: Arc::new(AtomicU64::new(0)),
            discovered: Arc::new(StdRwLock::new(HashMap::new())),
            known_peers: Arc::new(StdRwLock::new(HashMap::new())),
            in_flight: Arc::new(StdMutex::new(HashMap::new())),
            scan_running: Arc::new(AtomicBool::new(false)),
            ev_tx,
            ctx: egui::Context::default(),
            flags,
            clipboard_to_pc_tx: clip_tx,
            tray_handle: Arc::new(RwLock::new(None)),
            acceptor,
            connector,
            paused_players: Arc::new(StdRwLock::new(Vec::new())),
            call_muted_by_us: Arc::new(AtomicBool::new(false)),
            disconnect_generation: Arc::new(AtomicU64::new(0)),
            guest_drop: Arc::new(RwLock::new(None)),
            call_history: Arc::new(StdRwLock::new(CallHistory::default())),
            photo_backup_running: Arc::new(AtomicBool::new(false)),
            last_auto_backup_by_peer: Arc::new(StdMutex::new(HashMap::new())),
        };
        (shared, ev_rx)
    }

    #[test]
    fn parses_strongest_connectivity_signal() {
        let body = json!({
            "signalStrengths": {
                "1": { "networkType": "LTE", "signalStrength": 2 },
                "2": { "networkType": "5G", "signalStrength": 4 }
            }
        });
        let sig = parse_connectivity_signal(&body).unwrap();
        assert_eq!(sig.network_type, "5G");
        assert_eq!(sig.strength, 4);
    }

    #[tokio::test]
    async fn direct_outgoing_tcp_handshake_works_with_v8_phone_and_multi_device() {
        let pc_id = "pc_device_id_11112222333344445555";
        let phone_id = "phone_v8_id_11112222333344445555";
        let temp_dir = std::env::temp_dir().join(format!("kdeconnect_test_v8_{}", now_ms()));
        let _ = std::fs::create_dir_all(&temp_dir);

        let (pc_acceptor, pc_connector, _) = make_test_tls(pc_id);
        let (_, phone_connector, phone_fp) = make_test_tls(phone_id);
        let (shared, ev_rx) = make_test_runtime(pc_id, pc_acceptor, pc_connector, &temp_dir);
        shared
            .trusted_store
            .pin_peer(phone_id, "Pixel-v8", &phone_fp)
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let udp = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());

        let phone_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let line = read_identity_line(&mut sock).await.unwrap();
            let ident: NetworkPacket = serde_json::from_str(&line).unwrap();
            assert_eq!(ident.packet_type, "kdeconnect.identity");
            assert_eq!(ident.body["protocolVersion"], 8);

            let sn = ServerName::try_from("kdeconnect.local").unwrap();
            let mut tls = phone_connector.connect(sn, sock).await.unwrap();

            let phone_enc = NetworkPacket::new(
                "kdeconnect.identity",
                json!({
                    "deviceId": phone_id,
                    "deviceName": "Pixel-v8",
                    "deviceType": "phone",
                    "protocolVersion": 8,
                    "incomingCapabilities": [],
                    "outgoingCapabilities": []
                }),
            )
            .to_wire()
            .unwrap();
            tls.write_all(phone_enc.as_bytes()).await.unwrap();
            tls.flush().await.unwrap();

            let pc_enc = read_encrypted_identity_line(&mut tls, Duration::from_secs(2))
                .await
                .unwrap()
                .expect("expected PC encrypted identity");
            assert_eq!(pc_enc.packet_type, "kdeconnect.identity");
            assert_eq!(pc_enc.body["deviceId"], pc_id);

            let bat = NetworkPacket::new(
                "kdeconnect.battery",
                json!({ "currentCharge": 91, "isCharging": false }),
            )
            .to_wire()
            .unwrap();
            tls.write_all(bat.as_bytes()).await.unwrap();

            let sig = NetworkPacket::new(
                "kdeconnect.connectivity_report",
                json!({
                    "signalStrengths": {
                        "1": { "networkType": "5G", "signalStrength": 4 }
                    }
                }),
            )
            .to_wire()
            .unwrap();
            tls.write_all(sig.as_bytes()).await.unwrap();
            tls.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(120)).await;
        });

        let shared_c = shared.clone();
        let pc_task = tokio::spawn(async move {
            connect_to_peer_tcp(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                port,
                None,
                None,
                None,
                "Doğrudan TCP",
                shared_c,
                udp,
                Duration::from_secs(2),
                false,
            )
            .await;
        });

        phone_task.await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(2), pc_task).await;

        let events: Vec<NetEvent> = ev_rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(
            e,
            NetEvent::SessionsUpdated { peers, .. }
                if peers.iter().any(|p| p.peer_name == "Pixel-v8"
                    && p.pinned
                    && p.battery == Some((91, false))
                    && p.signal.as_ref().map(|s| s.network_type.as_str()) == Some("5G"))
        )));
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn direct_outgoing_tcp_handshake_works_with_v7_phone_without_losing_first_packet() {
        let pc_id = "pc_device_id_aaaa1111bbbb2222cccc";
        let phone_id = "phone_v7_id_aaaa1111bbbb2222cccc";
        let temp_dir = std::env::temp_dir().join(format!("kdeconnect_test_v7_{}", now_ms()));
        let _ = std::fs::create_dir_all(&temp_dir);

        let (pc_acceptor, pc_connector, _) = make_test_tls(pc_id);
        let (_, phone_connector, phone_fp) = make_test_tls(phone_id);
        let (shared, ev_rx) = make_test_runtime(pc_id, pc_acceptor, pc_connector, &temp_dir);
        shared
            .trusted_store
            .pin_peer(phone_id, "Galaxy-v7", &phone_fp)
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let udp = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());

        let phone_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let line = read_identity_line(&mut sock).await.unwrap();
            let ident: NetworkPacket = serde_json::from_str(&line).unwrap();
            assert_eq!(ident.packet_type, "kdeconnect.identity");

            let sn = ServerName::try_from("kdeconnect.local").unwrap();
            let mut tls = phone_connector.connect(sn, sock).await.unwrap();

            let bat = NetworkPacket::new(
                "kdeconnect.battery",
                json!({ "currentCharge": 84, "isCharging": true }),
            )
            .to_wire()
            .unwrap();
            tls.write_all(bat.as_bytes()).await.unwrap();
            tls.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(120)).await;
        });

        let shared_c = shared.clone();
        let pc_task = tokio::spawn(async move {
            connect_to_peer_tcp(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                port,
                None,
                None,
                None,
                "Doğrudan TCP",
                shared_c,
                udp,
                Duration::from_secs(2),
                false,
            )
            .await;
        });

        phone_task.await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(2), pc_task).await;

        let events: Vec<NetEvent> = ev_rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(
            e,
            NetEvent::SessionsUpdated { peers, .. }
                if peers.iter().any(|p| p.peer_name == "Galaxy-v7"
                    && p.pinned
                    && p.battery == Some((84, true)))
        )));
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn pc_initiated_pairing_sends_v8_timestamp_and_completes_on_phone_accept() {
        let pc_id = "pc_device_id_pair1111bbbb2222cccc";
        let phone_id = "phone_v8_pair_aaaa1111bbbb2222cc";
        let temp_dir = std::env::temp_dir().join(format!("kdeconnect_test_pair_{}", now_ms()));
        let _ = std::fs::create_dir_all(&temp_dir);

        let (pc_acceptor, pc_connector, _) = make_test_tls(pc_id);
        let (_, phone_connector, _) = make_test_tls(phone_id);
        let (shared, ev_rx) = make_test_runtime(pc_id, pc_acceptor, pc_connector, &temp_dir);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let udp = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());

        // Simüle v8 Android telefon: önce PC'nin şifreli kimliğini bekler, sonra kendi kimliğini yollar,
        // ardından PC'den gelen timestamp'li kdeconnect.pair isteğini kabul eder.
        let phone_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let line = read_identity_line(&mut sock).await.unwrap();
            let ident: NetworkPacket = serde_json::from_str(&line).unwrap();
            assert_eq!(ident.packet_type, "kdeconnect.identity");

            let sn = ServerName::try_from("kdeconnect.local").unwrap();
            let mut tls = phone_connector.connect(sn, sock).await.unwrap();

            let pc_enc = read_encrypted_identity_line(&mut tls, Duration::from_secs(2))
                .await
                .unwrap()
                .expect("PC TLS sonrası şifreli kimlik göndermeli");
            assert_eq!(pc_enc.packet_type, "kdeconnect.identity");

            let phone_enc = NetworkPacket::new(
                "kdeconnect.identity",
                json!({
                    "deviceId": phone_id,
                    "deviceName": "Xiaomi-v8",
                    "deviceType": "phone",
                    "protocolVersion": 8,
                    "incomingCapabilities": [],
                    "outgoingCapabilities": []
                }),
            )
            .to_wire()
            .unwrap();
            tls.write_all(phone_enc.as_bytes()).await.unwrap();
            tls.flush().await.unwrap();

            let pair_req = read_encrypted_identity_line(&mut tls, Duration::from_secs(3))
                .await
                .unwrap()
                .expect("PC eşleştirme isteği göndermeli");
            assert_eq!(pair_req.packet_type, "kdeconnect.pair");
            assert_eq!(pair_req.body["pair"], true);
            assert!(
                pair_req.body["timestamp"].as_i64().unwrap_or(0) > 1_600_000_000,
                "v8 eşleştirme isteğinde timestamp zorunlu!"
            );

            let accept = NetworkPacket::pair(true).to_wire().unwrap();
            tls.write_all(accept.as_bytes()).await.unwrap();
            tls.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        });

        let shared_conn = shared.clone();
        let pc_task = tokio::spawn(async move {
            connect_to_peer_tcp(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                port,
                None,
                None,
                None,
                "Doğrudan TCP",
                shared_conn,
                udp,
                Duration::from_secs(2),
                false,
            )
            .await;
        });

        // Oturum oluşunca PC tarafından eşleştirme isteği gönder
        let mut sent = false;
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let mut guard = shared.sessions.write().await;
            if let Some(sess) = guard.get_mut(phone_id) {
                sess.local_approved = true;
                let pkt = NetworkPacket::pair_request(sess.protocol_version);
                let _ = sess.tx.send(pkt).await;
                sent = true;
                break;
            }
        }
        assert!(sent, "PC oturumu açılıp eşleştirme isteği gönderilemedi");

        phone_task.await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(2), pc_task).await;

        let events: Vec<NetEvent> = ev_rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(
            e,
            NetEvent::SessionsUpdated { peers, .. }
                if peers.iter().any(|p| p.peer_name == "Xiaomi-v8" && p.pinned)
        )));
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
