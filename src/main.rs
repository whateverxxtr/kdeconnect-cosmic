mod call_log;
mod clipboard;
mod config;
mod contacts;
mod cosmic_theme;
mod diagnostics;
mod file_picker;
mod gallery;
mod guest_drop;
mod ipc;
mod mdns;
mod media;
mod network;
mod otp;
mod packet;
mod photo_backup;
mod qr;
mod remote_input;
mod scrcpy;
mod sftp;
mod system_ops;
mod tailscale;
mod tls;
mod tray;
mod volume;

use call_log::{CallKind, CallLogEntry};
use chrono::{Local, TimeZone};
use config::{default_quick_replies, default_remote_commands, AppConfig, RemoteCommandEntry};
use contacts::ContactBook;
use cosmic_theme::{blend, configure_cosmic_fonts, spawn_theme_watcher, CosmicPalette};
use diagnostics::{DiagFixAction, DiagItem, DiagStatus};
use eframe::egui::{self, Color32, Margin, RichText, Rounding, Stroke, Vec2};
use gallery::GalleryPhoto;
use guest_drop::GuestDropInfo;
use ipc::{CliOptions, IpcCommand};
use network::{
    spawn_network_thread, AppFlags, ClipboardEntry, ConnectedPeerInfo, DiscoveredPeer,
    FolderPickTarget, LocalSystemSnapshot, NetEvent, PhoneNotification, SmsMessage, TransferItem,
    TransferState, UiCommand,
};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, RwLock};
use tailscale::TailscaleInfo;
use tls::{short_fingerprint, TrustedPeer};
use tokio::sync::mpsc;
use tray::DaemonAction;
use uuid::Uuid;

const WINDOW_ICON_RGBA: &[u8] = include_bytes!("../assets/window_icon_64.rgba");

#[derive(Default, Clone)]
struct Conversation {
    address: String,
    thread_id: Option<i64>,
    messages: Vec<SmsMessage>,
    unread: usize,
}

impl Conversation {
    fn last_date(&self) -> i64 {
        self.messages.iter().map(|m| m.date_ms).max().unwrap_or(0)
    }

    fn last_preview(&self) -> &str {
        self.messages
            .last()
            .map(|m| {
                if !m.body.is_empty() {
                    m.body.as_str()
                } else if !m.attachments.is_empty() {
                    "📎 MMS Eki"
                } else {
                    "Henüz mesaj yok"
                }
            })
            .unwrap_or("Henüz mesaj yok")
    }
}

#[derive(PartialEq, Copy, Clone)]
enum NavSection {
    Sms,
    Notifications,
    Share,
    Remote,
    Settings,
    Logs,
}

#[derive(PartialEq, Copy, Clone)]
enum QrTargetMode {
    Lan,
    Tailscale,
}

struct OtpBanner {
    sender: String,
    code: String,
    copied_feedback: bool,
}

fn format_time(date_ms: i64) -> String {
    if date_ms <= 0 {
        return String::new();
    }
    Local
        .timestamp_millis_opt(date_ms)
        .single()
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_default()
}

fn format_speed(bps: u64) -> String {
    if bps >= 1024 * 1024 {
        format!("{:.1} MB/sn", bps as f64 / (1024.0 * 1024.0))
    } else if bps >= 1024 {
        format!("{} KB/sn", bps / 1024)
    } else if bps > 0 {
        format!("{} B/sn", bps)
    } else {
        String::new()
    }
}

fn format_duration_ms(ms: i64) -> String {
    if ms <= 0 {
        return "0:00".to_string();
    }
    let total_secs = ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{}:{:02}", mins, secs)
}

fn signal_bars_str(strength: i64) -> &'static str {
    match strength.clamp(0, 4) {
        4 => "●●●●",
        3 => "●●●○",
        2 => "●●○○",
        1 => "●○○○",
        _ => "○○○○",
    }
}

struct KdeConnectApp {
    cmd_tx: mpsc::UnboundedSender<UiCommand>,
    ev_rx: std_mpsc::Receiver<NetEvent>,

    shared_theme: Arc<RwLock<CosmicPalette>>,
    applied_theme: CosmicPalette,
    flags: AppFlags,
    config: AppConfig,
    app_icon_tex: Option<egui::TextureHandle>,

    local_fingerprint: String,
    trusted_peers: Vec<TrustedPeer>,
    contacts: ContactBook,

    lan_ip: Option<String>,
    tailscale: TailscaleInfo,
    is_scanning: bool,
    discovered_peers: Vec<DiscoveredPeer>,
    connected_peers: Vec<ConnectedPeerInfo>,
    selected_peer_id: Option<String>,
    local_sys: Option<LocalSystemSnapshot>,

    show_qr_modal: bool,
    qr_mode: QrTargetMode,

    pair_banner: Option<(String, String, String)>,
    security_alert: Option<String>,
    otp_banner: Option<OtpBanner>,
    incoming_call: Option<(String, String)>,
    last_clipboard_note: Option<String>,
    copied_toast: Option<(String, i64)>,

    conversations: BTreeMap<String, Conversation>,
    selected_address: Option<String>,

    search_query: String,
    chat_search_query: String,
    new_number_input: String,
    compose_input: String,
    share_url_input: String,
    guest_drop_path_input: String,
    phone_notify_input: String,
    new_cmd_name: String,
    new_cmd_exec: String,
    new_quick_reply_input: String,
    backup_path_input: String,
    hide_muted_notifs: bool,
    notif_reply_drafts: HashMap<String, String>,
    nav: NavSection,

    notifications: Vec<PhoneNotification>,
    call_history: Vec<CallLogEntry>,
    show_call_history_subtab: bool,
    transfers: Vec<TransferItem>,
    clipboard_history: Vec<ClipboardEntry>,
    guest_drop: Option<GuestDropInfo>,
    gallery_photos: Vec<GalleryPhoto>,
    gallery_textures: HashMap<PathBuf, egui::TextureHandle>,
    gallery_error: Option<String>,
    gallery_loading: bool,
    photo_backup_running: bool,
    photo_backup_status: Option<String>,
    health_checks: Vec<DiagItem>,
    pending_cli_commands: Vec<IpcCommand>,
    cli_start_minimized: bool,
    minimized_applied: bool,
    show_window_pending: bool,
    handoff_to_daemon: Arc<AtomicBool>,
    transfer_close_warn_ms: i64,
    logs: Vec<String>,
}

impl KdeConnectApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        cli: CliOptions,
        handoff_to_daemon: Arc<AtomicBool>,
    ) -> Self {
        configure_cosmic_fonts(&cc.egui_ctx);
        let shared_theme = spawn_theme_watcher(cc.egui_ctx.clone());
        let applied_theme = shared_theme.read().unwrap().clone();

        let app_icon_tex = if WINDOW_ICON_RGBA.len() == 64 * 64 * 4 {
            let color_img = egui::ColorImage::from_rgba_unmultiplied([64, 64], WINDOW_ICON_RGBA);
            Some(cc.egui_ctx.load_texture(
                "kdeconnect_app_icon",
                color_img,
                egui::TextureOptions::LINEAR,
            ))
        } else {
            None
        };

        let flags = AppFlags {
            clipboard_enabled: Arc::new(AtomicBool::new(true)),
            desktop_notifications: Arc::new(AtomicBool::new(true)),
            auto_copy_otp: Arc::new(AtomicBool::new(true)),
            auto_pause_media: Arc::new(AtomicBool::new(true)),
            auto_open_urls: Arc::new(AtomicBool::new(false)),
            auto_tailscale: Arc::new(AtomicBool::new(true)),
            window_visible: Arc::new(AtomicBool::new(!cli.start_minimized)),
            allow_quit: Arc::new(AtomicBool::new(false)),
        };

        let (cmd_tx, ev_rx) = spawn_network_thread(cc.egui_ctx.clone(), flags.clone(), None);
        let health_checks = diagnostics::run_health_checks();

        Self {
            cmd_tx,
            ev_rx,
            shared_theme,
            applied_theme,
            flags,
            config: AppConfig::default(),
            app_icon_tex,
            local_fingerprint: String::new(),
            trusted_peers: Vec::new(),
            contacts: ContactBook::default(),
            lan_ip: None,
            tailscale: TailscaleInfo::default(),
            is_scanning: false,
            discovered_peers: Vec::new(),
            connected_peers: Vec::new(),
            selected_peer_id: None,
            local_sys: None,
            show_qr_modal: false,
            qr_mode: QrTargetMode::Lan,
            pair_banner: None,
            security_alert: None,
            otp_banner: None,
            incoming_call: None,
            last_clipboard_note: None,
            copied_toast: None,
            conversations: BTreeMap::new(),
            selected_address: None,
            search_query: String::new(),
            chat_search_query: String::new(),
            new_number_input: String::new(),
            compose_input: String::new(),
            share_url_input: String::new(),
            guest_drop_path_input: String::new(),
            phone_notify_input: String::new(),
            new_cmd_name: String::new(),
            new_cmd_exec: String::new(),
            new_quick_reply_input: String::new(),
            backup_path_input: AppConfig::default_backup_path()
                .to_string_lossy()
                .into_owned(),
            hide_muted_notifs: true,
            notif_reply_drafts: HashMap::new(),
            nav: NavSection::Sms,
            notifications: Vec::new(),
            call_history: Vec::new(),
            show_call_history_subtab: false,
            transfers: Vec::new(),
            clipboard_history: Vec::new(),
            guest_drop: None,
            gallery_photos: Vec::new(),
            gallery_textures: HashMap::new(),
            gallery_error: None,
            gallery_loading: false,
            photo_backup_running: false,
            photo_backup_status: None,
            health_checks,
            pending_cli_commands: cli.commands,
            cli_start_minimized: cli.start_minimized,
            minimized_applied: false,
            show_window_pending: false,
            handoff_to_daemon,
            transfer_close_warn_ms: 0,
            logs: vec![
                "Hazır: Sıfır-GPU Arka Plan Servisi, COSMIC Dosya Seçici, Fotoğraf Yedekleyici, Arama Geçmişi, Çoklu Cihaz, scrcpy, Galeri, Misafir QR ve MMS aktif.".into(),
            ],
        }
    }

    fn selected_peer(&self) -> Option<&ConnectedPeerInfo> {
        if let Some(ref sid) = self.selected_peer_id {
            if let Some(p) = self.connected_peers.iter().find(|p| &p.peer_id == sid) {
                return Some(p);
            }
        }
        self.connected_peers.first()
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.copied_toast = Some((msg.into(), packet::now_ms()));
    }

    fn copy_text_with_toast(&mut self, ctx: &egui::Context, text: &str, label: &str) {
        ctx.copy_text(text.to_string());
        let _ = self.cmd_tx.send(UiCommand::CopyLocal(text.to_string()));
        let short_preview: String = text.chars().take(28).collect();
        self.show_toast(format!("{}: {}", label, short_preview));
    }

    fn persist_config(&self) {
        let _ = self.cmd_tx.send(UiCommand::SaveConfig(self.config.clone()));
    }

    fn toggle_mute_app(&mut self, app_name: &str) {
        let trimmed = app_name.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(pos) = self
            .config
            .muted_apps
            .iter()
            .position(|m| m.eq_ignore_ascii_case(trimmed))
        {
            self.config.muted_apps.remove(pos);
        } else {
            self.config.muted_apps.push(trimmed.to_string());
        }
        self.persist_config();
    }

    fn display_name(&self, address: &str) -> (String, Option<String>) {
        if let Some(name) = self.contacts.resolve(address) {
            (name.to_string(), Some(address.to_string()))
        } else {
            (address.to_string(), None)
        }
    }

    fn sync_theme(&mut self, ctx: &egui::Context) {
        let latest = self.shared_theme.read().unwrap().clone();
        if latest != self.applied_theme {
            latest.apply_to_egui(ctx);
            self.applied_theme = latest;
        }
    }

    fn drain_events(&mut self) {
        while let Ok(ev) = self.ev_rx.try_recv() {
            match ev {
                NetEvent::LocalInfo {
                    fingerprint,
                    trusted_peers,
                    contacts,
                    config,
                } => {
                    self.local_fingerprint = fingerprint;
                    self.trusted_peers = trusted_peers;
                    self.contacts = contacts;
                    self.config = config;
                }
                NetEvent::NetworkInfo { lan_ip, tailscale } => {
                    self.lan_ip = lan_ip;
                    self.tailscale = tailscale;
                }
                NetEvent::Scanning(scanning) => {
                    self.is_scanning = scanning;
                }
                NetEvent::DiscoveredPeers(peers) => {
                    self.discovered_peers = peers;
                }
                NetEvent::SessionsUpdated {
                    peers,
                    selected_peer_id,
                } => {
                    if peers.is_empty() {
                        self.pair_banner = None;
                        self.incoming_call = None;
                    } else if let Some((ref pid, _, _)) = self.pair_banner {
                        if peers.iter().any(|p| &p.peer_id == pid && p.pinned) {
                            self.pair_banner = None;
                        }
                    }
                    self.connected_peers = peers;
                    self.selected_peer_id = selected_peer_id;
                }
                NetEvent::LocalSystemState(snap) => {
                    self.local_sys = Some(snap);
                }
                NetEvent::OpenRemoteTab => {
                    self.nav = NavSection::Remote;
                }
                NetEvent::ShowWindowRequested => {
                    self.show_window_pending = true;
                }
                NetEvent::GuestDropChanged(info) => {
                    self.guest_drop = info;
                }
                NetEvent::GuestDropDownloadCount(cnt) => {
                    if let Some(ref mut g) = self.guest_drop {
                        g.downloads = cnt;
                    }
                }
                NetEvent::GalleryLoaded { photos, error } => {
                    self.gallery_loading = false;
                    self.gallery_photos = photos;
                    self.gallery_error = error;
                    self.gallery_textures.clear();
                }
                NetEvent::Log(line) => {
                    self.logs.push(line);
                    if self.logs.len() > 300 {
                        self.logs.remove(0);
                    }
                }
                NetEvent::SecurityAlert(msg) => {
                    self.logs.push(format!("[GÜVENLİK] {}", msg));
                    self.security_alert = Some(msg);
                }
                NetEvent::PairRequested {
                    peer_id,
                    peer_name,
                    fingerprint,
                } => {
                    self.logs.push(format!(
                        "{} eşleştirme istedi (SHA-256: {})",
                        peer_name,
                        short_fingerprint(&fingerprint)
                    ));
                    self.pair_banner = Some((peer_id, peer_name, fingerprint));
                }
                NetEvent::TrustedListUpdated { peers } => {
                    self.trusted_peers = peers;
                }
                NetEvent::OtpDetected {
                    sender,
                    code,
                    auto_copied,
                } => {
                    self.otp_banner = Some(OtpBanner {
                        sender,
                        code: code.clone(),
                        copied_feedback: auto_copied,
                    });
                    if auto_copied {
                        self.copied_toast = Some((
                            format!("Onay kodu otomatik kopyalandı: {}", code),
                            packet::now_ms(),
                        ));
                    }
                }
                NetEvent::IncomingCall { caller, number } => {
                    self.incoming_call = Some((caller, number));
                }
                NetEvent::CallEnded => {
                    self.incoming_call = None;
                }
                NetEvent::TransferUpdated(item) => {
                    if let Some(existing) = self.transfers.iter_mut().find(|t| t.id == item.id) {
                        *existing = item;
                    } else {
                        self.transfers.insert(0, item);
                        if self.transfers.len() > 100 {
                            self.transfers.pop();
                        }
                    }
                }
                NetEvent::Notification(n) => {
                    if !n.notif_id.is_empty() {
                        if let Some(existing) = self
                            .notifications
                            .iter_mut()
                            .find(|x| x.peer_id == n.peer_id && x.notif_id == n.notif_id)
                        {
                            *existing = n;
                            continue;
                        }
                    }
                    self.notifications.insert(0, n);
                    if self.notifications.len() > 120 {
                        self.notifications.pop();
                    }
                }
                NetEvent::NotificationRemoved { peer_id, notif_id } => {
                    self.notifications
                        .retain(|n| !(n.peer_id == peer_id && n.notif_id == notif_id));
                }
                NetEvent::ContactsUpdated(book) => {
                    let count = book.len();
                    self.contacts = book;
                    if count > 0 {
                        self.show_toast(format!("✓ {} numara rehberle eşitlendi", count));
                    }
                }
                NetEvent::CallHistoryUpdated(entries) => {
                    self.call_history = entries;
                }
                NetEvent::PhotoBackupStatus { running, message } => {
                    self.photo_backup_running = running;
                    self.photo_backup_status = Some(message);
                }
                NetEvent::FolderPicked { target, path } => {
                    match target {
                        FolderPickTarget::DownloadDir => self.config.download_dir = path,
                        FolderPickTarget::PhotoBackupDir => self.config.photo_backup_dir = path,
                    }
                    self.persist_config();
                }
                NetEvent::Toast(msg) => {
                    self.show_toast(msg);
                }
                NetEvent::ClipboardSynced(note) => {
                    self.last_clipboard_note = Some(note.clone());
                    self.logs.push(format!("[PANO] {}", note));
                }
                NetEvent::ClipboardEntryAdded(entry) => {
                    let is_dup = self
                        .clipboard_history
                        .first()
                        .map(|top| top.text == entry.text)
                        .unwrap_or(false);
                    if !is_dup {
                        self.clipboard_history.insert(0, entry);
                        if self.clipboard_history.len() > 25 {
                            self.clipboard_history.pop();
                        }
                    }
                }
                NetEvent::SmsMessages(msgs) => {
                    let is_initial = self.conversations.is_empty();
                    for msg in msgs {
                        let key = msg.address.clone();
                        let is_selected = self.selected_address.as_deref() == Some(key.as_str());
                        let conv = self
                            .conversations
                            .entry(key.clone())
                            .or_insert_with(|| Conversation {
                                address: key.clone(),
                                thread_id: msg.thread_id,
                                messages: Vec::new(),
                                unread: 0,
                            });
                        if conv.thread_id.is_none() {
                            conv.thread_id = msg.thread_id;
                        }
                        let dup = conv.messages.iter().any(|existing| {
                            (msg.id != 0 && existing.id == msg.id)
                                || (existing.body == msg.body
                                    && (existing.date_ms - msg.date_ms).abs() < 5000
                                    && existing.is_outgoing == msg.is_outgoing)
                        });
                        if !dup {
                            let incoming = !msg.is_outgoing;
                            conv.messages.push(msg);
                            if incoming && !is_selected && !is_initial {
                                conv.unread += 1;
                            }
                        }
                        conv.messages.sort_by_key(|m| m.date_ms);
                    }
                    if self.selected_address.is_none() {
                        self.selected_address = self
                            .conversations
                            .values()
                            .max_by_key(|c| c.last_date())
                            .map(|c| c.address.clone());
                    }
                }
            }
        }
    }

    fn send_current_sms(&mut self) {
        let Some(phone) = self.selected_address.clone() else {
            return;
        };
        let body = self.compose_input.trim().to_string();
        if body.is_empty() {
            return;
        }
        let _ = self.cmd_tx.send(UiCommand::SendSms {
            phone: phone.clone(),
            body: body.clone(),
        });

        let conv = self
            .conversations
            .entry(phone.clone())
            .or_insert_with(|| Conversation {
                address: phone.clone(),
                thread_id: None,
                messages: Vec::new(),
                unread: 0,
            });
        conv.messages.push(SmsMessage {
            id: 0,
            thread_id: conv.thread_id,
            address: phone,
            body,
            date_ms: packet::now_ms(),
            is_outgoing: true,
            otp_code: None,
            attachments: Vec::new(),
        });
        self.compose_input.clear();
    }

    fn render_qr_window(&mut self, ctx: &egui::Context, t: &CosmicPalette) {
        if !self.show_qr_modal {
            return;
        }

        let mut open = self.show_qr_modal;
        let mut copy_ip: Option<String> = None;
        let mut connect_peer_ip: Option<String> = None;
        let mut connect_discovered: Option<(String, u16)> = None;
        let mut select_connected: Option<String> = None;
        let mut disconnect_connected: Option<String> = None;
        let mut refresh_net = false;
        let mut trigger_scan = false;

        egui::Window::new("QR ile Bağla & Ağ Cihazları")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(t.primary_base)
                    .stroke(Stroke::new(1.5_f32, t.accent_base))
                    .rounding(Rounding::same(t.radius_m))
                    .inner_margin(Margin::same(16.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(580.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if cosmic_nav_pill(
                                ui,
                                t,
                                "Yerel Wi-Fi (LAN)",
                                self.qr_mode == QrTargetMode::Lan,
                            )
                            .clicked()
                            {
                                self.qr_mode = QrTargetMode::Lan;
                            }
                            if cosmic_nav_pill(
                                ui,
                                t,
                                "Uzaktan (Tailscale)",
                                self.qr_mode == QrTargetMode::Tailscale,
                            )
                            .clicked()
                            {
                                self.qr_mode = QrTargetMode::Tailscale;
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if cosmic_std_button(ui, t, "Yenile").clicked() {
                                        refresh_net = true;
                                    }
                                },
                            );
                        });

                        ui.add_space(10.0);

                        let active_ip = match self.qr_mode {
                            QrTargetMode::Lan => self.lan_ip.clone(),
                            QrTargetMode::Tailscale => self.tailscale.self_ip.clone(),
                        };

                        if let Some(ip) = active_ip {
                            ui.vertical_centered(|ui| {
                                qr::draw_qr(ui, &ip, 172.0, t.accent_base);
                                ui.add_space(8.0);

                                egui::Frame::none()
                                    .fill(t.secondary_base)
                                    .stroke(Stroke::new(1.0_f32, t.primary_divider))
                                    .rounding(Rounding::same(t.radius_s))
                                    .inner_margin(Margin::symmetric(12.0, 6.0))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&ip)
                                                    .monospace()
                                                    .size(16.0)
                                                    .color(t.accent_base)
                                                    .strong(),
                                            );
                                            ui.add_space(8.0);
                                            if cosmic_accent_button(ui, t, "IP'yi Kopyala")
                                                .clicked()
                                            {
                                                copy_ip = Some(ip.clone());
                                            }
                                        });
                                    });

                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(
                                        "Telefon kamerasıyla QR kodu okutup IP'yi kopyalayın,\nardından Android KDE Connect → IP ile cihaz ekle alanına yapıştırın.",
                                    )
                                    .size(12.0)
                                    .color(t.muted_text()),
                                );
                            });
                        } else {
                            egui::Frame::none()
                                .fill(t.secondary_base)
                                .rounding(Rounding::same(t.radius_s))
                                .inner_margin(Margin::same(12.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    let msg = match self.qr_mode {
                                        QrTargetMode::Lan => {
                                            "Yerel ağ IP adresi okunamadı. Ağ bağlantınızı kontrol edin."
                                        }
                                        QrTargetMode::Tailscale => {
                                            "Tailscale çalışmıyor veya kurulu değil.\nCachyOS'ta kurmak için:\nsudo pacman -S tailscale\nsudo systemctl enable --now tailscaled\nsudo tailscale up"
                                        }
                                    };
                                    ui.label(RichText::new(msg).size(12.5).color(t.secondary_on));
                                });
                        }

                        if !self.connected_peers.is_empty() {
                            ui.add_space(10.0);
                            ui.separator();
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(format!(
                                    "Aktif Bağlı Cihazlar ({})",
                                    self.connected_peers.len()
                                ))
                                .color(t.primary_on)
                                .strong(),
                            );
                            ui.add_space(6.0);

                            for cp in &self.connected_peers {
                                let is_sel =
                                    self.selected_peer_id.as_deref() == Some(cp.peer_id.as_str());
                                egui::Frame::none()
                                    .fill(t.secondary_base)
                                    .stroke(if is_sel {
                                        Stroke::new(1.5_f32, t.accent_base)
                                    } else {
                                        Stroke::NONE
                                    })
                                    .rounding(Rounding::same(t.radius_s))
                                    .inner_margin(Margin::symmetric(10.0, 7.0))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.vertical(|ui| {
                                                let lock = if cp.pinned { "🔒 " } else { "" };
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{}{}",
                                                        lock, cp.peer_name
                                                    ))
                                                    .color(t.primary_on)
                                                    .strong()
                                                    .size(13.0),
                                                );
                                                ui.label(
                                                    RichText::new(&cp.peer_ip)
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(t.muted_text()),
                                                );
                                            });
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if cosmic_danger_button(ui, t, "Kes").clicked()
                                                    {
                                                        disconnect_connected =
                                                            Some(cp.peer_id.clone());
                                                    }
                                                    if !cp.pinned
                                                        && cosmic_accent_button(ui, t, "Eşleştir")
                                                            .clicked()
                                                    {
                                                        let _ = self.cmd_tx.send(
                                                            UiCommand::PairPeer(Some(
                                                                cp.peer_id.clone(),
                                                            )),
                                                        );
                                                    }
                                                    if !is_sel
                                                        && cosmic_std_button(ui, t, "Seç")
                                                            .clicked()
                                                    {
                                                        select_connected =
                                                            Some(cp.peer_id.clone());
                                                    }
                                                },
                                            );
                                        });
                                    });
                                ui.add_space(4.0);
                            }
                        }

                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(8.0);

                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Yerel Ağda Bulunan Cihazlar ({})",
                                    self.discovered_peers.len()
                                ))
                                .color(t.primary_on)
                                .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let scan_lbl = if self.is_scanning {
                                        "Taranıyor..."
                                    } else {
                                        "Yeniden Tara"
                                    };
                                    if cosmic_std_button(ui, t, scan_lbl).clicked() {
                                        trigger_scan = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(6.0);

                        if self.discovered_peers.is_empty() {
                            let hint = if self.is_scanning {
                                "Ağ taranıyor (UDP broadcast + mDNS + doğrudan TCP)..."
                            } else {
                                "Henüz yerel ağda cihaz bulunamadı. Telefon/tablette KDE Connect açıkken 'Yeniden Tara'ya basın."
                            };
                            ui.label(RichText::new(hint).size(12.0).color(t.muted_text()));
                        } else {
                            egui::ScrollArea::vertical()
                                .id_salt("discovered_peers_scroll")
                                .max_height(130.0)
                                .show(ui, |ui| {
                                    for peer in &self.discovered_peers {
                                        let already_conn = self
                                            .connected_peers
                                            .iter()
                                            .any(|c| c.peer_id == peer.device_id);
                                        egui::Frame::none()
                                            .fill(t.secondary_base)
                                            .rounding(Rounding::same(t.radius_s))
                                            .inner_margin(Margin::symmetric(10.0, 7.0))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    let (rect, _) = ui.allocate_exact_size(
                                                        Vec2::splat(8.0),
                                                        egui::Sense::hover(),
                                                    );
                                                    ui.painter().circle_filled(
                                                        rect.center(),
                                                        4.0,
                                                        t.success,
                                                    );

                                                    ui.vertical(|ui| {
                                                        let is_trusted = self
                                                            .trusted_peers
                                                            .iter()
                                                            .any(|tp| {
                                                                tp.device_id == peer.device_id
                                                            });
                                                        let title = if is_trusted {
                                                            format!("🔒 {}", peer.name)
                                                        } else {
                                                            peer.name.clone()
                                                        };
                                                        ui.label(
                                                            RichText::new(title)
                                                                .color(t.primary_on)
                                                                .strong()
                                                                .size(13.0),
                                                        );
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{}:{} · v{} · {}",
                                                                peer.ip,
                                                                peer.tcp_port,
                                                                peer.protocol_version,
                                                                peer.source
                                                            ))
                                                            .monospace()
                                                            .size(11.0)
                                                            .color(t.muted_text()),
                                                        );
                                                    });

                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            if already_conn {
                                                                ui.label(
                                                                    RichText::new("Bağlı ✓")
                                                                        .size(12.0)
                                                                        .color(t.success)
                                                                        .strong(),
                                                                );
                                                            } else if cosmic_accent_button(
                                                                ui, t, "Bağlan",
                                                            )
                                                            .clicked()
                                                            {
                                                                connect_discovered = Some((
                                                                    peer.ip.clone(),
                                                                    peer.tcp_port,
                                                                ));
                                                            }
                                                        },
                                                    );
                                                });
                                            });
                                        ui.add_space(4.0);
                                    }
                                });
                        }

                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(8.0);

                        ui.horizontal(|ui| {
                            let ts_title = if let Some(name) = &self.tailscale.self_name {
                                format!("Tailscale Cihazları (Bu PC: {})", name)
                            } else {
                                "Tailscale Cihazları (4.5G/5G Uzaktan Erişim)".to_string()
                            };
                            ui.label(RichText::new(ts_title).color(t.primary_on).strong());
                        });
                        ui.add_space(6.0);

                        if !self.tailscale.available {
                            ui.label(
                                RichText::new(
                                    "Tailscale aktif olduğunda aynı Wi-Fi ağında değilken bile telefonunuz otomatik bulunur.",
                                )
                                .size(12.0)
                                .color(t.muted_text()),
                            );
                        } else if self.tailscale.peers.is_empty() {
                            ui.label(
                                RichText::new("Tailscale ağınızda henüz başka cihaz görünmüyor.")
                                    .size(12.0)
                                    .color(t.muted_text()),
                            );
                        } else {
                            egui::ScrollArea::vertical()
                                .id_salt("tailscale_peers_scroll")
                                .max_height(130.0)
                                .show(ui, |ui| {
                                    for peer in &self.tailscale.peers {
                                        egui::Frame::none()
                                            .fill(t.secondary_base)
                                            .rounding(Rounding::same(t.radius_s))
                                            .inner_margin(Margin::symmetric(10.0, 7.0))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    let dot = if peer.online {
                                                        t.success
                                                    } else {
                                                        t.muted_text()
                                                    };
                                                    let (rect, _) = ui.allocate_exact_size(
                                                        Vec2::splat(8.0),
                                                        egui::Sense::hover(),
                                                    );
                                                    ui.painter().circle_filled(
                                                        rect.center(),
                                                        4.0,
                                                        dot,
                                                    );

                                                    ui.vertical(|ui| {
                                                        let os_tag = if peer.os.is_empty() {
                                                            String::new()
                                                        } else {
                                                            format!(" ({})", peer.os)
                                                        };
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{}{}",
                                                                peer.name, os_tag
                                                            ))
                                                            .color(t.primary_on)
                                                            .strong()
                                                            .size(13.0),
                                                        );
                                                        ui.label(
                                                            RichText::new(&peer.ip)
                                                                .monospace()
                                                                .size(11.5)
                                                                .color(t.muted_text()),
                                                        );
                                                    });

                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            let btn_res = if peer.online {
                                                                cosmic_accent_button(
                                                                    ui, t, "Bağlan",
                                                                )
                                                            } else {
                                                                cosmic_std_button(ui, t, "Dene")
                                                            };
                                                            if btn_res.clicked() {
                                                                connect_peer_ip =
                                                                    Some(peer.ip.clone());
                                                            }
                                                        },
                                                    );
                                                });
                                            });
                                        ui.add_space(4.0);
                                    }
                                });
                        }
                    });
            });

        self.show_qr_modal = open;
        if let Some(ip) = copy_ip {
            self.copy_text_with_toast(ctx, &ip, "IP kopyalandı");
        }
        if let Some(pid) = select_connected {
            let _ = self.cmd_tx.send(UiCommand::SelectPeer(pid));
        }
        if let Some(pid) = disconnect_connected {
            let _ = self.cmd_tx.send(UiCommand::DisconnectPeer(Some(pid)));
        }
        if let Some((ip, port)) = connect_discovered {
            let _ = self.cmd_tx.send(UiCommand::ConnectPeer { ip, port });
        }
        if let Some(ip) = connect_peer_ip {
            let _ = self.cmd_tx.send(UiCommand::ConnectManualIp(ip));
        }
        if refresh_net {
            let _ = self.cmd_tx.send(UiCommand::RefreshNetworkInfo);
        }
        if trigger_scan {
            let _ = self.cmd_tx.send(UiCommand::Scan);
        }
    }

    fn render_remote_sidebar(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, t: &CosmicPalette) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            // 1. Çoklu Cihaz Geçişi
            ui.label(
                RichText::new(format!("Bağlı Cihazlar ({})", self.connected_peers.len()))
                    .color(t.primary_on)
                    .strong()
                    .size(13.5),
            );
            ui.add_space(4.0);

            if self.connected_peers.is_empty() {
                ui.label(
                    RichText::new("Bağlı telefon veya tablet yok. 'Ağı Tara'ya basın.")
                        .size(12.0)
                        .color(t.muted_text()),
                );
            } else {
                let peers_snap = self.connected_peers.clone();
                for cp in peers_snap {
                    let is_sel = self.selected_peer_id.as_deref() == Some(cp.peer_id.as_str());
                    egui::Frame::none()
                        .fill(if is_sel {
                            blend(t.accent_base, t.primary_base, 0.80)
                        } else {
                            t.secondary_base
                        })
                        .stroke(if is_sel {
                            Stroke::new(1.5_f32, t.accent_base)
                        } else {
                            Stroke::NONE
                        })
                        .rounding(Rounding::same(t.radius_s))
                        .inner_margin(Margin::symmetric(10.0, 8.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{}{}",
                                        if cp.pinned { "🔒 " } else { "" },
                                        cp.peer_name
                                    ))
                                    .color(t.primary_on)
                                    .strong(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if cosmic_danger_button(ui, t, "Kes").clicked() {
                                            let _ = self
                                                .cmd_tx
                                                .send(UiCommand::DisconnectPeer(Some(cp.peer_id.clone())));
                                        }
                                        if !is_sel && cosmic_accent_button(ui, t, "Aktif Yap").clicked() {
                                            let _ = self
                                                .cmd_tx
                                                .send(UiCommand::SelectPeer(cp.peer_id.clone()));
                                        }
                                    },
                                );
                            });
                            let mut meta_parts = vec![cp.peer_ip.clone()];
                            if let Some((pct, chg)) = cp.battery {
                                if pct >= 0 {
                                    meta_parts.push(if chg {
                                        format!("⚡ %{}", pct)
                                    } else {
                                        format!("Pil %{}", pct)
                                    });
                                }
                            }
                            if let Some(sig) = &cp.signal {
                                meta_parts.push(format!(
                                    "{} {}",
                                    sig.network_type,
                                    signal_bars_str(sig.strength)
                                ));
                            }
                            ui.label(
                                RichText::new(meta_parts.join(" · "))
                                    .size(11.0)
                                    .color(t.muted_text()),
                            );
                        });
                    ui.add_space(4.0);
                }
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            // 2. Kablosuz Telefon Hafızası (SFTP)
            ui.label(
                RichText::new("📁 Kablosuz Telefon Hafızası (SFTP)")
                    .color(t.primary_on)
                    .strong()
                    .size(13.5),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Telefonun DCIM/Kamera ve İndirilenler klasörlerini kablosuz disk olarak COSMIC Dosyalar'da açar.",
                )
                .size(11.5)
                .color(t.muted_text()),
            );
            ui.add_space(6.0);

            if cosmic_accent_button(ui, t, "Telefon Hafızasına Göz At").clicked() {
                let _ = self.cmd_tx.send(UiCommand::StartSftpBrowsing);
            }

            let sftp_snap = self
                .selected_peer()
                .and_then(|p| p.sftp.clone().map(|s| (p.peer_id.clone(), s)));
            let mut to_copy: Option<(String, &'static str)> = None;

            if let Some((pid, info)) = sftp_snap {
                ui.add_space(6.0);
                if let Some(err) = &info.error_message {
                    ui.label(
                        RichText::new(format!("SFTP Hatası: {}", err))
                            .size(11.5)
                            .color(t.destructive)
                            .strong(),
                    );
                    let err_low = err.to_lowercase();
                    if err_low.contains("izin")
                        || err_low.contains("permission")
                        || err_low.contains("erişim")
                        || err_low.contains("access")
                    {
                        ui.add_space(4.0);
                        egui::Frame::none()
                            .fill(t.secondary_base)
                            .stroke(Stroke::new(1.0_f32, t.warning))
                            .rounding(Rounding::same(t.radius_s))
                            .inner_margin(Margin::same(8.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new("Android 11+ (Samsung) Ek Adım:")
                                        .size(11.5)
                                        .color(t.warning)
                                        .strong(),
                                );
                                ui.label(
                                    RichText::new(
                                        "Standart Dosya izni tek başına yetmez. Telefonda KDE Connect → bu PC → ⋮ → Eklenti Ayarları → Dosya sistemi paylaşımı → '+ Konum ekle' diyerek DCIM / Download klasörlerini ekleyip tekrar deneyin.",
                                    )
                                    .size(11.0)
                                    .color(t.primary_on),
                                );
                            });
                    }
                } else {
                    for (idx, folder) in info.folders.iter().enumerate() {
                        egui::Frame::none()
                            .fill(t.secondary_base)
                            .rounding(Rounding::same(t.radius_s))
                            .inner_margin(Margin::same(8.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(&folder.name)
                                        .color(t.primary_on)
                                        .strong()
                                        .size(12.5),
                                );
                                ui.label(
                                    RichText::new(&folder.remote_path)
                                        .monospace()
                                        .size(10.5)
                                        .color(t.muted_text()),
                                );
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    if cosmic_accent_button(ui, t, "Dosyalarda Aç").clicked() {
                                        let _ = self.cmd_tx.send(UiCommand::OpenSftpFolder {
                                            peer_id: pid.clone(),
                                            folder_index: idx,
                                        });
                                    }
                                    if cosmic_std_button(ui, t, "Adresi Kopyala").clicked() {
                                        to_copy = Some((folder.uri.clone(), "SFTP adresi"));
                                    }
                                });
                            });
                        ui.add_space(4.0);
                    }
                    ui.horizontal_wrapped(|ui| {
                        if !info.password.is_empty()
                            && cosmic_std_button(ui, t, "SFTP Şifresini Kopyala").clicked()
                        {
                            to_copy = Some((info.password.clone(), "SFTP şifresi"));
                        }
                        if info.local_mount.is_some()
                            && cosmic_danger_button(ui, t, "Bağlantıyı Ayır").clicked()
                        {
                            let _ = self.cmd_tx.send(UiCommand::UnmountSftp { peer_id: pid });
                        }
                    });
                }
            }

            if let Some((txt, lbl)) = to_copy {
                self.copy_text_with_toast(ctx, &txt, lbl);
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            // 3. Kablosuz Touchpad, Klavye & Sunum Kumandası
            ui.label(
                RichText::new("🖱 Touchpad, Klavye & Sunum Kumandası")
                    .color(t.primary_on)
                    .strong()
                    .size(13.5),
            );
            ui.add_space(4.0);

            let mut cfg_changed = false;
            if ui
                .checkbox(
                    &mut self.config.remote_input_enabled,
                    "Telefondan Fare, Klavye ve Sunum Girişine İzin Ver",
                )
                .changed()
            {
                cfg_changed = true;
            }

            ui.horizontal(|ui| {
                ui.label(RichText::new("Hassasiyet:").size(12.0).color(t.muted_text()));
                if ui
                    .add(
                        egui::Slider::new(&mut self.config.pointer_sensitivity, 0.3..=3.0)
                            .suffix("x"),
                    )
                    .changed()
                {
                    cfg_changed = true;
                }
            });
            if cfg_changed {
                self.persist_config();
            }

            if let Some(sys) = &self.local_sys {
                let status_col = if sys.uinput_ready {
                    t.success
                } else {
                    t.warning
                };
                ui.label(
                    RichText::new(&sys.input_status)
                        .size(11.5)
                        .color(status_col),
                );
                if !sys.uinput_ready {
                    ui.add_space(4.0);
                    if cosmic_accent_button(ui, t, "⚡ /dev/uinput İznini Etkinleştir").clicked()
                    {
                        let _ = self.cmd_tx.send(UiCommand::EnableUinputPermission);
                    }
                }
            }
        });
    }

    fn render_remote_center(&mut self, ui: &mut egui::Ui, t: &CosmicPalette) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Kontrol Merkezi — Medya, Ses & Uzaktan Komutlar")
                        .size(17.5)
                        .color(t.primary_on)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if cosmic_std_button(ui, t, "Durumu Yenile").clicked() {
                        let _ = self.cmd_tx.send(UiCommand::RefreshLocalSystemState);
                        let _ = self.cmd_tx.send(UiCommand::RemoteMediaControl {
                            player: String::new(),
                            action: "Refresh".into(),
                        });
                    }
                });
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(8.0);

            // Kart 0: Telefon Ekranını Yansıtma (scrcpy) & Telefona Bildirim At
            egui::Frame::none()
                .fill(t.secondary_base)
                .stroke(Stroke::new(1.0_f32, t.primary_divider))
                .rounding(Rounding::same(t.radius_m))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("📱 Telefon Ekranını Yansıt (scrcpy) & Bildirim Gönder")
                            .size(15.0)
                            .color(t.primary_on)
                            .strong(),
                    );
                    ui.add_space(6.0);

                    let mut sc_changed = false;
                    ui.horizontal_wrapped(|ui| {
                        if cosmic_accent_button(ui, t, "📱 USB ile Yansıt").clicked() {
                            let _ = self
                                .cmd_tx
                                .send(UiCommand::LaunchScrcpy { wireless: false });
                        }
                        if cosmic_std_button(ui, t, "📶 Kablosuz (Wi-Fi/Tailscale) Yansıt")
                            .clicked()
                        {
                            let _ = self
                                .cmd_tx
                                .send(UiCommand::LaunchScrcpy { wireless: true });
                        }
                        if ui
                            .checkbox(&mut self.config.scrcpy_audio, "Ses Aktar")
                            .changed()
                        {
                            sc_changed = true;
                        }
                        if ui
                            .checkbox(
                                &mut self.config.scrcpy_turn_screen_off,
                                "Telefon Ekranını Kapat",
                            )
                            .changed()
                        {
                            sc_changed = true;
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("Maks. Çözünürlük:")
                                .size(11.5)
                                .color(t.muted_text()),
                        );
                        if ui
                            .add(
                                egui::Slider::new(&mut self.config.scrcpy_max_size, 720..=2160)
                                    .suffix(" px"),
                            )
                            .changed()
                        {
                            sc_changed = true;
                        }
                        ui.add_space(8.0);
                        ui.label(RichText::new("FPS:").size(11.5).color(t.muted_text()));
                        if ui
                            .add(
                                egui::Slider::new(&mut self.config.scrcpy_max_fps, 24..=120)
                                    .suffix(" fps"),
                            )
                            .changed()
                        {
                            sc_changed = true;
                        }
                    });
                    if sc_changed {
                        self.persist_config();
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.phone_notify_input)
                                .hint_text("Telefona anında bildirim mesajı gönder (CLI: --notify \"mesaj\")")
                                .desired_width((ui.available_width() - 125.0).max(160.0)),
                        );
                        let enter =
                            resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if (cosmic_accent_button(ui, t, "🔔 Bildirim At").clicked() || enter)
                            && !self.phone_notify_input.trim().is_empty()
                        {
                            let msg = self.phone_notify_input.trim().to_string();
                            let _ = self.cmd_tx.send(UiCommand::Ping(msg));
                            self.phone_notify_input.clear();
                        }
                    });
                });

            ui.add_space(12.0);

            // Kart 1: PC'den Telefon Medyasını Yönetme
            egui::Frame::none()
                .fill(t.secondary_base)
                .stroke(Stroke::new(1.0_f32, t.primary_divider))
                .rounding(Rounding::same(t.radius_m))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let peer_opt = self.selected_peer().cloned();
                    let header_lbl = match &peer_opt {
                        Some(p) => format!("🎵 Telefon Medya Oynatıcısı ({})", p.peer_name),
                        None => "🎵 Telefon Medya Oynatıcısı".to_string(),
                    };
                    ui.label(
                        RichText::new(header_lbl)
                            .size(15.0)
                            .color(t.primary_on)
                            .strong(),
                    );
                    ui.add_space(6.0);

                    let Some(peer) = peer_opt else {
                        ui.label(
                            RichText::new("Telefon bağlandığında çalan şarkı ve medya kontrolleri burada görünür.")
                                .size(12.5)
                                .color(t.muted_text()),
                        );
                        return;
                    };

                    let rm = &peer.remote_media;
                    if !rm.players.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            for p in &rm.players {
                                let selected = p == &rm.player;
                                if cosmic_nav_pill(ui, t, p, selected).clicked() {
                                    let _ = self.cmd_tx.send(UiCommand::RemoteMediaControl {
                                        player: p.clone(),
                                        action: "SelectPlayer".into(),
                                    });
                                }
                            }
                        });
                        ui.add_space(6.0);
                    }

                    if rm.player.is_empty() && rm.title.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Telefonda şu an aktif medya oynatıcısı bildirilmedi.")
                                    .size(12.5)
                                    .color(t.muted_text()),
                            );
                            if cosmic_std_button(ui, t, "Oynatıcıları Sorgula").clicked() {
                                let _ = self.cmd_tx.send(UiCommand::RemoteMediaControl {
                                    player: String::new(),
                                    action: "Refresh".into(),
                                });
                            }
                        });
                    } else {
                        let track_title = if rm.title.is_empty() {
                            &rm.player
                        } else {
                            &rm.title
                        };
                        ui.label(
                            RichText::new(track_title)
                                .size(15.5)
                                .color(t.accent_base)
                                .strong(),
                        );
                        let sub = match (rm.artist.is_empty(), rm.album.is_empty()) {
                            (false, false) => format!("{} — {}", rm.artist, rm.album),
                            (false, true) => rm.artist.clone(),
                            (true, false) => rm.album.clone(),
                            (true, true) => String::new(),
                        };
                        if !sub.is_empty() {
                            ui.label(RichText::new(sub).size(12.5).color(t.secondary_on));
                        }
                        if rm.length_ms > 0 {
                            let ratio =
                                (rm.pos_ms as f32 / rm.length_ms as f32).clamp(0.0, 1.0);
                            ui.add_space(4.0);
                            ui.add(
                                egui::ProgressBar::new(ratio).text(format!(
                                    "{} / {}",
                                    format_duration_ms(rm.pos_ms),
                                    format_duration_ms(rm.length_ms)
                                )),
                            );
                        }
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if cosmic_std_button(ui, t, "⏮ Önceki").clicked() {
                                let _ = self.cmd_tx.send(UiCommand::RemoteMediaControl {
                                    player: rm.player.clone(),
                                    action: "Previous".into(),
                                });
                            }
                            let pp_lbl = if rm.is_playing {
                                "⏸ Duraklat"
                            } else {
                                "▶ Oynat"
                            };
                            if cosmic_accent_button(ui, t, pp_lbl).clicked() {
                                let _ = self.cmd_tx.send(UiCommand::RemoteMediaControl {
                                    player: rm.player.clone(),
                                    action: "PlayPause".into(),
                                });
                            }
                            if cosmic_std_button(ui, t, "⏭ Sonraki").clicked() {
                                let _ = self.cmd_tx.send(UiCommand::RemoteMediaControl {
                                    player: rm.player.clone(),
                                    action: "Next".into(),
                                });
                            }
                            if cosmic_std_button(ui, t, "⏹ Durdur").clicked() {
                                let _ = self.cmd_tx.send(UiCommand::RemoteMediaControl {
                                    player: rm.player.clone(),
                                    action: "Stop".into(),
                                });
                            }

                            let mut vol = rm.volume.clamp(0, 100);
                            ui.add_space(8.0);
                            ui.label(RichText::new("Ses:").size(12.0).color(t.muted_text()));
                            if ui
                                .add(egui::Slider::new(&mut vol, 0..=100).suffix("%"))
                                .changed()
                            {
                                let _ = self.cmd_tx.send(UiCommand::RemoteMediaVolume {
                                    player: rm.player.clone(),
                                    volume: vol,
                                });
                            }
                        });
                    }
                });

            ui.add_space(12.0);

            // Kart 2: Telefondan PC Medyası & PC Sistem Sesi (PipeWire / MPRIS)
            egui::Frame::none()
                .fill(t.secondary_base)
                .stroke(Stroke::new(1.0_f32, t.primary_divider))
                .rounding(Rounding::same(t.radius_m))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("🔊 Bu Bilgisayarın Sesi ve Medyası (Telefona Açık)")
                            .size(15.0)
                            .color(t.primary_on)
                            .strong(),
                    );
                    ui.add_space(4.0);

                    let mut cfg_changed = false;
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .checkbox(
                                &mut self.config.system_volume_enabled,
                                "PC Sesini Telefondan Ayarla (PipeWire)",
                            )
                            .changed()
                        {
                            cfg_changed = true;
                        }
                        if ui
                            .checkbox(
                                &mut self.config.mpris_expose_enabled,
                                "PC Medyasını Telefondan Yönet (MPRIS)",
                            )
                            .changed()
                        {
                            cfg_changed = true;
                        }
                    });
                    if cfg_changed {
                        self.persist_config();
                    }

                    if let Some(sys) = self.local_sys.clone() {
                        if let Some(np) = &sys.mpris_now_playing {
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                let title = if np.title.is_empty() {
                                    np.player.clone()
                                } else if np.artist.is_empty() {
                                    format!("{}: {}", np.player, np.title)
                                } else {
                                    format!("{}: {} — {}", np.player, np.artist, np.title)
                                };
                                ui.label(
                                    RichText::new(format!("PC Medya: {}", title))
                                        .size(13.0)
                                        .color(t.primary_on)
                                        .strong(),
                                );
                                if cosmic_std_button(ui, t, "⏮").clicked() {
                                    let _ = self.cmd_tx.send(UiCommand::ControlLocalMpris {
                                        player: np.player.clone(),
                                        action: "Previous".into(),
                                    });
                                }
                                if cosmic_accent_button(
                                    ui,
                                    t,
                                    if np.is_playing { "⏸" } else { "▶" },
                                )
                                .clicked()
                                {
                                    let _ = self.cmd_tx.send(UiCommand::ControlLocalMpris {
                                        player: np.player.clone(),
                                        action: "PlayPause".into(),
                                    });
                                }
                                if cosmic_std_button(ui, t, "⏭").clicked() {
                                    let _ = self.cmd_tx.send(UiCommand::ControlLocalMpris {
                                        player: np.player.clone(),
                                        action: "Next".into(),
                                    });
                                }
                            });
                        }

                        if !sys.mpris_players.is_empty() {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(format!(
                                    "Aktif oynatıcılar ({}): {}",
                                    sys.mpris_players.len(),
                                    sys.mpris_players.join(", ")
                                ))
                                .size(11.5)
                                .color(t.muted_text()),
                            );
                        }

                        if !sys.audio_sinks.is_empty() {
                            ui.add_space(8.0);
                            for sink in sys.audio_sinks {
                                ui.horizontal(|ui| {
                                    let prefix = if sink.name.contains("source")
                                        || sink.name.contains("mic")
                                    {
                                        "🎙"
                                    } else if sink.enabled {
                                        "🔊"
                                    } else {
                                        "🔈"
                                    };
                                    ui.label(
                                        RichText::new(format!("{} {}", prefix, sink.description))
                                            .size(12.5)
                                            .color(t.primary_on),
                                    );
                                    let mut pct = sink.percent();
                                    if ui
                                        .add(egui::Slider::new(&mut pct, 0..=100).suffix("%"))
                                        .changed()
                                    {
                                        let scaled = ((pct as f64 / 100.0)
                                            * sink.max_volume as f64)
                                            .round()
                                            as i64;
                                        let _ = self.cmd_tx.send(UiCommand::SetLocalSinkVolume {
                                            name: sink.name.clone(),
                                            volume: Some(scaled),
                                            muted: None,
                                            make_default: false,
                                        });
                                    }
                                    let mute_lbl = if sink.muted { "Sesi Aç" } else { "Sessiz" };
                                    if cosmic_std_button(ui, t, mute_lbl).clicked() {
                                        let _ = self.cmd_tx.send(UiCommand::SetLocalSinkVolume {
                                            name: sink.name.clone(),
                                            volume: None,
                                            muted: Some(!sink.muted),
                                            make_default: false,
                                        });
                                    }
                                });
                                ui.add_space(3.0);
                            }
                        }
                    }
                });

            ui.add_space(12.0);

            // Kart 3: Telefondan PC Komutları Çalıştırma (kdeconnect.runcommand)
            egui::Frame::none()
                .fill(t.secondary_base)
                .stroke(Stroke::new(1.0_f32, t.primary_divider))
                .rounding(Rounding::same(t.radius_m))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("⚡ Telefondan Çalıştırılabilir Komutlar (RunCommand)")
                                .size(15.0)
                                .color(t.primary_on)
                                .strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if cosmic_std_button(ui, t, "Varsayılanları Ekle").clicked() {
                                for def in default_remote_commands() {
                                    if !self.config.remote_commands.iter().any(|c| c.id == def.id)
                                    {
                                        self.config.remote_commands.push(def);
                                    }
                                }
                                self.persist_config();
                            }
                        });
                    });
                    ui.add_space(4.0);

                    if ui
                        .checkbox(
                            &mut self.config.remote_commands_enabled,
                            "Eşleşmiş telefonların aşağıdaki komutları çalıştırmasına izin ver",
                        )
                        .changed()
                    {
                        self.persist_config();
                    }

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_cmd_name)
                                .hint_text("Komut Adı (ör. Ekranı Kapat)")
                                .desired_width(175.0),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_cmd_exec)
                                .hint_text("Kabuk komutu (ör. systemctl poweroff)")
                                .desired_width((ui.available_width() - 78.0).max(120.0)),
                        );
                        if cosmic_accent_button(ui, t, "+ Ekle").clicked()
                            && !self.new_cmd_name.trim().is_empty()
                            && !self.new_cmd_exec.trim().is_empty()
                        {
                            self.config.remote_commands.push(RemoteCommandEntry {
                                id: format!(
                                    "cmd_{}",
                                    Uuid::new_v4().to_string().replace('-', "")
                                ),
                                name: self.new_cmd_name.trim().to_string(),
                                command: self.new_cmd_exec.trim().to_string(),
                            });
                            self.new_cmd_name.clear();
                            self.new_cmd_exec.clear();
                            self.persist_config();
                        }
                    });

                    ui.add_space(8.0);
                    let mut remove_idx: Option<usize> = None;
                    for (idx, cmd) in self.config.remote_commands.iter().enumerate() {
                        egui::Frame::none()
                            .fill(t.primary_base)
                            .rounding(Rounding::same(t.radius_s))
                            .inner_margin(Margin::symmetric(10.0, 7.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(&cmd.name)
                                                .color(t.primary_on)
                                                .strong()
                                                .size(13.0),
                                        );
                                        ui.label(
                                            RichText::new(&cmd.command)
                                                .monospace()
                                                .size(11.0)
                                                .color(t.muted_text()),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if cosmic_danger_button(ui, t, "Sil").clicked() {
                                                remove_idx = Some(idx);
                                            }
                                            if cosmic_std_button(ui, t, "▶ Dene").clicked() {
                                                let _ = self.cmd_tx.send(
                                                    UiCommand::RunLocalCommand(cmd.command.clone()),
                                                );
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(4.0);
                    }
                    if let Some(i) = remove_idx {
                        self.config.remote_commands.remove(i);
                        self.persist_config();
                    }
                });
        });
    }

    fn render_settings_center(&mut self, ui: &mut egui::Ui, t: &CosmicPalette) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Otomasyonlar & Sistem Sağlığı")
                        .size(17.5)
                        .color(t.primary_on)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if cosmic_std_button(ui, t, "🔄 Sağlığı Yeniden Tara").clicked() {
                        self.health_checks = diagnostics::run_health_checks();
                    }
                });
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(8.0);

            // Kart 1: Akıllı Otomasyonlar
            egui::Frame::none()
                .fill(t.secondary_base)
                .stroke(Stroke::new(1.0_f32, t.primary_divider))
                .rounding(Rounding::same(t.radius_m))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("⚡ Akıllı Otomasyonlar")
                            .size(15.0)
                            .color(t.primary_on)
                            .strong(),
                    );
                    ui.add_space(6.0);

                    let mut cfg_changed = false;

                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .checkbox(
                                &mut self.config.high_battery_alert,
                                "Hedef Şarj Uyarısı (Şarjdan çıkar bildirimi)",
                            )
                            .changed()
                        {
                            cfg_changed = true;
                        }
                        if self.config.high_battery_alert {
                            ui.add_space(6.0);
                            if ui
                                .add(
                                    egui::Slider::new(
                                        &mut self.config.high_battery_threshold,
                                        80..=100,
                                    )
                                    .suffix("%"),
                                )
                                .changed()
                            {
                                cfg_changed = true;
                            }
                        }
                    });

                    if ui
                        .checkbox(
                            &mut self.config.mute_system_on_call,
                            "Gelen Aramada PC Sistem Sesini Geçici Sustur (Arama bitince geri aç)",
                        )
                        .changed()
                    {
                        cfg_changed = true;
                    }

                    if ui
                        .checkbox(
                            &mut self.config.auto_mount_sftp_on_connect,
                            "Telefon Bağlanınca Kablosuz Hafızayı (SFTP) Otomatik Bağla",
                        )
                        .changed()
                    {
                        cfg_changed = true;
                    }

                    if ui
                        .checkbox(
                            &mut self.config.auto_open_received_photos,
                            "Telefon Kamerasından Gelen Fotoğrafı Otomatik Aç",
                        )
                        .changed()
                    {
                        cfg_changed = true;
                    }

                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .checkbox(
                                &mut self.config.auto_lock_on_disconnect,
                                "Telefon Uzaklaşınca PC'yi Otomatik Kilitle",
                            )
                            .changed()
                        {
                            cfg_changed = true;
                        }
                        if ui
                            .checkbox(
                                &mut self.config.auto_pause_on_disconnect,
                                "Uzaklaşınca Medyayı Duraklat",
                            )
                            .changed()
                        {
                            cfg_changed = true;
                        }
                    });

                    if self.config.auto_lock_on_disconnect || self.config.auto_pause_on_disconnect {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Bekleme süresi (sn):")
                                    .size(12.0)
                                    .color(t.muted_text()),
                            );
                            let mut secs = self.config.disconnect_grace_secs as u32;
                            if ui
                                .add(egui::Slider::new(&mut secs, 5..=120).suffix(" sn"))
                                .changed()
                            {
                                self.config.disconnect_grace_secs = secs as u64;
                                cfg_changed = true;
                            }
                        });
                    }

                    if cfg_changed {
                        self.persist_config();
                    }
                });

            ui.add_space(12.0);

            // Kart 2: Sistem Sağlığı & Tanılama
            egui::Frame::none()
                .fill(t.secondary_base)
                .stroke(Stroke::new(1.0_f32, t.primary_divider))
                .rounding(Rounding::same(t.radius_m))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let ok_cnt = self
                        .health_checks
                        .iter()
                        .filter(|c| c.status == DiagStatus::Ok)
                        .count();
                    ui.label(
                        RichText::new(format!(
                            "🩺 Sistem Sağlığı & Tanılama ({}/{})",
                            ok_cnt,
                            self.health_checks.len()
                        ))
                        .size(15.0)
                        .color(t.primary_on)
                        .strong(),
                    );
                    ui.add_space(6.0);

                    let mut copy_cmd: Option<String> = None;
                    let mut fix_uinput = false;
                    let mut fix_ufw = false;

                    for item in &self.health_checks {
                        let (badge, color) = match item.status {
                            DiagStatus::Ok => ("● HAZIR", t.success),
                            DiagStatus::Warn => ("▲ ÖNERİLEN", t.warning),
                            DiagStatus::Fail => ("✖ EKSİK", t.destructive),
                        };
                        egui::Frame::none()
                            .fill(t.primary_base)
                            .rounding(Rounding::same(t.radius_s))
                            .inner_margin(Margin::symmetric(10.0, 7.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(badge)
                                                    .size(11.0)
                                                    .color(color)
                                                    .strong(),
                                            );
                                            ui.label(
                                                RichText::new(&item.title)
                                                    .size(13.0)
                                                    .color(t.primary_on)
                                                    .strong(),
                                            );
                                        });
                                        ui.label(
                                            RichText::new(&item.detail)
                                                .size(11.5)
                                                .color(t.muted_text()),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| match &item.fix_action {
                                            DiagFixAction::None => {}
                                            DiagFixAction::InstallUinputRule => {
                                                if cosmic_accent_button(ui, t, "Yetki Ver")
                                                    .clicked()
                                                {
                                                    fix_uinput = true;
                                                }
                                            }
                                            DiagFixAction::OpenUfwPorts => {
                                                if cosmic_accent_button(ui, t, "Portları Aç")
                                                    .clicked()
                                                {
                                                    fix_ufw = true;
                                                }
                                            }
                                            DiagFixAction::CopyInstallCmd(cmd) => {
                                                if cosmic_std_button(ui, t, "Komutu Kopyala")
                                                    .on_hover_text(&item.fix_hint)
                                                    .clicked()
                                                {
                                                    copy_cmd = Some(cmd.clone());
                                                }
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(4.0);
                    }

                    if fix_uinput {
                        let _ = self.cmd_tx.send(UiCommand::EnableUinputPermission);
                    }
                    if fix_ufw {
                        let _ = self.cmd_tx.send(UiCommand::OpenUfwPorts);
                    }
                    if let Some(cmd) = copy_cmd {
                        let _ = self.cmd_tx.send(UiCommand::CopyLocal(cmd));
                        self.copied_toast = Some((
                            "Kurulum komutu panoya kopyalandı".into(),
                            packet::now_ms(),
                        ));
                    }
                });

            ui.add_space(12.0);

            // Kart 3: COSMIC Global Kısayollar & Sağ Tık CLI Komutları
            egui::Frame::none()
                .fill(t.secondary_base)
                .stroke(Stroke::new(1.0_f32, t.primary_divider))
                .rounding(Rounding::same(t.radius_m))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("⌨ COSMIC Global Kısayollar & CLI (Tek Örnek IPC)")
                            .size(15.0)
                            .color(t.primary_on)
                            .strong(),
                    );
                    ui.label(
                        RichText::new(
                            "COSMIC Ayarlar → Klavye → Özel Kısayollar bölümüne aşağıdaki komutları ekleyebilirsin:",
                        )
                        .size(11.5)
                        .color(t.muted_text()),
                    );
                    ui.add_space(6.0);

                    let shortcuts = [
                        ("Panoyu Telefona Gönder", "kdeconnect-rs --send-clipboard"),
                        ("Telefonu Çaldır", "kdeconnect-rs --ring"),
                        ("Telefona Bildirim At", "kdeconnect-rs --notify \"İşlem bitti!\""),
                        ("Ekran Görüntüsü → Telefon", "kdeconnect-rs --screenshot-region"),
                        ("Telefon Kamerasıyla Fotoğraf Çek", "kdeconnect-rs --take-photo"),
                        ("Telefon Ekranını Yansıt (USB)", "kdeconnect-rs --mirror"),
                        ("Telefon Ekranını Yansıt (Wi-Fi)", "kdeconnect-rs --mirror-wireless"),
                    ];
                    for (label, cmd) in shortcuts {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(label).size(12.0).color(t.primary_on));
                            ui.label(
                                RichText::new(cmd)
                                    .monospace()
                                    .size(11.5)
                                    .color(t.accent_base),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if cosmic_std_button(ui, t, "Kopyala").clicked() {
                                        let _ = self
                                            .cmd_tx
                                            .send(UiCommand::CopyLocal(cmd.to_string()));
                                        self.copied_toast = Some((
                                            "Kısayol komutu kopyalandı".into(),
                                            packet::now_ms(),
                                        ));
                                    }
                                },
                            );
                        });
                    }
                });

            ui.add_space(12.0);

            // Kart 4: Hızlı SMS & Meşgulüm Yanıt Şablonları
            egui::Frame::none()
                .fill(t.secondary_base)
                .stroke(Stroke::new(1.0_f32, t.primary_divider))
                .rounding(Rounding::same(t.radius_m))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("💬 Hızlı SMS & Gelen Arama Meşgul Şablonları")
                                .size(15.0)
                                .color(t.primary_on)
                                .strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if cosmic_std_button(ui, t, "Varsayılanlar").clicked() {
                                self.config.quick_replies = default_quick_replies();
                                self.persist_config();
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_quick_reply_input)
                                .hint_text("Yeni hızlı yanıt şablonu ekle...")
                                .desired_width((ui.available_width() - 74.0).max(160.0)),
                        );
                        if cosmic_accent_button(ui, t, "Ekle").clicked()
                            && !self.new_quick_reply_input.trim().is_empty()
                        {
                            self.config
                                .quick_replies
                                .push(self.new_quick_reply_input.trim().to_string());
                            self.new_quick_reply_input.clear();
                            self.persist_config();
                        }
                    });
                    ui.add_space(6.0);
                    let mut del_qr: Option<usize> = None;
                    for (idx, tmpl) in self.config.quick_replies.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(tmpl).size(12.5).color(t.primary_on));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if cosmic_danger_button(ui, t, "Sil").clicked() {
                                        del_qr = Some(idx);
                                    }
                                },
                            );
                        });
                    }
                    if let Some(i) = del_qr {
                        self.config.quick_replies.remove(i);
                        self.persist_config();
                    }
                });

            ui.add_space(12.0);

            // Kart 5: Ayar & Uzaktan Komut Yedekleme (JSON)
            egui::Frame::none()
                .fill(t.secondary_base)
                .stroke(Stroke::new(1.0_f32, t.primary_divider))
                .rounding(Rounding::same(t.radius_m))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("💾 Ayar & Komut Yedekleme (JSON Dışa / İçe Aktar)")
                            .size(15.0)
                            .color(t.primary_on)
                            .strong(),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.backup_path_input)
                            .hint_text("/home/.../kdeconnect-cosmic-yedek.json")
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if cosmic_accent_button(ui, t, "⬇ Yedeği Dışa Aktar").clicked() {
                            let dest = PathBuf::from(self.backup_path_input.trim());
                            match self.config.export_backup(&dest) {
                                Ok(p) => {
                                    let msg = format!("Ayarlar yedeklendi: {}", p.display());
                                    self.logs.push(msg.clone());
                                    self.copied_toast = Some((msg, packet::now_ms()));
                                }
                                Err(e) => {
                                    self.logs.push(format!("Yedekleme hatası: {}", e));
                                }
                            }
                        }
                        if cosmic_std_button(ui, t, "⬆ Yedekten Geri Yükle").clicked() {
                            let src = PathBuf::from(self.backup_path_input.trim());
                            match AppConfig::import_backup(&src) {
                                Ok(loaded) => {
                                    self.config = loaded;
                                    self.persist_config();
                                    let msg = "Ayarlar ve komutlar yedekten geri yüklendi."
                                        .to_string();
                                    self.logs.push(msg.clone());
                                    self.copied_toast = Some((msg, packet::now_ms()));
                                }
                                Err(e) => {
                                    self.logs.push(format!("Geri yükleme hatası: {}", e));
                                }
                            }
                        }
                    });
                });
        });
    }

    fn render_share_center(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, t: &CosmicPalette) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Paylaşım Merkezi — Telefon Galerisi & Misafir QR Paylaşımı")
                        .size(17.5)
                        .color(t.primary_on)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let lbl = if self.gallery_loading {
                        "Taranıyor..."
                    } else {
                        "🔄 Galeriyi Yenile"
                    };
                    if cosmic_accent_button(ui, t, lbl).clicked() && !self.gallery_loading {
                        self.gallery_loading = true;
                        self.gallery_error = None;
                        let _ = self.cmd_tx.send(UiCommand::RefreshGallery);
                    }
                });
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(8.0);

            // Kart 1: Misafir Cihaza QR ile Anında Dosya Paylaş (AirDrop / LocalSend tarzı)
            egui::Frame::none()
                .fill(t.secondary_base)
                .stroke(Stroke::new(1.0_f32, t.primary_divider))
                .rounding(Rounding::same(t.radius_m))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("📡 Misafir Cihaza QR ile Dosya Paylaş (Uygulamasız)")
                            .size(15.0)
                            .color(t.primary_on)
                            .strong(),
                    );
                    ui.label(
                        RichText::new(
                            "KDE Connect kurulu olmayan iPhone/Android cihazlara aynı Wi-Fi'da dosya veya klasör (otomatik ZIP) paylaşmak için tek seferlik güvenli yerel link & QR üretir.",
                        )
                        .size(11.5)
                        .color(t.muted_text()),
                    );
                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.guest_drop_path_input)
                                .hint_text("Paylaşılacak dosya veya klasör yolu (/home/...)")
                                .desired_width((ui.available_width() - 165.0).max(160.0)),
                        );
                        if cosmic_accent_button(ui, t, "QR Paylaşım Aç").clicked()
                            && !self.guest_drop_path_input.trim().is_empty()
                        {
                            let p = PathBuf::from(self.guest_drop_path_input.trim());
                            let _ = self.cmd_tx.send(UiCommand::StartGuestDrop(p));
                        }
                        if self.guest_drop.is_some()
                            && cosmic_danger_button(ui, t, "Durdur").clicked()
                        {
                            let _ = self.cmd_tx.send(UiCommand::StopGuestDrop);
                        }
                    });

                    // Son transfer edilen dosya varsa tek tıkla doldur
                    if let Some(last_file) = self
                        .transfers
                        .iter()
                        .find(|tr| !tr.is_url && PathBuf::from(&tr.path_or_url).exists())
                    {
                        ui.add_space(4.0);
                        let last_path = last_file.path_or_url.clone();
                        let last_name = last_file.name.clone();
                        if cosmic_std_button(
                            ui,
                            t,
                            &format!("⚡ Son Dosyayı QR ile Paylaş: {}", last_name),
                        )
                        .clicked()
                        {
                            self.guest_drop_path_input = last_path.clone();
                            let _ = self
                                .cmd_tx
                                .send(UiCommand::StartGuestDrop(PathBuf::from(last_path)));
                        }
                    }

                    if let Some(drop_info) = self.guest_drop.clone() {
                        ui.add_space(10.0);
                        egui::Frame::none()
                            .fill(t.primary_base)
                            .stroke(Stroke::new(1.5_f32, t.accent_base))
                            .rounding(Rounding::same(t.radius_s))
                            .inner_margin(Margin::same(12.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    qr::draw_qr(ui, &drop_info.url, 148.0, t.accent_base);
                                    ui.add_space(12.0);
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(format!("📦 {}", drop_info.filename))
                                                .size(14.5)
                                                .color(t.primary_on)
                                                .strong(),
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "Boyut: {:.2} MB · Port: {} · İndirme sayısı: {}",
                                                drop_info.size_bytes as f64 / (1024.0 * 1024.0),
                                                drop_info.port,
                                                drop_info.downloads
                                            ))
                                            .size(12.0)
                                            .color(t.success),
                                        );
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(&drop_info.url)
                                                .monospace()
                                                .size(11.5)
                                                .color(t.accent_base),
                                        );
                                        ui.add_space(6.0);
                                        ui.horizontal(|ui| {
                                            if cosmic_std_button(ui, t, "Linki Kopyala").clicked() {
                                                let _ = self.cmd_tx.send(UiCommand::CopyLocal(
                                                    drop_info.url.clone(),
                                                ));
                                                self.copied_toast = Some((
                                                    "Misafir linki kopyalandı".into(),
                                                    packet::now_ms(),
                                                ));
                                            }
                                            if cosmic_danger_button(ui, t, "Paylaşımı Kapat")
                                                .clicked()
                                            {
                                                let _ = self.cmd_tx.send(UiCommand::StopGuestDrop);
                                            }
                                        });
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(
                                                "Misafir telefon kamerasıyla QR'ı okutup doğrudan indirebilir (15 dk sonra otomatik kapanır).",
                                            )
                                            .size(10.5)
                                            .color(t.muted_text()),
                                        );
                                    });
                                });
                            });
                    }
                });

            ui.add_space(12.0);

            // Kart 2: Telefon Fotoğraf Galerisi (Son Fotoğraflar Önizleme Izgarası)
            egui::Frame::none()
                .fill(t.secondary_base)
                .stroke(Stroke::new(1.0_f32, t.primary_divider))
                .rounding(Rounding::same(t.radius_m))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "🖼 Telefon Fotoğraf Galerisi ({} fotoğraf)",
                                self.gallery_photos.len()
                            ))
                            .size(15.0)
                            .color(t.primary_on)
                            .strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if cosmic_std_button(ui, t, "📁 SFTP Bağla").clicked() {
                                let _ = self.cmd_tx.send(UiCommand::StartSftpBrowsing);
                            }
                        });
                    });
                    ui.add_space(6.0);

                    if let Some(err) = &self.gallery_error {
                        ui.label(RichText::new(err).size(12.0).color(t.warning));
                        ui.add_space(6.0);
                    }

                    if self.gallery_photos.is_empty() && !self.gallery_loading {
                        ui.label(
                            RichText::new(
                                "Telefonun Kamera & Ekran Görüntülerini burada görmek için 'Galeriyi Yenile' butonuna basın (SFTP / sshfs üzerinden son 36 fotoğraf taranır).",
                            )
                            .size(12.0)
                            .color(t.muted_text()),
                        );
                        return;
                    }

                    // Önizleme dokularını tembel yükle
                    for photo in &self.gallery_photos {
                        if !self.gallery_textures.contains_key(&photo.path) {
                            if let Some(ref th) = photo.thumb {
                                if th.width > 0
                                    && th.height > 0
                                    && th.pixels.len() == th.width * th.height * 4
                                {
                                    let img = egui::ColorImage::from_rgba_unmultiplied(
                                        [th.width, th.height],
                                        &th.pixels,
                                    );
                                    let tex = ctx.load_texture(
                                        format!("gal_{}", photo.path.display()),
                                        img,
                                        egui::TextureOptions::LINEAR,
                                    );
                                    self.gallery_textures.insert(photo.path.clone(), tex);
                                }
                            }
                        }
                    }

                    let avail_w = ui.available_width().max(220.0);
                    let card_w = 186.0_f32;
                    let cols = ((avail_w / (card_w + 10.0)).floor() as usize).max(1);

                    let mut open_path: Option<String> = None;
                    let mut dl_path: Option<PathBuf> = None;
                    let mut copy_img_path: Option<PathBuf> = None;

                    for chunk in self.gallery_photos.chunks(cols) {
                        ui.horizontal_top(|ui| {
                            for photo in chunk {
                                egui::Frame::none()
                                    .fill(t.primary_base)
                                    .stroke(Stroke::new(1.0_f32, t.primary_divider))
                                    .rounding(Rounding::same(t.radius_s))
                                    .inner_margin(Margin::same(8.0))
                                    .show(ui, |ui| {
                                        ui.set_width(card_w - 16.0);
                                        if let Some(tex) = self.gallery_textures.get(&photo.path) {
                                            let sz = tex.size_vec2();
                                            let scale = (156.0 / sz.x.max(1.0))
                                                .min(118.0 / sz.y.max(1.0));
                                            ui.vertical_centered(|ui| {
                                                ui.image((tex.id(), sz * scale));
                                            });
                                        } else {
                                            ui.vertical_centered(|ui| {
                                                ui.add_space(34.0);
                                                ui.label(
                                                    RichText::new("🖼")
                                                        .size(28.0)
                                                        .color(t.muted_text()),
                                                );
                                                ui.add_space(34.0);
                                            });
                                        }
                                        ui.add_space(4.0);
                                        let short_name: String =
                                            photo.name.chars().take(20).collect();
                                        ui.label(
                                            RichText::new(short_name)
                                                .size(11.5)
                                                .color(t.primary_on)
                                                .strong(),
                                        )
                                        .on_hover_text(&photo.name);
                                        ui.label(
                                            RichText::new(format!(
                                                "{} · {:.1} MB",
                                                photo.folder_label,
                                                photo.size_bytes as f64 / (1024.0 * 1024.0)
                                            ))
                                            .size(10.0)
                                            .color(t.muted_text()),
                                        );
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            if cosmic_std_button(ui, t, "Aç").clicked() {
                                                open_path = Some(
                                                    photo.path.to_string_lossy().into_owned(),
                                                );
                                            }
                                            if cosmic_accent_button(ui, t, "İndir").clicked() {
                                                dl_path = Some(photo.path.clone());
                                            }
                                            if cosmic_std_button(ui, t, "📋")
                                                .on_hover_text("Görseli PC panosuna kopyala")
                                                .clicked()
                                            {
                                                copy_img_path = Some(photo.path.clone());
                                            }
                                        });
                                    });
                                ui.add_space(6.0);
                            }
                        });
                        ui.add_space(6.0);
                    }

                    if let Some(p) = open_path {
                        match media::open_external(&p) {
                            Ok(()) => self.show_toast("Fotoğraf açılıyor..."),
                            Err(e) => {
                                self.show_toast(format!("Açılamadı: {}", e));
                                self.logs.push(format!("Fotoğraf açma hatası: {}", e));
                            }
                        }
                    }
                    if let Some(p) = dl_path {
                        let _ = self.cmd_tx.send(UiCommand::DownloadGalleryPhoto(p));
                        self.show_toast("Fotoğraf indiriliyor...");
                    }
                    if let Some(p) = copy_img_path {
                        let _ = self.cmd_tx.send(UiCommand::CopyGalleryPhoto(p));
                        self.show_toast("Görsel panoya kopyalanıyor...");
                    }
                });
        });
    }
}

fn lerp_color_rgba(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 * inv + b.r() as f32 * t).round() as u8,
        (a.g() as f32 * inv + b.g() as f32 * t).round() as u8,
        (a.b() as f32 * inv + b.b() as f32 * t).round() as u8,
        (a.a() as f32 * inv + b.a() as f32 * t).round() as u8,
    )
}

#[allow(clippy::too_many_arguments)]
fn cosmic_animated_button(
    ui: &mut egui::Ui,
    t: &CosmicPalette,
    label: &str,
    base_fill: Color32,
    hover_fill: Color32,
    active_fill: Color32,
    text_color: Color32,
    base_stroke: Stroke,
    hover_stroke: Stroke,
    ripple_color: Color32,
    strong: bool,
    font_size: Option<f32>,
) -> egui::Response {
    let mut rt = RichText::new(label).color(text_color);
    if strong {
        rt = rt.strong();
    }
    if let Some(sz) = font_size {
        rt = rt.size(sz);
    }

    let padding = ui.spacing().button_padding;
    let galley = egui::WidgetText::from(rt).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    let desired_size = Vec2::new(
        (galley.size().x + padding.x * 2.0).max(28.0),
        (galley.size().y + padding.y * 2.0).max(ui.spacing().interact_size.y),
    );

    let (rect, resp) = ui.allocate_exact_size(desired_size, egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let now = ui.ctx().input(|i| i.time);
    let click_mem_id = resp.id.with("cosmic_click_ts");
    let click_pos_id = resp.id.with("cosmic_click_pos");
    if resp.clicked() {
        ui.ctx().data_mut(|d| {
            d.insert_temp::<f64>(click_mem_id, now);
            let pos = resp
                .interact_pointer_pos()
                .unwrap_or_else(|| rect.center());
            d.insert_temp::<egui::Pos2>(click_pos_id, pos);
        });
    }

    let hover_t = ui.ctx().animate_bool_with_time(
        resp.id.with("cosmic_hover"),
        resp.hovered() || resp.has_focus(),
        0.12,
    );
    let press_t = ui.ctx().animate_bool_with_time(
        resp.id.with("cosmic_press"),
        resp.is_pointer_button_down_on(),
        0.08,
    );

    let click_ts: Option<f64> = ui.ctx().data(|d| d.get_temp(click_mem_id));
    let ripple_progress = click_ts.and_then(|ts| {
        let elapsed = (now - ts) as f32;
        if (0.0..0.28).contains(&elapsed) {
            ui.ctx().request_repaint();
            Some(elapsed / 0.28)
        } else {
            None
        }
    });

    if ui.is_rect_visible(rect) {
        let mut fill = lerp_color_rgba(base_fill, hover_fill, hover_t);
        if press_t > 0.001 {
            fill = lerp_color_rgba(fill, active_fill, press_t);
        }
        if let Some(p) = ripple_progress {
            let flash = (1.0 - p).powi(2) * 0.30;
            fill = lerp_color_rgba(fill, Color32::WHITE, flash);
        }

        let focus_t = hover_t.max(press_t);
        let stroke_color = lerp_color_rgba(base_stroke.color, hover_stroke.color, focus_t);
        let stroke_w = base_stroke.width + (hover_stroke.width - base_stroke.width) * focus_t;
        let stroke = if stroke_w > 0.05 && stroke_color.a() > 0 {
            Stroke::new(stroke_w, stroke_color)
        } else {
            Stroke::NONE
        };

        // Basılı tutarken dokunsal içeri çökme (0.8px küçülme + 1.2px aşağı kayma)
        let shrink = press_t * 0.8;
        let y_shift = press_t * 1.2;
        let draw_rect = rect.shrink(shrink).translate(Vec2::new(0.0, y_shift));
        let rounding = Rounding::same(t.radius_s);

        let painter = ui.painter();
        painter.rect(draw_rect, rounding, fill, stroke);

        // Tıklama anında buton içinde genişleyen dalga + dış halka parlaması
        if let Some(p) = ripple_progress {
            let ease = 1.0 - (1.0 - p).powi(3);
            let alpha = ((1.0 - p) * 105.0).round() as u8;
            let origin = ui
                .ctx()
                .data(|d| d.get_temp::<egui::Pos2>(click_pos_id))
                .unwrap_or_else(|| draw_rect.center());
            let max_r = draw_rect.width().max(draw_rect.height()) * 0.75;
            let clipped = painter.with_clip_rect(draw_rect);
            clipped.circle_filled(
                origin,
                max_r * ease,
                Color32::from_rgba_unmultiplied(
                    ripple_color.r(),
                    ripple_color.g(),
                    ripple_color.b(),
                    alpha,
                ),
            );
            let ring_alpha = ((1.0 - p) * 170.0).round() as u8;
            let ring_rect = draw_rect.expand(p * 3.5);
            painter.rect_stroke(
                ring_rect,
                Rounding::same(t.radius_s + p * 2.0),
                Stroke::new(
                    1.6 * (1.0 - p * 0.45),
                    Color32::from_rgba_unmultiplied(
                        ripple_color.r(),
                        ripple_color.g(),
                        ripple_color.b(),
                        ring_alpha,
                    ),
                ),
            );
        }

        let text_pos = egui::pos2(
            draw_rect.center().x - galley.size().x * 0.5,
            draw_rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, text_color);
    }

    resp
}

fn cosmic_accent_button(ui: &mut egui::Ui, t: &CosmicPalette, label: &str) -> egui::Response {
    cosmic_animated_button(
        ui,
        t,
        label,
        t.accent_base,
        blend(t.accent_base, Color32::WHITE, 0.16),
        blend(t.accent_base, Color32::BLACK, 0.20),
        t.accent_on,
        Stroke::NONE,
        Stroke::new(1.2_f32, blend(t.accent_base, Color32::WHITE, 0.45)),
        Color32::WHITE,
        true,
        None,
    )
}

fn cosmic_std_button(ui: &mut egui::Ui, t: &CosmicPalette, label: &str) -> egui::Response {
    cosmic_animated_button(
        ui,
        t,
        label,
        t.button_base,
        blend(t.button_base, t.accent_base, 0.22),
        blend(t.button_base, t.accent_base, 0.40),
        t.button_on,
        Stroke::new(1.0_f32, t.primary_divider),
        Stroke::new(1.3_f32, t.accent_base),
        t.accent_base,
        false,
        None,
    )
}

fn cosmic_danger_button(ui: &mut egui::Ui, t: &CosmicPalette, label: &str) -> egui::Response {
    cosmic_animated_button(
        ui,
        t,
        label,
        t.button_base,
        blend(t.button_base, t.destructive, 0.24),
        blend(t.button_base, t.destructive, 0.42),
        t.destructive,
        Stroke::new(1.0_f32, t.destructive),
        Stroke::new(1.5_f32, blend(t.destructive, Color32::WHITE, 0.25)),
        t.destructive,
        true,
        None,
    )
}

fn cosmic_nav_pill(
    ui: &mut egui::Ui,
    t: &CosmicPalette,
    label: &str,
    selected: bool,
) -> egui::Response {
    if selected {
        cosmic_animated_button(
            ui,
            t,
            label,
            t.accent_base,
            blend(t.accent_base, Color32::WHITE, 0.12),
            blend(t.accent_base, Color32::BLACK, 0.16),
            t.accent_on,
            Stroke::NONE,
            Stroke::new(1.0_f32, blend(t.accent_base, Color32::WHITE, 0.35)),
            Color32::WHITE,
            true,
            Some(12.0),
        )
    } else {
        let hover = Color32::from_rgba_unmultiplied(
            t.accent_base.r(),
            t.accent_base.g(),
            t.accent_base.b(),
            42,
        );
        let active = Color32::from_rgba_unmultiplied(
            t.accent_base.r(),
            t.accent_base.g(),
            t.accent_base.b(),
            78,
        );
        cosmic_animated_button(
            ui,
            t,
            label,
            Color32::TRANSPARENT,
            hover,
            active,
            t.primary_on,
            Stroke::NONE,
            Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(
                    t.accent_base.r(),
                    t.accent_base.g(),
                    t.accent_base.b(),
                    140,
                ),
            ),
            t.accent_base,
            true,
            Some(12.0),
        )
    }
}

fn status_chip(ui: &mut egui::Ui, t: &CosmicPalette, text: &str, dot: Color32) {
    egui::Frame::none()
        .fill(t.secondary_base)
        .stroke(Stroke::new(1.0_f32, t.primary_divider))
        .rounding(Rounding::same(t.radius_l))
        .inner_margin(Margin::symmetric(10.0, 4.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.0, dot);
                ui.label(RichText::new(text).size(12.5).color(t.secondary_on).strong());
            });
        });
}

impl eframe::App for KdeConnectApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Q)) {
            self.flags.allow_quit.store(true, Ordering::SeqCst);
            self.handoff_to_daemon.store(false, Ordering::SeqCst);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        if ctx.input(|i| i.viewport().close_requested())
            && self.config.minimize_to_tray
            && !self.flags.allow_quit.load(Ordering::SeqCst)
        {
            let active_transfer = self
                .transfers
                .iter()
                .any(|tr| tr.state == TransferState::InProgress);
            let now = packet::now_ms();
            if active_transfer && (now - self.transfer_close_warn_ms) > 4000 {
                // Aktif transfer varken ilk X basışında uyar; 4 sn içinde tekrar basarsa yine arka plana geç
                self.transfer_close_warn_ms = now;
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.show_toast(
                    "Aktif transfer sürüyor — yine de arka plana almak için tekrar X'e basın",
                );
            } else {
                // Gerçek kapatma + 0 GPU arka plan servisine (--daemon) devir
                self.persist_config();
                self.handoff_to_daemon.store(true, Ordering::SeqCst);
            }
        } else if let Some(is_min) = ctx.input(|i| i.viewport().minimized) {
            if !is_min {
                self.flags.window_visible.store(true, Ordering::SeqCst);
            }
        }

        // Sürükle-bırak ile telefona çoklu dosya / klasör (otomatik ZIP) gönderimi
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for f in dropped {
            if let Some(path) = f.path {
                let _ = self.cmd_tx.send(UiCommand::SendFile(path));
                self.nav = NavSection::Share;
            }
        }

        self.sync_theme(ctx);
        self.drain_events();

        if !self.minimized_applied && (!self.local_fingerprint.is_empty() || self.cli_start_minimized)
        {
            self.minimized_applied = true;
            if self.cli_start_minimized || self.config.start_minimized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.flags.window_visible.store(false, Ordering::SeqCst);
            }
        }

        if self.show_window_pending {
            self.show_window_pending = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.flags.window_visible.store(true, Ordering::SeqCst);
        }

        if !self.pending_cli_commands.is_empty()
            && self.connected_peers.iter().any(|p| p.pinned)
        {
            let queued = std::mem::take(&mut self.pending_cli_commands);
            for cmd in queued {
                match cmd {
                    IpcCommand::ShowWindow => {
                        self.show_window_pending = true;
                    }
                    IpcCommand::SendFiles(paths) => {
                        for p in paths {
                            let _ = self.cmd_tx.send(UiCommand::SendFile(PathBuf::from(p)));
                        }
                        self.nav = NavSection::Share;
                    }
                    IpcCommand::SendUrl(u) => {
                        let _ = self.cmd_tx.send(UiCommand::SendUrl(u));
                        self.nav = NavSection::Share;
                    }
                    IpcCommand::RingPhone => {
                        let _ = self.cmd_tx.send(UiCommand::FindMyPhone);
                    }
                    IpcCommand::SendClipboard => {
                        let _ = self.cmd_tx.send(UiCommand::SendCurrentClipboard);
                    }
                    IpcCommand::TakePhoto => {
                        let _ = self.cmd_tx.send(UiCommand::RequestPhonePhoto);
                    }
                    IpcCommand::TakeScreenshot { region } => {
                        let _ = self.cmd_tx.send(UiCommand::SendScreenshot { region });
                    }
                    IpcCommand::NotifyPhone { message } => {
                        let _ = self.cmd_tx.send(UiCommand::Ping(message));
                    }
                    IpcCommand::MirrorScreen { wireless } => {
                        let _ = self.cmd_tx.send(UiCommand::LaunchScrcpy { wireless });
                    }
                }
            }
        }

        let t = self.applied_theme.clone();

        if let Some((_, ts)) = &self.copied_toast {
            let age = packet::now_ms() - *ts;
            if age > 4200 {
                self.copied_toast = None;
            } else if !(220..=3750).contains(&age) {
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            }
        }

        // 1. COSMIC Üst Çubuk (Çoklu Cihaz Seçici + Pil + 5G/LTE Sinyal)
        let mut switch_to_peer: Option<String> = None;
        let selected_conn = self.selected_peer().cloned();

        egui::TopBottomPanel::top("cosmic_header")
            .frame(
                egui::Frame::none()
                    .fill(t.bg_base)
                    .inner_margin(Margin::symmetric(14.0, 10.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(tex) = &self.app_icon_tex {
                        ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(24.0)));
                    }
                    ui.label(
                        RichText::new("KDE Connect")
                            .size(16.0)
                            .color(t.bg_on)
                            .strong(),
                    );
                    ui.add_space(6.0);

                    if self.connected_peers.len() > 1 {
                        for cp in &self.connected_peers {
                            let is_sel =
                                self.selected_peer_id.as_deref() == Some(cp.peer_id.as_str());
                            let lbl = format!(
                                "{}{}",
                                if cp.pinned { "🔒 " } else { "" },
                                cp.peer_name
                            );
                            if cosmic_nav_pill(ui, &t, &lbl, is_sel).clicked() {
                                switch_to_peer = Some(cp.peer_id.clone());
                            }
                        }
                    } else if let Some(conn) = &selected_conn {
                        let is_ts = conn.peer_ip.starts_with("100.");
                        let suffix = if is_ts { " [Tailscale]" } else { "" };
                        let label = if conn.pinned {
                            format!("🔒 {}{}", conn.peer_name, suffix)
                        } else {
                            format!("{} (Eşleşmedi)", conn.peer_name)
                        };
                        let dot = if conn.pinned { t.success } else { t.warning };
                        status_chip(ui, &t, &label, dot);
                    } else if self.is_scanning {
                        status_chip(ui, &t, "Ağ taranıyor...", t.accent_base);
                    } else if !self.discovered_peers.is_empty() {
                        status_chip(
                            ui,
                            &t,
                            &format!("{} cihaz bulundu", self.discovered_peers.len()),
                            t.warning,
                        );
                    } else {
                        status_chip(ui, &t, "Bağlı değil", t.destructive);
                    }

                    if let Some(conn) = &selected_conn {
                        if let Some((pct, chg)) = conn.battery {
                            if pct >= 0 {
                                let bl = if chg {
                                    format!("⚡ %{}", pct)
                                } else {
                                    format!("%{}", pct)
                                };
                                let bat_col = if !chg && pct <= 15 {
                                    t.destructive
                                } else {
                                    t.accent_base
                                };
                                status_chip(ui, &t, &bl, bat_col);
                            }
                        }
                        if let Some(sig) = &conn.signal {
                            let sl = format!(
                                "📶 {} {}",
                                sig.network_type,
                                signal_bars_str(sig.strength)
                            );
                            status_chip(ui, &t, &sl, t.success);
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let show_pair = selected_conn.as_ref().map(|c| !c.pinned).unwrap_or(true);
                        if show_pair && cosmic_accent_button(ui, &t, "Eşleştir").clicked() {
                            let _ = self.cmd_tx.send(UiCommand::PairPeer(None));
                            self.show_toast("Eşleştirme isteği gönderildi — telefondan onaylayın");
                        }
                        if cosmic_std_button(ui, &t, "QR / Ağ").clicked() {
                            self.show_qr_modal = !self.show_qr_modal;
                            if self.show_qr_modal {
                                let _ = self.cmd_tx.send(UiCommand::RefreshNetworkInfo);
                            }
                        }
                        if cosmic_std_button(ui, &t, "Çaldır").clicked() {
                            let _ = self.cmd_tx.send(UiCommand::FindMyPhone);
                        }
                        if cosmic_std_button(ui, &t, "SMS Yenile").clicked() {
                            let _ = self.cmd_tx.send(UiCommand::RequestConversations);
                            self.show_toast("💬 SMS sohbetleri yenileniyor...");
                        }
                        let contacts_cnt = self.contacts.len();
                        let contacts_lbl = if contacts_cnt > 0 {
                            format!("Rehber ({})", contacts_cnt)
                        } else {
                            "Rehber".to_string()
                        };
                        if cosmic_std_button(ui, &t, &contacts_lbl)
                            .on_hover_text("Telefondaki kişileri eşitle (SMS adları ve kişi arama için)")
                            .clicked()
                        {
                            let _ = self.cmd_tx.send(UiCommand::SyncContacts);
                        }
                        let scan_btn_lbl = if self.is_scanning {
                            "Taranıyor..."
                        } else {
                            "Ağı Tara"
                        };
                        if cosmic_std_button(ui, &t, scan_btn_lbl).clicked() {
                            let _ = self.cmd_tx.send(UiCommand::Scan);
                            self.show_toast("🔍 Yerel ağ taranıyor...");
                        }
                    });
                });
            });

        // Yüzen alt-orta bildirim hapı (üst çubuk düzenini bozmadan net tıklama geri bildirimi)
        if let Some((toast, ts)) = &self.copied_toast {
            let age = (packet::now_ms() - *ts).max(0) as f32;
            let alpha_f = if age < 160.0 {
                (age / 160.0).clamp(0.0, 1.0)
            } else if age > 3800.0 {
                ((4200.0 - age) / 400.0).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let bg_a = (alpha_f * 242.0).round() as u8;
            let fg_a = (alpha_f * 255.0).round() as u8;
            let y_offset = -18.0 + (1.0 - alpha_f) * 8.0;
            egui::Area::new(egui::Id::new("cosmic_floating_toast"))
                .order(egui::Order::Foreground)
                .interactable(false)
                .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, y_offset))
                .show(ctx, |ui| {
                    egui::Frame::none()
                        .fill(Color32::from_rgba_unmultiplied(
                            t.secondary_base.r(),
                            t.secondary_base.g(),
                            t.secondary_base.b(),
                            bg_a,
                        ))
                        .stroke(Stroke::new(
                            1.4_f32,
                            Color32::from_rgba_unmultiplied(
                                t.accent_base.r(),
                                t.accent_base.g(),
                                t.accent_base.b(),
                                fg_a,
                            ),
                        ))
                        .rounding(Rounding::same(t.radius_l))
                        .inner_margin(Margin::symmetric(14.0, 7.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                                ui.painter().circle_filled(
                                    rect.center(),
                                    4.0,
                                    Color32::from_rgba_unmultiplied(
                                        t.accent_base.r(),
                                        t.accent_base.g(),
                                        t.accent_base.b(),
                                        fg_a,
                                    ),
                                );
                                ui.label(
                                    RichText::new(toast)
                                        .size(12.5)
                                        .strong()
                                        .color(Color32::from_rgba_unmultiplied(
                                            t.primary_on.r(),
                                            t.primary_on.g(),
                                            t.primary_on.b(),
                                            fg_a,
                                        )),
                                );
                            });
                        });
                });
        }

        if let Some(pid) = switch_to_peer {
            let _ = self.cmd_tx.send(UiCommand::SelectPeer(pid));
        }

        // 2. Banka / 3D Secure Onay Kodu (OTP) Şeridi
        let mut otp_copy_clicked: Option<String> = None;
        let mut otp_dismiss = false;
        if let Some(banner) = &self.otp_banner {
            egui::TopBottomPanel::top("cosmic_otp_banner")
                .frame(
                    egui::Frame::none()
                        .fill(t.bg_base)
                        .inner_margin(Margin::symmetric(14.0, 4.0)),
                )
                .show(ctx, |ui| {
                    egui::Frame::none()
                        .fill(t.primary_base)
                        .stroke(Stroke::new(2.0_f32, t.accent_base))
                        .rounding(Rounding::same(t.radius_m))
                        .inner_margin(Margin::symmetric(14.0, 10.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("🔑 Onay Kodu ({}):", banner.sender))
                                        .color(t.primary_on)
                                        .strong()
                                        .size(14.0),
                                );
                                egui::Frame::none()
                                    .fill(t.secondary_base)
                                    .rounding(Rounding::same(t.radius_s))
                                    .inner_margin(Margin::symmetric(10.0, 4.0))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(&banner.code)
                                                .monospace()
                                                .size(17.0)
                                                .color(t.accent_base)
                                                .strong(),
                                        );
                                    });
                                if banner.copied_feedback {
                                    ui.label(
                                        RichText::new("Panoya kopyalandı ✓")
                                            .size(12.5)
                                            .color(t.success)
                                            .strong(),
                                    );
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if cosmic_std_button(ui, &t, "Kapat").clicked() {
                                            otp_dismiss = true;
                                        }
                                        if cosmic_accent_button(ui, &t, "📋 Kodu Kopyala")
                                            .clicked()
                                        {
                                            otp_copy_clicked = Some(banner.code.clone());
                                        }
                                    },
                                );
                            });
                        });
                });
        }
        if let Some(code) = otp_copy_clicked {
            self.copy_text_with_toast(ctx, &code, "Kopyalandı");
            if let Some(b) = self.otp_banner.as_mut() {
                b.copied_feedback = true;
            }
        }
        if otp_dismiss {
            self.otp_banner = None;
        }

        // 3. Gelen Arama Şeridi
        if let Some((caller, number)) = self.incoming_call.clone() {
            egui::TopBottomPanel::top("cosmic_call_banner")
                .frame(
                    egui::Frame::none()
                        .fill(t.bg_base)
                        .inner_margin(Margin::symmetric(14.0, 4.0)),
                )
                .show(ctx, |ui| {
                    egui::Frame::none()
                        .fill(t.primary_base)
                        .stroke(Stroke::new(2.0_f32, t.success))
                        .rounding(Rounding::same(t.radius_m))
                        .inner_margin(Margin::symmetric(14.0, 10.0))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                let info = if number.is_empty() || number == caller {
                                    format!("📞 Gelen Arama: {}", caller)
                                } else {
                                    format!("📞 Gelen Arama: {} ({})", caller, number)
                                };
                                ui.label(RichText::new(info).color(t.success).strong().size(14.5));
                                ui.add_space(8.0);
                                if cosmic_accent_button(ui, &t, "🔇 Zili Sustur").clicked() {
                                    let _ = self.cmd_tx.send(UiCommand::MutePhoneRinger);
                                }
                                if !number.is_empty() {
                                    let peer_nm = self
                                        .selected_peer()
                                        .map(|p| p.peer_name.clone())
                                        .unwrap_or_else(|| "Telefon".into());
                                    let busy_replies: Vec<String> = self
                                        .config
                                        .quick_replies
                                        .iter()
                                        .take(3)
                                        .cloned()
                                        .collect();
                                    for reply in busy_replies {
                                        let short: String = reply.chars().take(24).collect();
                                        let lbl = if reply.chars().count() > 24 {
                                            format!("💬 {}…", short)
                                        } else {
                                            format!("💬 {}", short)
                                        };
                                        if cosmic_std_button(ui, &t, &lbl)
                                            .on_hover_text(&reply)
                                            .clicked()
                                        {
                                            let _ = self.cmd_tx.send(UiCommand::MutePhoneRinger);
                                            let _ = self.cmd_tx.send(UiCommand::SendSms {
                                                phone: number.clone(),
                                                body: reply.clone(),
                                            });
                                            let _ = self.cmd_tx.send(
                                                UiCommand::RecordCallSmsReply {
                                                    peer_name: peer_nm.clone(),
                                                    caller: caller.clone(),
                                                    number: number.clone(),
                                                    reply_text: reply.clone(),
                                                },
                                            );
                                            let conv = self
                                                .conversations
                                                .entry(number.clone())
                                                .or_insert_with(|| Conversation {
                                                    address: number.clone(),
                                                    thread_id: None,
                                                    messages: Vec::new(),
                                                    unread: 0,
                                                });
                                            conv.messages.push(SmsMessage {
                                                id: 0,
                                                thread_id: conv.thread_id,
                                                address: number.clone(),
                                                body: reply,
                                                date_ms: packet::now_ms(),
                                                is_outgoing: true,
                                                otp_code: None,
                                                attachments: Vec::new(),
                                            });
                                            self.show_toast(
                                                "🔇 Zil susturuldu & meşgul SMS'i gönderildi",
                                            );
                                            self.incoming_call = None;
                                        }
                                    }
                                    if cosmic_std_button(ui, &t, "✏ Özel SMS Yaz").clicked() {
                                        let _ = self.cmd_tx.send(UiCommand::MutePhoneRinger);
                                        let target_norm = contacts::normalize_phone(&number);
                                        let existing = self
                                            .conversations
                                            .keys()
                                            .find(|a| contacts::normalize_phone(a) == target_norm)
                                            .cloned();
                                        let addr = existing.unwrap_or_else(|| number.clone());
                                        self.conversations.entry(addr.clone()).or_insert_with(
                                            || Conversation {
                                                address: addr.clone(),
                                                thread_id: None,
                                                messages: Vec::new(),
                                                unread: 0,
                                            },
                                        );
                                        self.selected_address = Some(addr);
                                        self.nav = NavSection::Sms;
                                        self.incoming_call = None;
                                        self.show_toast("🔇 Zil susturuldu — SMS ekranı açıldı");
                                    }
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if cosmic_std_button(ui, &t, "Gizle").clicked() {
                                            self.incoming_call = None;
                                        }
                                    },
                                );
                            });
                        });
                });
        }

        // 4. Güvenlik Uyarısı Şeridi
        if let Some(alert) = self.security_alert.clone() {
            egui::TopBottomPanel::top("cosmic_security_alert")
                .frame(
                    egui::Frame::none()
                        .fill(t.bg_base)
                        .inner_margin(Margin::symmetric(14.0, 4.0)),
                )
                .show(ctx, |ui| {
                    egui::Frame::none()
                        .fill(t.primary_base)
                        .stroke(Stroke::new(2.0_f32, t.destructive))
                        .rounding(Rounding::same(t.radius_m))
                        .inner_margin(Margin::symmetric(14.0, 10.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("⚠ {}", alert))
                                        .color(t.destructive)
                                        .strong(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if cosmic_std_button(ui, &t, "Kapat").clicked() {
                                            self.security_alert = None;
                                        }
                                    },
                                );
                            });
                        });
                });
        }

        // 5. Eşleştirme + Sertifika Parmak İzi Şeridi
        if let Some((pid, peer_name, fp)) = self.pair_banner.clone() {
            egui::TopBottomPanel::top("cosmic_pair_banner")
                .frame(
                    egui::Frame::none()
                        .fill(t.bg_base)
                        .inner_margin(Margin::symmetric(14.0, 4.0)),
                )
                .show(ctx, |ui| {
                    egui::Frame::none()
                        .fill(t.primary_base)
                        .stroke(Stroke::new(1.5_f32, t.accent_base))
                        .rounding(Rounding::same(t.radius_m))
                        .inner_margin(Margin::symmetric(14.0, 10.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(format!("{} eşleştirmek istiyor", peer_name))
                                            .color(t.primary_on)
                                            .strong(),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "Sertifika SHA-256: {}",
                                            short_fingerprint(&fp)
                                        ))
                                        .monospace()
                                        .size(11.5)
                                        .color(t.muted_text()),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if cosmic_std_button(ui, &t, "Reddet").clicked() {
                                            self.pair_banner = None;
                                        }
                                        if cosmic_accent_button(ui, &t, "Onayla ve Sabitle")
                                            .clicked()
                                        {
                                            let _ =
                                                self.cmd_tx.send(UiCommand::PairPeer(Some(pid)));
                                            self.pair_banner = None;
                                        }
                                    },
                                );
                            });
                        });
                });
        }

        // 6. Sol Kenar Çubuğu
        let mut copy_from_notif: Option<String> = None;
        let mut reply_to_send: Option<(Option<String>, String, String)> = None;
        let mut dismiss_notif: Option<(String, String)> = None;
        let mut action_notif: Option<(String, String, String)> = None;
        let mut mute_app_clicked: Option<String> = None;
        let mut copy_from_clip_hist: Option<String> = None;

        let sidebar_max_w = (ctx.screen_rect().width() * 0.45).clamp(320.0, 520.0);
        egui::SidePanel::left("cosmic_sidebar")
            .default_width(350.0)
            .min_width(285.0)
            .max_width(sidebar_max_w)
            .frame(
                egui::Frame::none()
                    .fill(t.bg_base)
                    .inner_margin(Margin {
                        left: 14.0,
                        right: 6.0,
                        top: 4.0,
                        bottom: 14.0,
                    }),
            )
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(t.primary_base)
                    .stroke(Stroke::new(1.0_f32, t.bg_divider))
                    .rounding(Rounding::same(t.radius_m))
                    .inner_margin(Margin::same(10.0))
                    .show(ui, |ui| {
                        ui.set_min_height(ui.available_height());

                        ui.horizontal_wrapped(|ui| {
                            let total_unread_sms: usize =
                                self.conversations.values().map(|c| c.unread).sum();
                            let sms_lbl = if total_unread_sms == 0 {
                                "SMS".to_string()
                            } else {
                                format!("SMS ({})", total_unread_sms)
                            };
                            if cosmic_nav_pill(ui, &t, &sms_lbl, self.nav == NavSection::Sms)
                                .clicked()
                            {
                                self.nav = NavSection::Sms;
                            }
                            let visible_notif_cnt = self
                                .notifications
                                .iter()
                                .filter(|n| {
                                    !self.hide_muted_notifs || !self.config.is_app_muted(&n.app_name)
                                })
                                .count();
                            let notif_lbl = if visible_notif_cnt == 0 {
                                "Bildirim".to_string()
                            } else {
                                format!("Bildirim ({})", visible_notif_cnt)
                            };
                            if cosmic_nav_pill(
                                ui,
                                &t,
                                &notif_lbl,
                                self.nav == NavSection::Notifications,
                            )
                            .clicked()
                            {
                                self.nav = NavSection::Notifications;
                            }
                            if cosmic_nav_pill(ui, &t, "Paylaşım", self.nav == NavSection::Share)
                                .clicked()
                            {
                                self.nav = NavSection::Share;
                            }
                            if cosmic_nav_pill(ui, &t, "Kumanda", self.nav == NavSection::Remote)
                                .clicked()
                            {
                                self.nav = NavSection::Remote;
                                let _ = self.cmd_tx.send(UiCommand::RefreshLocalSystemState);
                            }
                            if cosmic_nav_pill(ui, &t, "Ayarlar", self.nav == NavSection::Settings)
                                .clicked()
                            {
                                self.nav = NavSection::Settings;
                            }
                            if cosmic_nav_pill(ui, &t, "Kayıt", self.nav == NavSection::Logs)
                                .clicked()
                            {
                                self.nav = NavSection::Logs;
                            }
                        });

                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);

                        match self.nav {
                            NavSection::Sms => {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.search_query)
                                        .hint_text("Kişi, numara veya mesaj ara...")
                                        .desired_width(ui.available_width()),
                                );
                                ui.add_space(4.0);

                                ui.horizontal(|ui| {
                                    let resp = ui.add(
                                        egui::TextEdit::singleline(&mut self.new_number_input)
                                            .hint_text("+905XXXXXXXXX")
                                            .desired_width((ui.available_width() - 56.0).max(120.0)),
                                    );
                                    let enter = resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    if (cosmic_accent_button(ui, &t, "Aç").clicked() || enter)
                                        && !self.new_number_input.trim().is_empty()
                                    {
                                        let num = self.new_number_input.trim().to_string();
                                        self.conversations.entry(num.clone()).or_insert_with(
                                            || Conversation {
                                                address: num.clone(),
                                                thread_id: None,
                                                messages: Vec::new(),
                                                unread: 0,
                                            },
                                        );
                                        self.selected_address = Some(num);
                                        self.new_number_input.clear();
                                    }
                                });
                                ui.add_space(8.0);

                                let q = self.search_query.trim().to_lowercase();
                                let mut ordered: Vec<(String, Option<i64>, String, i64, usize)> =
                                    self.conversations
                                        .values()
                                        .filter(|c| {
                                            if q.is_empty() {
                                                return true;
                                            }
                                            let (name, _) = self.display_name(&c.address);
                                            name.to_lowercase().contains(&q)
                                                || c.address.to_lowercase().contains(&q)
                                                || c.last_preview().to_lowercase().contains(&q)
                                        })
                                        .map(|c| {
                                            (
                                                c.address.clone(),
                                                c.thread_id,
                                                c.last_preview().chars().take(42).collect(),
                                                c.last_date(),
                                                c.unread,
                                            )
                                        })
                                        .collect();
                                ordered.sort_by_key(|a| std::cmp::Reverse(a.3));

                                let contact_hits = if self.contacts.len() > 0 {
                                    self.contacts.search(&q, if q.is_empty() { 40 } else { 25 })
                                } else {
                                    Vec::new()
                                };
                                let mut pick_contact_phone: Option<(String, String)> = None;

                                egui::ScrollArea::vertical().show(ui, |ui| {
                                    if ordered.is_empty() && contact_hits.is_empty() {
                                        ui.add_space(10.0);
                                        ui.label(
                                            RichText::new(
                                                "Sohbet bulunamadı.\nTelefonu eşleştirip 'SMS Yenile'ye basın veya yeni numara yazın.",
                                            )
                                            .color(t.muted_text())
                                            .size(13.0),
                                        );
                                    }
                                    for (addr, tid, preview, last_ms, unread) in ordered {
                                        let (title, sub_phone) = self.display_name(&addr);
                                        let selected =
                                            self.selected_address.as_deref() == Some(addr.as_str());
                                        let fill = if selected {
                                            blend(t.accent_base, t.primary_base, 0.78)
                                        } else {
                                            t.secondary_base
                                        };
                                        let border = if selected {
                                            Stroke::new(1.5_f32, t.accent_base)
                                        } else {
                                            Stroke::new(1.0_f32, Color32::TRANSPARENT)
                                        };

                                        let resp = egui::Frame::none()
                                            .fill(fill)
                                            .stroke(border)
                                            .rounding(Rounding::same(t.radius_s))
                                            .inner_margin(Margin::symmetric(12.0, 9.0))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&title)
                                                                .color(t.primary_on)
                                                                .strong()
                                                                .size(14.0),
                                                        )
                                                        .truncate(),
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            if unread > 0 {
                                                                egui::Frame::none()
                                                                    .fill(t.accent_base)
                                                                    .rounding(Rounding::same(10.0))
                                                                    .inner_margin(
                                                                        Margin::symmetric(6.0, 1.0),
                                                                    )
                                                                    .show(ui, |ui| {
                                                                        ui.label(
                                                                            RichText::new(
                                                                                unread.to_string(),
                                                                            )
                                                                            .size(11.0)
                                                                            .color(t.accent_on)
                                                                            .strong(),
                                                                        );
                                                                    });
                                                            }
                                                            let ts = format_time(last_ms);
                                                            if !ts.is_empty() {
                                                                ui.label(
                                                                    RichText::new(ts)
                                                                        .size(11.0)
                                                                        .color(t.muted_text()),
                                                                );
                                                            }
                                                        },
                                                    );
                                                });
                                                if let Some(phone) = sub_phone {
                                                    ui.label(
                                                        RichText::new(phone)
                                                            .color(t.accent_base)
                                                            .size(11.0),
                                                    );
                                                }
                                                ui.label(
                                                    RichText::new(&preview)
                                                        .color(t.muted_text())
                                                        .size(12.5),
                                                );
                                            })
                                            .response
                                            .interact(egui::Sense::click())
                                            .on_hover_cursor(egui::CursorIcon::PointingHand);

                                        if resp.clicked() {
                                            self.selected_address = Some(addr.clone());
                                            if let Some(c) = self.conversations.get_mut(&addr) {
                                                c.unread = 0;
                                            }
                                            if let Some(id) = tid {
                                                let _ = self
                                                    .cmd_tx
                                                    .send(UiCommand::RequestConversation(id));
                                            }
                                        }
                                        ui.add_space(6.0);
                                    }

                                    // Eşitlenmiş Rehber Kişileri (arama açıkken otomatik görünür, aksi hâlde açılır liste)
                                    if self.contacts.len() > 0 {
                                        ui.add_space(6.0);
                                        ui.separator();
                                        ui.add_space(4.0);
                                        let header_lbl = if q.is_empty() {
                                            format!("👥 Rehber Kişileri ({})", self.contacts.len())
                                        } else {
                                            format!(
                                                "👥 Rehber Eşleşmeleri ({}/{})",
                                                contact_hits.len(),
                                                self.contacts.len()
                                            )
                                        };
                                        egui::CollapsingHeader::new(
                                            RichText::new(header_lbl)
                                                .color(t.primary_on)
                                                .strong()
                                                .size(12.5),
                                        )
                                        .default_open(!q.is_empty())
                                        .show(ui, |ui| {
                                            if contact_hits.is_empty() {
                                                ui.label(
                                                    RichText::new("Aramayla eşleşen kişi yok.")
                                                        .size(11.5)
                                                        .color(t.muted_text()),
                                                );
                                            }
                                            for (cname, cphone) in &contact_hits {
                                                let card = egui::Frame::none()
                                                    .fill(t.secondary_base)
                                                    .rounding(Rounding::same(t.radius_s))
                                                    .inner_margin(Margin::symmetric(10.0, 6.0))
                                                    .show(ui, |ui| {
                                                        ui.set_width(ui.available_width());
                                                        ui.label(
                                                            RichText::new(cname)
                                                                .color(t.primary_on)
                                                                .strong()
                                                                .size(13.0),
                                                        );
                                                        ui.label(
                                                            RichText::new(cphone)
                                                                .color(t.accent_base)
                                                                .size(11.0),
                                                        );
                                                    })
                                                    .response
                                                    .interact(egui::Sense::click())
                                                    .on_hover_cursor(
                                                        egui::CursorIcon::PointingHand,
                                                    );
                                                if card.clicked() {
                                                    pick_contact_phone =
                                                        Some((cname.clone(), cphone.clone()));
                                                }
                                                ui.add_space(4.0);
                                            }
                                        });
                                    }
                                });

                                if let Some((cname, cphone)) = pick_contact_phone {
                                    let target_norm = contacts::normalize_phone(&cphone);
                                    let existing_addr = self
                                        .conversations
                                        .keys()
                                        .find(|addr| contacts::normalize_phone(addr) == target_norm)
                                        .cloned();
                                    let addr = existing_addr.unwrap_or_else(|| cphone.clone());
                                    self.conversations.entry(addr.clone()).or_insert_with(|| {
                                        Conversation {
                                            address: addr.clone(),
                                            thread_id: None,
                                            messages: Vec::new(),
                                            unread: 0,
                                        }
                                    });
                                    self.selected_address = Some(addr.clone());
                                    if let Some(tid) =
                                        self.conversations.get(&addr).and_then(|c| c.thread_id)
                                    {
                                        let _ = self
                                            .cmd_tx
                                            .send(UiCommand::RequestConversation(tid));
                                    }
                                    self.show_toast(format!("💬 {} sohbeti açıldı", cname));
                                }
                            }
                            NavSection::Notifications => {
                                let missed_cnt = self
                                    .call_history
                                    .iter()
                                    .filter(|c| c.kind == CallKind::Missed)
                                    .count();
                                let calls_pill_lbl = if missed_cnt > 0 {
                                    format!("📞 Aramalar ({} cevapsız)", missed_cnt)
                                } else if !self.call_history.is_empty() {
                                    format!("📞 Aramalar ({})", self.call_history.len())
                                } else {
                                    "📞 Aramalar".to_string()
                                };
                                ui.horizontal_wrapped(|ui| {
                                    if cosmic_nav_pill(
                                        ui,
                                        &t,
                                        "🔔 Bildirimler",
                                        !self.show_call_history_subtab,
                                    )
                                    .clicked()
                                    {
                                        self.show_call_history_subtab = false;
                                    }
                                    if cosmic_nav_pill(
                                        ui,
                                        &t,
                                        &calls_pill_lbl,
                                        self.show_call_history_subtab,
                                    )
                                    .clicked()
                                    {
                                        self.show_call_history_subtab = true;
                                    }
                                });
                                ui.add_space(6.0);

                                if self.show_call_history_subtab {
                                    if !self.call_history.is_empty() {
                                        if cosmic_std_button(ui, &t, "Arama Geçmişini Temizle")
                                            .clicked()
                                        {
                                            let _ = self.cmd_tx.send(UiCommand::ClearCallHistory);
                                        }
                                        ui.add_space(6.0);
                                    }
                                    let mut open_sms_for: Option<(String, String)> = None;
                                    let mut quick_sms_for: Option<(String, String, String, String)> =
                                        None;
                                    let quick_opts: Vec<String> = self
                                        .config
                                        .quick_replies
                                        .iter()
                                        .take(2)
                                        .cloned()
                                        .collect();

                                    egui::ScrollArea::vertical().show(ui, |ui| {
                                        if self.call_history.is_empty() {
                                            ui.label(
                                                RichText::new(
                                                    "Henüz gelen veya cevapsız arama kaydı yok.\nTelefon çaldığında veya cevapsız çağrı düştüğünde burada birikir.",
                                                )
                                                .size(12.0)
                                                .color(t.muted_text()),
                                            );
                                        }
                                        for entry in &self.call_history {
                                            let (badge, badge_col) = match entry.kind {
                                                CallKind::Missed => ("📵 Cevapsız", t.destructive),
                                                CallKind::Incoming => ("📞 Gelen", t.success),
                                                CallKind::RepliedSms => {
                                                    ("💬 SMS ile Dönüldü", t.accent_base)
                                                }
                                            };
                                            egui::Frame::none()
                                                .fill(t.secondary_base)
                                                .stroke(Stroke::new(
                                                    1.0_f32,
                                                    if entry.kind == CallKind::Missed {
                                                        t.destructive
                                                    } else {
                                                        t.primary_divider
                                                    },
                                                ))
                                                .rounding(Rounding::same(t.radius_s))
                                                .inner_margin(Margin::same(10.0))
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(badge)
                                                                .size(11.0)
                                                                .color(badge_col)
                                                                .strong(),
                                                        );
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.label(
                                                                    RichText::new(format_time(
                                                                        entry.date_ms,
                                                                    ))
                                                                    .size(10.5)
                                                                    .color(t.muted_text()),
                                                                );
                                                            },
                                                        );
                                                    });
                                                    ui.label(
                                                        RichText::new(&entry.caller)
                                                            .color(t.primary_on)
                                                            .strong()
                                                            .size(13.5),
                                                    );
                                                    if !entry.number.is_empty()
                                                        && entry.number != entry.caller
                                                    {
                                                        ui.label(
                                                            RichText::new(&entry.number)
                                                                .size(11.0)
                                                                .color(t.accent_base),
                                                        );
                                                    }
                                                    if let Some(ref rep) = entry.replied_text {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "Gönderilen SMS: \"{}\"",
                                                                rep
                                                            ))
                                                            .size(11.0)
                                                            .color(t.muted_text()),
                                                        );
                                                    }
                                                    if !entry.number.is_empty() {
                                                        ui.add_space(4.0);
                                                        ui.horizontal_wrapped(|ui| {
                                                            if cosmic_accent_button(
                                                                ui,
                                                                &t,
                                                                "💬 SMS At",
                                                            )
                                                            .clicked()
                                                            {
                                                                open_sms_for = Some((
                                                                    entry.caller.clone(),
                                                                    entry.number.clone(),
                                                                ));
                                                            }
                                                            for qmsg in &quick_opts {
                                                                let short: String =
                                                                    qmsg.chars().take(18).collect();
                                                                let lbl = if qmsg.chars().count()
                                                                    > 18
                                                                {
                                                                    format!("{}…", short)
                                                                } else {
                                                                    short
                                                                };
                                                                if cosmic_std_button(ui, &t, &lbl)
                                                                    .on_hover_text(qmsg)
                                                                    .clicked()
                                                                {
                                                                    quick_sms_for = Some((
                                                                        entry.peer_name.clone(),
                                                                        entry.caller.clone(),
                                                                        entry.number.clone(),
                                                                        qmsg.clone(),
                                                                    ));
                                                                }
                                                            }
                                                        });
                                                    }
                                                });
                                            ui.add_space(6.0);
                                        }
                                    });

                                    if let Some((cname, num)) = open_sms_for {
                                        let target_norm = contacts::normalize_phone(&num);
                                        let existing = self
                                            .conversations
                                            .keys()
                                            .find(|a| contacts::normalize_phone(a) == target_norm)
                                            .cloned();
                                        let addr = existing.unwrap_or(num);
                                        self.conversations.entry(addr.clone()).or_insert_with(
                                            || Conversation {
                                                address: addr.clone(),
                                                thread_id: None,
                                                messages: Vec::new(),
                                                unread: 0,
                                            },
                                        );
                                        self.selected_address = Some(addr);
                                        self.nav = NavSection::Sms;
                                        self.show_toast(format!("💬 {} sohbeti açıldı", cname));
                                    }
                                    if let Some((pname, cname, num, body)) = quick_sms_for {
                                        let _ = self.cmd_tx.send(UiCommand::SendSms {
                                            phone: num.clone(),
                                            body: body.clone(),
                                        });
                                        let _ = self.cmd_tx.send(UiCommand::RecordCallSmsReply {
                                            peer_name: pname,
                                            caller: cname.clone(),
                                            number: num.clone(),
                                            reply_text: body.clone(),
                                        });
                                        let conv = self
                                            .conversations
                                            .entry(num.clone())
                                            .or_insert_with(|| Conversation {
                                                address: num.clone(),
                                                thread_id: None,
                                                messages: Vec::new(),
                                                unread: 0,
                                            });
                                        conv.messages.push(SmsMessage {
                                            id: 0,
                                            thread_id: conv.thread_id,
                                            address: num,
                                            body,
                                            date_ms: packet::now_ms(),
                                            is_outgoing: true,
                                            otp_code: None,
                                            attachments: Vec::new(),
                                        });
                                        self.show_toast(format!(
                                            "💬 {} kişisine hızlı SMS gönderildi",
                                            cname
                                        ));
                                    }
                                } else {
                                if !self.notifications.is_empty()
                                    || !self.config.muted_apps.is_empty()
                                {
                                    ui.horizontal_wrapped(|ui| {
                                        if !self.notifications.is_empty()
                                            && cosmic_std_button(ui, &t, "Tümünü Temizle").clicked()
                                        {
                                            let to_clear: Vec<(String, String)> = self
                                                .notifications
                                                .iter()
                                                .filter(|n| n.is_clearable && !n.notif_id.is_empty())
                                                .map(|n| (n.peer_id.clone(), n.notif_id.clone()))
                                                .collect();
                                            for (pid, nid) in to_clear {
                                                let _ = self.cmd_tx.send(
                                                    UiCommand::DismissNotification {
                                                        peer_id: pid,
                                                        notif_id: nid,
                                                    },
                                                );
                                            }
                                            self.notifications.clear();
                                        }
                                        if !self.config.muted_apps.is_empty() {
                                            ui.checkbox(
                                                &mut self.hide_muted_notifs,
                                                "Sessizleri gizle",
                                            );
                                        }
                                    });

                                    if !self.config.muted_apps.is_empty() {
                                        ui.add_space(4.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                RichText::new("Sessiz:")
                                                    .size(11.0)
                                                    .color(t.muted_text()),
                                            );
                                            for m in self.config.muted_apps.clone() {
                                                if cosmic_std_button(
                                                    ui,
                                                    &t,
                                                    &format!("🔇 {} ✕", m),
                                                )
                                                .clicked()
                                                {
                                                    mute_app_clicked = Some(m);
                                                }
                                            }
                                        });
                                    }
                                    ui.add_space(6.0);
                                }

                                let multi_dev = self.connected_peers.len() > 1;
                                egui::ScrollArea::vertical().show(ui, |ui| {
                                    if self.notifications.is_empty() {
                                        ui.label(
                                            RichText::new(
                                                "Henüz bildirim gelmedi.\nWhatsApp/Telegram bildirimlerine yanıt verebilir, aksiyon çalıştırabilir veya telefondan silebilirsiniz.",
                                            )
                                            .color(t.muted_text()),
                                        );
                                    }
                                    for n in &self.notifications {
                                        let app_muted = self.config.is_app_muted(&n.app_name);
                                        if self.hide_muted_notifs && app_muted {
                                            continue;
                                        }
                                        egui::Frame::none()
                                            .fill(t.secondary_base)
                                            .rounding(Rounding::same(t.radius_s))
                                            .inner_margin(Margin::same(10.0))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    let app_hdr = if multi_dev {
                                                        format!(
                                                            "{} · {}",
                                                            n.app_name, n.peer_name
                                                        )
                                                    } else {
                                                        n.app_name.clone()
                                                    };
                                                    ui.label(
                                                        RichText::new(app_hdr)
                                                            .size(11.5)
                                                            .color(t.accent_base)
                                                            .strong(),
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            if n.is_clearable
                                                                && cosmic_std_button(ui, &t, "✕")
                                                                    .on_hover_text(
                                                                        "Telefondan ve PC'den sil",
                                                                    )
                                                                    .clicked()
                                                            {
                                                                dismiss_notif = Some((
                                                                    n.peer_id.clone(),
                                                                    n.notif_id.clone(),
                                                                ));
                                                            }
                                                            let mute_lbl = if app_muted {
                                                                "🔊"
                                                            } else {
                                                                "🔇"
                                                            };
                                                            if cosmic_std_button(ui, &t, mute_lbl)
                                                                .on_hover_text(
                                                                    "Uygulamayı sessize al / aç",
                                                                )
                                                                .clicked()
                                                            {
                                                                mute_app_clicked =
                                                                    Some(n.app_name.clone());
                                                            }
                                                            ui.label(
                                                                RichText::new(format_time(
                                                                    n.date_ms,
                                                                ))
                                                                .size(10.5)
                                                                .color(t.muted_text()),
                                                            );
                                                        },
                                                    );
                                                });
                                                if !n.title.is_empty() {
                                                    ui.label(
                                                        RichText::new(&n.title)
                                                            .color(t.primary_on)
                                                            .strong(),
                                                    );
                                                }
                                                if !n.text.is_empty() {
                                                    ui.label(
                                                        RichText::new(&n.text)
                                                            .color(t.secondary_on),
                                                    );
                                                }
                                                if let Some(code) = &n.otp_code {
                                                    ui.add_space(4.0);
                                                    if cosmic_accent_button(
                                                        ui,
                                                        &t,
                                                        &format!("📋 Kodu Kopyala: {}", code),
                                                    )
                                                    .clicked()
                                                    {
                                                        copy_from_notif = Some(code.clone());
                                                    }
                                                }
                                                if !n.actions.is_empty() && !n.notif_id.is_empty() {
                                                    ui.add_space(4.0);
                                                    ui.horizontal_wrapped(|ui| {
                                                        for act in &n.actions {
                                                            if cosmic_std_button(ui, &t, act)
                                                                .clicked()
                                                            {
                                                                action_notif = Some((
                                                                    n.peer_id.clone(),
                                                                    n.notif_id.clone(),
                                                                    act.clone(),
                                                                ));
                                                            }
                                                        }
                                                    });
                                                }
                                                if let Some(rid) = &n.reply_id {
                                                    ui.add_space(6.0);
                                                    let draft = self
                                                        .notif_reply_drafts
                                                        .entry(rid.clone())
                                                        .or_default();
                                                    ui.horizontal(|ui| {
                                                        let resp = ui.add(
                                                            egui::TextEdit::singleline(draft)
                                                                .hint_text("Hızlı yanıt yaz...")
                                                                .desired_width(
                                                                    ui.available_width() - 72.0,
                                                                ),
                                                        );
                                                        let enter = resp.lost_focus()
                                                            && ui.input(|i| {
                                                                i.key_pressed(egui::Key::Enter)
                                                            });
                                                        if (cosmic_accent_button(
                                                            ui, &t, "Yanıtla",
                                                        )
                                                        .clicked()
                                                            || enter)
                                                            && !draft.trim().is_empty()
                                                        {
                                                            reply_to_send = Some((
                                                                Some(n.peer_id.clone()),
                                                                rid.clone(),
                                                                draft.trim().to_string(),
                                                            ));
                                                            draft.clear();
                                                        }
                                                    });
                                                }
                                            });
                                        ui.add_space(6.0);
                                    }
                                });
                                }
                            }
                            NavSection::Share => {
                                egui::Frame::none()
                                    .fill(t.secondary_base)
                                    .stroke(Stroke::new(1.0_f32, t.accent_base))
                                    .rounding(Rounding::same(t.radius_s))
                                    .inner_margin(Margin::same(10.0))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(
                                            RichText::new("📤 Dosya, Klasör, Fotoğraf & Ekran Görüntüsü")
                                                .color(t.primary_on)
                                                .strong(),
                                        );
                                        ui.label(
                                            RichText::new(
                                                "COSMIC dosya seçiciden seçebilir, çoklu dosya/klasör (otomatik ZIP) sürükleyip bırakabilir veya fotoğraf/ekran görüntüsü yollayabilirsin.",
                                            )
                                            .size(11.5)
                                            .color(t.muted_text()),
                                        );
                                        ui.add_space(6.0);
                                        ui.horizontal_wrapped(|ui| {
                                            if cosmic_accent_button(ui, &t, "📂 Dosya Seç")
                                                .on_hover_text(
                                                    "COSMIC yerel dosya seçiciyle bir veya birden çok dosya seçip telefona gönder",
                                                )
                                                .clicked()
                                            {
                                                let _ = self.cmd_tx.send(
                                                    UiCommand::PickFilesToSend { directory: false },
                                                );
                                                self.show_toast("📂 Dosya seçici açılıyor...");
                                            }
                                            if cosmic_std_button(ui, &t, "📁 Klasör Seç")
                                                .on_hover_text(
                                                    "COSMIC dosya seçiciyle klasör seç (otomatik ZIP sıkıştırılıp gönderilir)",
                                                )
                                                .clicked()
                                            {
                                                let _ = self.cmd_tx.send(
                                                    UiCommand::PickFilesToSend { directory: true },
                                                );
                                                self.show_toast("📁 Klasör seçici açılıyor...");
                                            }
                                            if cosmic_accent_button(
                                                ui,
                                                &t,
                                                "📷 Telefonla Fotoğraf Çek",
                                            )
                                            .on_hover_text(
                                                "Telefonun kamerasını uzaktan açar; çektiğiniz fotoğraf otomatik olarak PC'ye indirilir.\nAndroid 10+ cihazlarda kamera açılmazsa telefonda KDE Connect'i açık tutun veya 'Diğer uygulamaların üzerinde göster' iznini açın.",
                                            )
                                            .clicked()
                                            {
                                                let _ = self
                                                    .cmd_tx
                                                    .send(UiCommand::RequestPhonePhoto);
                                            }
                                            if cosmic_std_button(
                                                ui,
                                                &t,
                                                "📸 Ekran Görüntüsü",
                                            )
                                            .clicked()
                                            {
                                                let _ = self.cmd_tx.send(
                                                    UiCommand::SendScreenshot { region: false },
                                                );
                                                self.show_toast("📸 Ekran görüntüsü alınıp gönderiliyor...");
                                            }
                                            if cosmic_std_button(ui, &t, "✂ Bölge Çek").clicked() {
                                                let _ = self.cmd_tx.send(
                                                    UiCommand::SendScreenshot { region: true },
                                                );
                                                self.show_toast("✂ Ekran bölgesi seçin...");
                                            }
                                            if cosmic_std_button(
                                                ui,
                                                &t,
                                                "🖼 Panodaki Görsel",
                                            )
                                            .clicked()
                                            {
                                                let _ = self
                                                    .cmd_tx
                                                    .send(UiCommand::SendClipboardImage);
                                                self.show_toast("🖼 Panodaki görsel gönderiliyor...");
                                            }
                                            if cosmic_std_button(ui, &t, "📁 Telefon Hafızası")
                                                .clicked()
                                            {
                                                self.nav = NavSection::Remote;
                                                let _ =
                                                    self.cmd_tx.send(UiCommand::StartSftpBrowsing);
                                            }
                                            let bk_lbl = if self.photo_backup_running {
                                                "⏳ Yedekleniyor..."
                                            } else {
                                                "💾 Yeni Fotoğrafları Yedekle"
                                            };
                                            if cosmic_std_button(ui, &t, bk_lbl)
                                                .on_hover_text(
                                                    "Telefondaki yeni kamera fotoğraf/videolarını artımlı olarak PC'ye yedekler (otomatik yedekleme Ayarlar'dan açılabilir)",
                                                )
                                                .clicked()
                                                && !self.photo_backup_running
                                            {
                                                let _ =
                                                    self.cmd_tx.send(UiCommand::RunPhotoBackupNow);
                                            }
                                        });
                                        if let Some(ref st) = self.photo_backup_status {
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new(format!("Yedekleme: {}", st))
                                                    .size(11.0)
                                                    .color(t.accent_base),
                                            );
                                        }
                                    });
                                ui.add_space(6.0);

                                ui.horizontal(|ui| {
                                    let resp = ui.add(
                                        egui::TextEdit::singleline(&mut self.share_url_input)
                                            .hint_text("https://... veya dosya/klasör yolu")
                                            .desired_width((ui.available_width() - 78.0).max(120.0)),
                                    );
                                    let enter = resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    if (cosmic_accent_button(ui, &t, "Gönder").clicked() || enter)
                                        && !self.share_url_input.trim().is_empty()
                                    {
                                        let raw = self.share_url_input.trim().to_string();
                                        let p = PathBuf::from(&raw);
                                        if p.exists() {
                                            let _ = self.cmd_tx.send(UiCommand::SendFile(p));
                                            self.show_toast("📤 Dosya telefona gönderiliyor...");
                                        } else {
                                            let _ = self.cmd_tx.send(UiCommand::SendUrl(raw));
                                            self.show_toast("🔗 Bağlantı telefona gönderiliyor...");
                                        }
                                        self.share_url_input.clear();
                                    }
                                });

                                ui.add_space(6.0);
                                if cosmic_std_button(ui, &t, "📁 İndirme Klasörünü Aç").clicked() {
                                    match media::open_folder(&self.config.download_dir) {
                                        Ok(_) => self.show_toast("📁 İndirme klasörü açıldı"),
                                        Err(e) => {
                                            self.show_toast(format!("Klasör açılamadı: {}", e));
                                            self.logs.push(format!("İndirme klasörü hatası: {}", e));
                                        }
                                    }
                                }
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(6.0);

                                let mut open_transfer_target: Option<(String, bool)> = None;
                                let mut reveal_transfer_target: Option<String> = None;

                                egui::ScrollArea::vertical().show(ui, |ui| {
                                    if self.transfers.is_empty() {
                                        ui.label(
                                            RichText::new("Henüz dosya veya bağlantı paylaşımı yok.")
                                                .color(t.muted_text()),
                                        );
                                    }
                                    for item in &self.transfers {
                                        egui::Frame::none()
                                            .fill(t.secondary_base)
                                            .rounding(Rounding::same(t.radius_s))
                                            .inner_margin(Margin::same(10.0))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                let arrow = if item.outgoing { "⬆" } else { "⬇" };
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format!(
                                                            "{} {}",
                                                            arrow, item.name
                                                        ))
                                                        .color(t.primary_on)
                                                        .strong(),
                                                    )
                                                    .truncate(),
                                                );
                                                let meta = if item.peer_name.is_empty() {
                                                    format_time(item.date_ms)
                                                } else {
                                                    format!(
                                                        "{} · {}",
                                                        item.peer_name,
                                                        format_time(item.date_ms)
                                                    )
                                                };
                                                if !meta.is_empty() {
                                                    ui.label(
                                                        RichText::new(meta)
                                                            .size(10.5)
                                                            .color(t.muted_text()),
                                                    );
                                                }

                                                if item.state == TransferState::InProgress {
                                                    let progress = if item.total_bytes > 0 {
                                                        (item.transferred_bytes as f32
                                                            / item.total_bytes as f32)
                                                            .clamp(0.0, 1.0)
                                                    } else {
                                                        0.0
                                                    };
                                                    let spd = format_speed(item.speed_bps);
                                                    let bar_txt = if spd.is_empty() {
                                                        format!(
                                                            "%{:.0}",
                                                            progress * 100.0
                                                        )
                                                    } else {
                                                        format!(
                                                            "%{:.0} · {}",
                                                            progress * 100.0,
                                                            spd
                                                        )
                                                    };
                                                    ui.add_space(3.0);
                                                    ui.add(
                                                        egui::ProgressBar::new(progress)
                                                            .text(bar_txt),
                                                    );
                                                }

                                                let st_col = match item.state {
                                                    TransferState::Failed => t.destructive,
                                                    TransferState::Cancelled => t.warning,
                                                    _ => t.muted_text(),
                                                };
                                                ui.label(
                                                    RichText::new(&item.status)
                                                        .size(11.5)
                                                        .color(st_col),
                                                );
                                                ui.add_space(4.0);
                                                ui.horizontal_wrapped(|ui| {
                                                    match item.state {
                                                        TransferState::InProgress => {
                                                            if cosmic_danger_button(
                                                                ui, &t, "İptal",
                                                            )
                                                            .clicked()
                                                            {
                                                                let _ = self.cmd_tx.send(
                                                                    UiCommand::CancelTransfer(
                                                                        item.id,
                                                                    ),
                                                                );
                                                            }
                                                        }
                                                        TransferState::Completed => {
                                                            let btn_lbl = if item.is_url {
                                                                "Tarayıcıda Aç"
                                                            } else {
                                                                "Aç"
                                                            };
                                                            if cosmic_accent_button(
                                                                ui, &t, btn_lbl,
                                                            )
                                                            .clicked()
                                                            {
                                                                open_transfer_target = Some((
                                                                    item.path_or_url.clone(),
                                                                    item.is_url,
                                                                ));
                                                            }
                                                            if !item.is_url
                                                                && cosmic_std_button(
                                                                    ui,
                                                                    &t,
                                                                    "Klasörde Göster",
                                                                )
                                                                .clicked()
                                                            {
                                                                reveal_transfer_target =
                                                                    Some(item.path_or_url.clone());
                                                            }
                                                        }
                                                        _ => {}
                                                    }
                                                });
                                            });
                                        ui.add_space(6.0);
                                    }

                                    ui.add_space(6.0);
                                    ui.separator();
                                    ui.add_space(6.0);

                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "📋 Pano Geçmişi ({})",
                                                self.clipboard_history.len()
                                            ))
                                            .color(t.primary_on)
                                            .strong(),
                                        );
                                        if !self.clipboard_history.is_empty() {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if cosmic_std_button(ui, &t, "Temizle")
                                                        .clicked()
                                                    {
                                                        self.clipboard_history.clear();
                                                    }
                                                },
                                            );
                                        }
                                    });
                                    ui.add_space(4.0);

                                    if self.clipboard_history.is_empty() {
                                        ui.label(
                                            RichText::new("Eşitlenen pano metinleri burada birikir.")
                                                .size(11.5)
                                                .color(t.muted_text()),
                                        );
                                    } else {
                                        for entry in &self.clipboard_history {
                                            egui::Frame::none()
                                                .fill(t.secondary_base)
                                                .rounding(Rounding::same(t.radius_s))
                                                .inner_margin(Margin::same(8.0))
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    let dir_lbl = if entry.from_phone {
                                                        format!("{} → PC", entry.peer_name)
                                                    } else {
                                                        format!("PC → {}", entry.peer_name)
                                                    };
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(dir_lbl)
                                                                .size(11.0)
                                                                .color(t.accent_base)
                                                                .strong(),
                                                        );
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.label(
                                                                    RichText::new(format_time(
                                                                        entry.date_ms,
                                                                    ))
                                                                    .size(10.5)
                                                                    .color(t.muted_text()),
                                                                );
                                                            },
                                                        );
                                                    });
                                                    let preview: String =
                                                        entry.text.chars().take(90).collect();
                                                    ui.label(
                                                        RichText::new(preview)
                                                            .size(12.0)
                                                            .color(t.secondary_on),
                                                    );
                                                    ui.add_space(3.0);
                                                    ui.horizontal(|ui| {
                                                        if cosmic_std_button(ui, &t, "Kopyala")
                                                            .clicked()
                                                        {
                                                            copy_from_clip_hist =
                                                                Some(entry.text.clone());
                                                        }
                                                        if cosmic_std_button(
                                                            ui,
                                                            &t,
                                                            "Telefona Gönder",
                                                        )
                                                        .clicked()
                                                        {
                                                            let _ = self.cmd_tx.send(
                                                                UiCommand::SendClipboard(
                                                                    entry.text.clone(),
                                                                ),
                                                            );
                                                        }
                                                    });
                                                });
                                            ui.add_space(4.0);
                                        }
                                    }
                                });

                                if let Some((target, is_url)) = open_transfer_target {
                                    match media::open_external(&target) {
                                        Ok(()) => self.show_toast(if is_url {
                                            "🌐 Tarayıcıda açılıyor..."
                                        } else {
                                            "📄 Dosya açılıyor..."
                                        }),
                                        Err(e) => {
                                            self.show_toast(format!("Açılamadı: {}", e));
                                            self.logs.push(format!("Açma hatası: {}", e));
                                        }
                                    }
                                }
                                if let Some(target) = reveal_transfer_target {
                                    match media::reveal_in_folder(&target) {
                                        Ok(_) => self.show_toast("📁 Klasörde gösteriliyor"),
                                        Err(e) => {
                                            self.show_toast(format!("Klasör açılamadı: {}", e));
                                            self.logs.push(format!("Klasörde göster hatası: {}", e));
                                        }
                                    }
                                }
                            }
                            NavSection::Remote => {
                                self.render_remote_sidebar(ctx, ui, &t);
                            }
                            NavSection::Settings => {
                                egui::ScrollArea::vertical().show(ui, |ui| {
                                    let mut cfg_changed = false;

                                    ui.label(
                                        RichText::new("Genel & Akıllı Özellikler")
                                            .color(t.primary_on)
                                            .strong()
                                            .size(14.0),
                                    );
                                    ui.add_space(4.0);

                                    if ui
                                        .checkbox(
                                            &mut self.config.auto_copy_otp,
                                            "Banka / Onay Kodlarını (OTP) Otomatik Kopyala",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.clipboard_sync,
                                            "Ortak Pano (PC ↔ Telefon)",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if let Some(note) = &self.last_clipboard_note {
                                        ui.label(
                                            RichText::new(note)
                                                .size(11.5)
                                                .color(t.muted_text()),
                                        );
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.desktop_notifications,
                                            "COSMIC Masaüstü Bildirimleri",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.low_battery_alert,
                                            "Telefon Düşük Pil Uyarısı (%15 altı)",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.auto_pause_media_on_call,
                                            "Gelen Aramada Medyayı Duraklat (MPRIS)",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.auto_open_shared_urls,
                                            "Paylaşılan Linkleri Otomatik Aç",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.auto_tailscale_discovery,
                                            "Otomatik Tailscale Keşfi (4.5G/5G)",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.minimize_to_tray,
                                            "Kapatınca Arka Planda Çalış (Tepsi, 0 GPU)",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.start_minimized,
                                            "Başlangıçta Sıfır-GPU Arka Plan Servisi (--daemon)",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.sound_effects_enabled,
                                            "Ping / Pil / Transfer Ses Efektleri",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.remote_lock_enabled,
                                            "Telefondan PC Ekranını Kilitleme (kdeconnect.lock)",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }

                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new("PC Cihaz Adı")
                                            .size(12.0)
                                            .color(t.muted_text()),
                                    );
                                    if ui
                                        .add(
                                            egui::TextEdit::singleline(
                                                &mut self.config.device_name,
                                            )
                                            .desired_width(ui.available_width()),
                                        )
                                        .lost_focus()
                                    {
                                        cfg_changed = true;
                                    }

                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new("İndirme Klasörü")
                                            .size(12.0)
                                            .color(t.muted_text()),
                                    );
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(
                                                    &mut self.config.download_dir,
                                                )
                                                .desired_width(
                                                    (ui.available_width() - 78.0).max(110.0),
                                                ),
                                            )
                                            .lost_focus()
                                        {
                                            cfg_changed = true;
                                        }
                                        if cosmic_std_button(ui, &t, "📂 Seç").clicked() {
                                            let _ = self.cmd_tx.send(
                                                UiCommand::PickFolderForConfig {
                                                    target: FolderPickTarget::DownloadDir,
                                                },
                                            );
                                        }
                                    });

                                    ui.add_space(8.0);
                                    ui.separator();
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new("📸 Otomatik Fotoğraf Yedekleyici (Artımlı)")
                                            .color(t.primary_on)
                                            .strong()
                                            .size(13.5),
                                    );
                                    ui.label(
                                        RichText::new(
                                            "Varsayılan olarak kapalıdır. Açıldığında ev Wi-Fi'ında telefonun DCIM/Camera klasöründeki yalnızca yeni fotoğraf/videoları kopyalar (SFTP + sshfs gerekir).",
                                        )
                                        .size(11.0)
                                        .color(t.muted_text()),
                                    );
                                    if ui
                                        .checkbox(
                                            &mut self.config.auto_photo_backup,
                                            "Ev Wi-Fi'ına Bağlanınca Otomatik Yedekle",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.photo_backup_wifi_only,
                                            "Yalnızca Yerel Wi-Fi Ağında (Tailscale 4.5G/5G'de çalışma)",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut self.config.photo_backup_include_videos,
                                            "Videoları da Yedekle (MP4/MOV)",
                                        )
                                        .changed()
                                    {
                                        cfg_changed = true;
                                    }
                                    ui.label(
                                        RichText::new("Yedekleme Klasörü")
                                            .size(12.0)
                                            .color(t.muted_text()),
                                    );
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(
                                                    &mut self.config.photo_backup_dir,
                                                )
                                                .desired_width(
                                                    (ui.available_width() - 78.0).max(110.0),
                                                ),
                                            )
                                            .lost_focus()
                                        {
                                            cfg_changed = true;
                                        }
                                        if cosmic_std_button(ui, &t, "📂 Seç").clicked() {
                                            let _ = self.cmd_tx.send(
                                                UiCommand::PickFolderForConfig {
                                                    target: FolderPickTarget::PhotoBackupDir,
                                                },
                                            );
                                        }
                                    });
                                    ui.add_space(4.0);
                                    let mut open_backup_dir = false;
                                    ui.horizontal_wrapped(|ui| {
                                        let bk_btn = if self.photo_backup_running {
                                            "⏳ Yedekleniyor..."
                                        } else {
                                            "💾 Şimdi Yedekle"
                                        };
                                        if cosmic_accent_button(ui, &t, bk_btn).clicked()
                                            && !self.photo_backup_running
                                        {
                                            let _ =
                                                self.cmd_tx.send(UiCommand::RunPhotoBackupNow);
                                        }
                                        if cosmic_std_button(ui, &t, "📁 Yedek Klasörünü Aç")
                                            .clicked()
                                        {
                                            open_backup_dir = true;
                                        }
                                    });
                                    if open_backup_dir {
                                        match media::open_folder(&self.config.photo_backup_dir) {
                                            Ok(_) => self.show_toast("📁 Yedek klasörü açıldı"),
                                            Err(e) => {
                                                self.show_toast(format!("Klasör açılamadı: {}", e));
                                            }
                                        }
                                    }
                                    if let Some(ref st) = self.photo_backup_status {
                                        ui.label(
                                            RichText::new(st)
                                                .size(11.0)
                                                .color(t.accent_base),
                                        );
                                    }

                                    ui.add_space(6.0);
                                    ui.separator();
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new("Manuel Telefon IP (Wi-Fi veya Tailscale)")
                                            .size(12.0)
                                            .color(t.muted_text()),
                                    );
                                    ui.horizontal(|ui| {
                                        let r = ui.add(
                                            egui::TextEdit::singleline(&mut self.config.manual_ip)
                                                .hint_text("192.168.1.42 veya 100.x.y.z")
                                                .desired_width(
                                                    (ui.available_width() - 78.0).max(110.0),
                                                ),
                                        );
                                        if r.lost_focus() {
                                            cfg_changed = true;
                                        }
                                        if cosmic_accent_button(ui, &t, "Bağlan").clicked() {
                                            cfg_changed = true;
                                            let _ = self.cmd_tx.send(UiCommand::ConnectManualIp(
                                                self.config.manual_ip.clone(),
                                            ));
                                        }
                                    });

                                    if cfg_changed {
                                        self.persist_config();
                                    }

                                    ui.add_space(8.0);
                                    ui.horizontal_wrapped(|ui| {
                                        if cosmic_accent_button(ui, &t, "QR & Ağ Cihazları")
                                            .clicked()
                                        {
                                            self.show_qr_modal = true;
                                            let _ =
                                                self.cmd_tx.send(UiCommand::RefreshNetworkInfo);
                                        }
                                        if cosmic_std_button(ui, &t, "Ping").clicked() {
                                            let _ = self.cmd_tx.send(UiCommand::Ping(
                                                "COSMIC'ten selam!".into(),
                                            ));
                                        }
                                        if !self.connected_peers.is_empty()
                                            && cosmic_std_button(ui, &t, "Bağlantıyı Kes").clicked()
                                        {
                                            let _ = self
                                                .cmd_tx
                                                .send(UiCommand::DisconnectPeer(None));
                                        }
                                        if cosmic_std_button(ui, &t, "Tamamen Çık").clicked() {
                                            self.flags.allow_quit.store(true, Ordering::SeqCst);
                                            self.handoff_to_daemon.store(false, Ordering::SeqCst);
                                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                        }
                                    });

                                    ui.add_space(10.0);
                                    ui.separator();
                                    ui.add_space(6.0);

                                    ui.label(
                                        RichText::new(format!(
                                            "Rehber Önbelleği ({} numara)",
                                            self.contacts.by_norm_phone.len()
                                        ))
                                        .color(t.primary_on)
                                        .strong(),
                                    );
                                    if cosmic_std_button(ui, &t, "Rehberi Şimdi Eşitle").clicked()
                                    {
                                        let _ = self.cmd_tx.send(UiCommand::SyncContacts);
                                    }

                                    ui.add_space(10.0);
                                    ui.separator();
                                    ui.add_space(6.0);

                                    ui.label(
                                        RichText::new("Sertifika Sabitleme (Güvenlik)")
                                            .color(t.primary_on)
                                            .strong()
                                            .size(14.0),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "Bu PC SHA-256: {}",
                                            short_fingerprint(&self.local_fingerprint)
                                        ))
                                        .monospace()
                                        .size(11.0)
                                        .color(t.muted_text()),
                                    );
                                    ui.add_space(6.0);

                                    if self.trusted_peers.is_empty() {
                                        ui.label(
                                            RichText::new("Henüz sabitlenmiş cihaz yok.")
                                                .color(t.muted_text())
                                                .size(12.5),
                                        );
                                    } else {
                                        let list = self.trusted_peers.clone();
                                        for peer in list {
                                            egui::Frame::none()
                                                .fill(t.secondary_base)
                                                .rounding(Rounding::same(t.radius_s))
                                                .inner_margin(Margin::same(10.0))
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.label(
                                                        RichText::new(format!("🔒 {}", peer.name))
                                                            .color(t.primary_on)
                                                            .strong(),
                                                    );
                                                    ui.label(
                                                        RichText::new(short_fingerprint(
                                                            &peer.fingerprint,
                                                        ))
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(t.muted_text()),
                                                    );
                                                    ui.add_space(4.0);
                                                    if cosmic_danger_button(
                                                        ui,
                                                        &t,
                                                        "Güveni Kaldır (Unpair)",
                                                    )
                                                    .clicked()
                                                    {
                                                        let _ = self
                                                            .cmd_tx
                                                            .send(UiCommand::Unpair(peer.device_id));
                                                    }
                                                });
                                            ui.add_space(6.0);
                                        }
                                    }
                                });
                            }
                            NavSection::Logs => {
                                egui::ScrollArea::vertical()
                                    .stick_to_bottom(true)
                                    .show(ui, |ui| {
                                        for line in &self.logs {
                                            ui.label(
                                                RichText::new(line)
                                                    .monospace()
                                                    .size(11.5)
                                                    .color(t.muted_text()),
                                            );
                                        }
                                    });
                            }
                        }
                    });
            });

        if let Some(code) = copy_from_notif {
            self.copy_text_with_toast(ctx, &code, "Kopyalandı");
        }
        if let Some(txt) = copy_from_clip_hist {
            self.copy_text_with_toast(ctx, &txt, "Panoya kopyalandı");
        }
        if let Some((peer_id, reply_id, message)) = reply_to_send {
            let _ = self.cmd_tx.send(UiCommand::ReplyNotification {
                peer_id,
                reply_id,
                message,
            });
        }
        if let Some((peer_id, notif_id)) = dismiss_notif {
            if notif_id.is_empty() {
                self.notifications.retain(|n| n.peer_id != peer_id);
            } else {
                let _ = self
                    .cmd_tx
                    .send(UiCommand::DismissNotification { peer_id, notif_id });
            }
        }
        if let Some((peer_id, notif_id, action)) = action_notif {
            let _ = self.cmd_tx.send(UiCommand::TriggerNotificationAction {
                peer_id,
                notif_id,
                action,
            });
        }
        if let Some(app_name) = mute_app_clicked {
            self.toggle_mute_app(&app_name);
        }

        // 7. Ana Orta Panel (Kumanda Merkezi veya SMS Sohbeti + Mini Medya Şeridi)
        let mut copy_from_bubble: Option<String> = None;

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(t.bg_base)
                    .inner_margin(Margin {
                        left: 6.0,
                        right: 14.0,
                        top: 4.0,
                        bottom: 14.0,
                    }),
            )
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(t.primary_base)
                    .stroke(Stroke::new(1.0_f32, t.bg_divider))
                    .rounding(Rounding::same(t.radius_m))
                    .inner_margin(Margin::same(14.0))
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());

                        if self.nav == NavSection::Remote {
                            self.render_remote_center(ui, &t);
                            return;
                        }
                        if self.nav == NavSection::Settings {
                            self.render_settings_center(ui, &t);
                            return;
                        }
                        if self.nav == NavSection::Share {
                            self.render_share_center(ctx, ui, &t);
                            return;
                        }

                        // Seçili telefonda medya çalıyorsa üstte kompakt mini oynatıcı göster
                        if let Some(peer) = self.selected_peer().cloned() {
                            let rm = &peer.remote_media;
                            if !rm.player.is_empty() && (!rm.title.is_empty() || rm.is_playing) {
                                egui::Frame::none()
                                    .fill(t.secondary_base)
                                    .rounding(Rounding::same(t.radius_s))
                                    .inner_margin(Margin::symmetric(10.0, 6.0))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            let info = if rm.artist.is_empty() {
                                                format!("🎵 {}", rm.title)
                                            } else {
                                                format!("🎵 {} — {}", rm.artist, rm.title)
                                            };
                                            ui.label(
                                                RichText::new(info)
                                                    .size(12.5)
                                                    .color(t.primary_on)
                                                    .strong(),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if cosmic_std_button(ui, &t, "⏭").clicked() {
                                                        let _ = self.cmd_tx.send(
                                                            UiCommand::RemoteMediaControl {
                                                                player: rm.player.clone(),
                                                                action: "Next".into(),
                                                            },
                                                        );
                                                    }
                                                    if cosmic_accent_button(
                                                        ui,
                                                        &t,
                                                        if rm.is_playing { "⏸" } else { "▶" },
                                                    )
                                                    .clicked()
                                                    {
                                                        let _ = self.cmd_tx.send(
                                                            UiCommand::RemoteMediaControl {
                                                                player: rm.player.clone(),
                                                                action: "PlayPause".into(),
                                                            },
                                                        );
                                                    }
                                                    if cosmic_std_button(ui, &t, "⏮").clicked() {
                                                        let _ = self.cmd_tx.send(
                                                            UiCommand::RemoteMediaControl {
                                                                player: rm.player.clone(),
                                                                action: "Previous".into(),
                                                            },
                                                        );
                                                    }
                                                },
                                            );
                                        });
                                    });
                                ui.add_space(8.0);
                            }
                        }

                        let Some(selected) = self.selected_address.clone() else {
                            ui.centered_and_justified(|ui| {
                                ui.label(
                                    RichText::new(
                                        "Soldan bir SMS sohbeti seçin, 'Paylaşım' sekmesinden Galeri / Misafir QR'a bakın, 'Kumanda' sekmesinden ekran yansıtma/medya/ses yönetin veya dosya/klasör sürükleyip bırakın.",
                                    )
                                    .size(15.0)
                                    .color(t.muted_text()),
                                );
                            });
                            return;
                        };

                        let (display_title, display_phone) = self.display_name(&selected);
                        let thread_id = self
                            .conversations
                            .get(&selected)
                            .and_then(|c| c.thread_id);

                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(&display_title)
                                        .size(17.0)
                                        .color(t.primary_on)
                                        .strong(),
                                );
                                if let Some(phone) = display_phone {
                                    ui.label(
                                        RichText::new(phone)
                                            .size(12.0)
                                            .color(t.muted_text()),
                                    );
                                }
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if let Some(tid) = thread_id {
                                        if cosmic_std_button(ui, &t, "Geçmişi Yükle").clicked() {
                                            let _ = self
                                                .cmd_tx
                                                .send(UiCommand::RequestConversation(tid));
                                        }
                                    }
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.chat_search_query)
                                            .hint_text("Sohbette ara...")
                                            .desired_width(160.0),
                                    );
                                },
                            );
                        });

                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);

                        let quick_row_h = if self.config.quick_replies.is_empty() {
                            0.0
                        } else {
                            30.0
                        };
                        let input_area_height = 48.0 + quick_row_h;
                        let messages_height =
                            (ui.available_height() - input_area_height - 16.0).max(80.0);

                        let chat_q = self.chat_search_query.trim().to_lowercase();
                        let mut req_mms: Option<(i64, String)> = None;

                        egui::ScrollArea::vertical()
                            .max_height(messages_height)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                if let Some(conv) = self.conversations.get(&selected) {
                                    for msg in &conv.messages {
                                        if !chat_q.is_empty()
                                            && !msg.body.to_lowercase().contains(&chat_q)
                                        {
                                            continue;
                                        }
                                        let (align, bubble_bg, text_col) = if msg.is_outgoing {
                                            (egui::Align::RIGHT, t.accent_base, t.accent_on)
                                        } else {
                                            (egui::Align::LEFT, t.secondary_base, t.secondary_on)
                                        };

                                        ui.with_layout(egui::Layout::top_down(align), |ui| {
                                            egui::Frame::none()
                                                .fill(bubble_bg)
                                                .rounding(Rounding::same(t.radius_m))
                                                .inner_margin(Margin::symmetric(13.0, 9.0))
                                                .show(ui, |ui| {
                                                    ui.set_max_width(460.0);
                                                    if !msg.body.is_empty() {
                                                        ui.label(
                                                            RichText::new(&msg.body)
                                                                .color(text_col)
                                                                .size(14.0),
                                                        );
                                                    }
                                                    for att in &msg.attachments {
                                                        let icon = if att
                                                            .mime_type
                                                            .starts_with("image/")
                                                        {
                                                            "🖼"
                                                        } else if att
                                                            .mime_type
                                                            .starts_with("video/")
                                                        {
                                                            "🎬"
                                                        } else {
                                                            "📎"
                                                        };
                                                        if cosmic_std_button(
                                                            ui,
                                                            &t,
                                                            &format!(
                                                                "{} MMS Eki ({}) — İndir & Aç",
                                                                icon, att.mime_type
                                                            ),
                                                        )
                                                        .clicked()
                                                        {
                                                            req_mms = Some((
                                                                att.part_id,
                                                                att.unique_identifier.clone(),
                                                            ));
                                                        }
                                                    }
                                                    let ts = format_time(msg.date_ms);
                                                    if !ts.is_empty() {
                                                        ui.label(
                                                            RichText::new(ts).size(10.5).color(
                                                                blend(text_col, bubble_bg, 0.38),
                                                            ),
                                                        );
                                                    }
                                                });

                                            if let Some(code) = &msg.otp_code {
                                                ui.add_space(3.0);
                                                if cosmic_accent_button(
                                                    ui,
                                                    &t,
                                                    &format!("📋 Kodu Kopyala: {}", code),
                                                )
                                                .clicked()
                                                {
                                                    copy_from_bubble = Some(code.clone());
                                                }
                                            }
                                        });
                                        ui.add_space(8.0);
                                    }
                                }
                            });

                        if let Some((part_id, unique_identifier)) = req_mms {
                            let _ = self.cmd_tx.send(UiCommand::RequestSmsAttachment {
                                part_id,
                                unique_identifier,
                            });
                        }

                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);

                        if !self.config.quick_replies.is_empty() {
                            let mut pick_reply: Option<String> = None;
                            ui.horizontal_wrapped(|ui| {
                                for r in self.config.quick_replies.iter().take(4) {
                                    let short: String = r.chars().take(26).collect();
                                    let lbl = if r.chars().count() > 26 {
                                        format!("⚡ {}…", short)
                                    } else {
                                        format!("⚡ {}", short)
                                    };
                                    if cosmic_std_button(ui, &t, &lbl)
                                        .on_hover_text(r)
                                        .clicked()
                                    {
                                        pick_reply = Some(r.clone());
                                    }
                                }
                            });
                            if let Some(txt) = pick_reply {
                                self.compose_input = txt;
                            }
                            ui.add_space(4.0);
                        }

                        ui.horizontal(|ui| {
                            let text_edit = egui::TextEdit::singleline(&mut self.compose_input)
                                .hint_text("SMS mesajınızı yazın ve Enter'a basın...")
                                .desired_width(ui.available_width() - 94.0);
                            let resp = ui.add(text_edit);
                            let enter_pressed = resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));

                            if cosmic_accent_button(ui, &t, "  Gönder  ").clicked()
                                || enter_pressed
                            {
                                self.send_current_sms();
                                resp.request_focus();
                            }
                        });
                    });
            });

        if let Some(code) = copy_from_bubble {
            self.copy_text_with_toast(ctx, &code, "Kopyalandı");
        }

        // 8. QR & Ağ Cihazları Penceresi
        self.render_qr_window(ctx, &t);

        // 9. Sürükle-Bırak Dosya Katmanı (Overlay)
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let screen = ctx.screen_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop_overlay"),
            ));
            painter.rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            painter.rect_stroke(
                screen.shrink(24.0),
                Rounding::same(t.radius_l),
                Stroke::new(3.0_f32, t.accent_base),
            );
            painter.text(
                screen.center(),
                egui::Align2::CENTER_CENTER,
                "📤 Telefona göndermek için dosya veya klasörleri buraya bırakın (klasörler otomatik ZIP olur)",
                egui::FontId::proportional(20.0),
                t.accent_base,
            );
        }
    }
}

fn run_headless_daemon(cli: CliOptions) {
    let flags = AppFlags {
        clipboard_enabled: Arc::new(AtomicBool::new(true)),
        desktop_notifications: Arc::new(AtomicBool::new(true)),
        auto_copy_otp: Arc::new(AtomicBool::new(true)),
        auto_pause_media: Arc::new(AtomicBool::new(true)),
        auto_open_urls: Arc::new(AtomicBool::new(false)),
        auto_tailscale: Arc::new(AtomicBool::new(true)),
        window_visible: Arc::new(AtomicBool::new(false)),
        allow_quit: Arc::new(AtomicBool::new(false)),
    };

    let (daemon_tx, daemon_rx) = std_mpsc::channel::<DaemonAction>();
    let (cmd_tx, ev_rx) =
        spawn_network_thread(egui::Context::default(), flags, Some(daemon_tx));

    let mut pending_cmds = cli.commands;
    let mut has_paired_peer = false;

    loop {
        while let Ok(ev) = ev_rx.try_recv() {
            match ev {
                NetEvent::ShowWindowRequested => {
                    ipc::remove_socket_file();
                    let _ = ipc::spawn_relaunch(&["--wait-handoff"]);
                    std::process::exit(0);
                }
                NetEvent::SessionsUpdated { peers, .. } if peers.iter().any(|p| p.pinned) => {
                    has_paired_peer = true;
                }
                _ => {}
            }
        }

        if has_paired_peer && !pending_cmds.is_empty() {
            for cmd in std::mem::take(&mut pending_cmds) {
                match cmd {
                    IpcCommand::ShowWindow => {
                        ipc::remove_socket_file();
                        let _ = ipc::spawn_relaunch(&["--wait-handoff"]);
                        std::process::exit(0);
                    }
                    IpcCommand::SendFiles(paths) => {
                        for p in paths {
                            let _ = cmd_tx.send(UiCommand::SendFile(PathBuf::from(p)));
                        }
                    }
                    IpcCommand::SendUrl(u) => {
                        let _ = cmd_tx.send(UiCommand::SendUrl(u));
                    }
                    IpcCommand::RingPhone => {
                        let _ = cmd_tx.send(UiCommand::FindMyPhone);
                    }
                    IpcCommand::SendClipboard => {
                        let _ = cmd_tx.send(UiCommand::SendCurrentClipboard);
                    }
                    IpcCommand::TakePhoto => {
                        let _ = cmd_tx.send(UiCommand::RequestPhonePhoto);
                    }
                    IpcCommand::TakeScreenshot { region } => {
                        let _ = cmd_tx.send(UiCommand::SendScreenshot { region });
                    }
                    IpcCommand::NotifyPhone { message } => {
                        let _ = cmd_tx.send(UiCommand::Ping(message));
                    }
                    IpcCommand::MirrorScreen { wireless } => {
                        let _ = cmd_tx.send(UiCommand::LaunchScrcpy { wireless });
                    }
                }
            }
        }

        match daemon_rx.recv_timeout(std::time::Duration::from_millis(120)) {
            Ok(DaemonAction::OpenGui) => {
                ipc::remove_socket_file();
                let _ = ipc::spawn_relaunch(&["--wait-handoff"]);
                std::process::exit(0);
            }
            Ok(DaemonAction::Quit) | Err(std_mpsc::RecvTimeoutError::Disconnected) => {
                ipc::remove_socket_file();
                std::process::exit(0);
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn main() -> eframe::Result<()> {
    let cli = ipc::parse_cli_args(std::env::args());

    if cli.wait_handoff {
        ipc::wait_for_handoff_release(std::time::Duration::from_millis(2500));
    }

    // Zaten çalışan bir örnek varsa (daemon veya GUI) komutları iletip ikinci örnek açmadan çık
    if ipc::try_forward_to_running_instance(&cli.commands, !cli.daemon_mode) {
        return Ok(());
    }

    // Gerçek sıfır-GPU arka plan servisi (--daemon / --minimized): pencere ve GPU bağlamı açmadan çalışır
    if cli.daemon_mode {
        run_headless_daemon(cli);
        return Ok(());
    }

    let icon = egui::IconData {
        rgba: WINDOW_ICON_RGBA.to_vec(),
        width: 64,
        height: 64,
    };

    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([1100.0, 720.0])
        .with_min_inner_size([760.0, 500.0])
        .with_icon(icon)
        .with_app_id("kdeconnect-rs");

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let handoff_to_daemon = Arc::new(AtomicBool::new(false));
    let handoff_clone = handoff_to_daemon.clone();

    let res = eframe::run_native(
        "KDE Connect (COSMIC)",
        options,
        Box::new(move |cc| Ok(Box::new(KdeConnectApp::new(cc, cli, handoff_clone)))),
    );

    ipc::remove_socket_file();
    if handoff_to_daemon.load(Ordering::SeqCst) {
        let _ = ipc::spawn_relaunch(&["--daemon", "--wait-handoff"]);
    }
    // Arka plan ağ soketlerinin (1716/TCP, 1716/UDP) devredilen --daemon tarafından anında alınması için temiz çıkış
    if res.is_ok() {
        std::process::exit(0);
    }
    res
}
