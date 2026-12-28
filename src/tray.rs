use crate::network::UiCommand;
use eframe::egui;
use ksni::TrayMethods;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;

const TRAY_ICON_32_RGBA: &[u8] = include_bytes!("../assets/tray_icon_32.rgba");
const TRAY_ICON_64_RGBA: &[u8] = include_bytes!("../assets/window_icon_64.rgba");

pub struct KdeConnectTray {
    pub connected_peer: Option<String>,
    pub battery: Option<(i64, bool)>,
    pub cmd_tx: mpsc::UnboundedSender<UiCommand>,
    pub ctx: egui::Context,
    pub window_visible: Arc<AtomicBool>,
    pub allow_quit: Arc<AtomicBool>,
    pub daemon_tx: Option<std::sync::mpsc::Sender<DaemonAction>>,
}

fn blend_argb_over(dst: [u8; 4], src: [u8; 4], cov: f32) -> [u8; 4] {
    let sa = (src[0] as f32 / 255.0) * cov.clamp(0.0, 1.0);
    if sa <= 0.001 {
        return dst;
    }
    let da = dst[0] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.001 {
        return [0, 0, 0, 0];
    }
    let blend_ch = |s: u8, d: u8| -> u8 {
        let v = ((s as f32 * sa) + (d as f32 * da * (1.0 - sa))) / out_a;
        v.round().clamp(0.0, 255.0) as u8
    };
    [
        (out_a * 255.0).round().clamp(0.0, 255.0) as u8,
        blend_ch(src[1], dst[1]),
        blend_ch(src[2], dst[2]),
        blend_ch(src[3], dst[3]),
    ]
}

fn make_tray_icon(rgba: &[u8], size: i32, connected: bool) -> ksni::Icon {
    let expected = (size * size * 4) as usize;
    let mut data = Vec::with_capacity(expected);

    let ring_col: [u8; 4] = [255, 20, 26, 38];
    let dot_col: [u8; 4] = if connected {
        [255, 110, 231, 155]
    } else {
        [255, 243, 114, 136]
    };

    let s = size as f32;
    let cx = s * 0.80;
    let cy = s * 0.80;
    let inner_r = s * 0.145;
    let outer_r = s * 0.195;

    for y in 0..size {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            let mut px = if idx + 3 < rgba.len() {
                // RGBA -> ksni big-endian ARGB32
                [rgba[idx + 3], rgba[idx], rgba[idx + 1], rgba[idx + 2]]
            } else {
                [0, 0, 0, 0]
            };

            let dx = (x as f32 + 0.5) - cx;
            let dy = (y as f32 + 0.5) - cy;
            let dist = (dx * dx + dy * dy).sqrt();

            if dist <= outer_r + 0.75 {
                let ring_cov = (outer_r + 0.5 - dist).clamp(0.0, 1.0);
                px = blend_argb_over(px, ring_col, ring_cov);
            }
            if dist <= inner_r + 0.75 {
                let dot_cov = (inner_r + 0.5 - dist).clamp(0.0, 1.0);
                px = blend_argb_over(px, dot_col, dot_cov);
            }

            data.extend_from_slice(&px);
        }
    }

    ksni::Icon {
        width: size,
        height: size,
        data,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonAction {
    OpenGui,
    Quit,
}

impl KdeConnectTray {
    fn toggle_window(&self) {
        if let Some(ref dtx) = self.daemon_tx {
            let _ = dtx.send(DaemonAction::OpenGui);
            return;
        }
        let was_visible = self.window_visible.load(Ordering::SeqCst);
        let next = !was_visible;
        self.window_visible.store(next, Ordering::SeqCst);
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Minimized(!next));
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Visible(next));
        if next {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        self.ctx.request_repaint();
    }

    fn show_window(&self) {
        if let Some(ref dtx) = self.daemon_tx {
            let _ = dtx.send(DaemonAction::OpenGui);
            return;
        }
        self.window_visible.store(true, Ordering::SeqCst);
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Visible(true));
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.ctx.request_repaint();
    }

    fn quit_app(&self) {
        if let Some(ref dtx) = self.daemon_tx {
            let _ = dtx.send(DaemonAction::Quit);
            return;
        }
        self.allow_quit.store(true, Ordering::SeqCst);
        self.window_visible.store(true, Ordering::SeqCst);
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Visible(true));
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        self.ctx.request_repaint();

        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(350));
            crate::ipc::remove_socket_file();
            std::process::exit(0);
        });
    }
}

impl ksni::Tray for KdeConnectTray {
    fn id(&self) -> String {
        "kdeconnect-cosmic-rs".into()
    }

    fn title(&self) -> String {
        let suffix = if self.daemon_tx.is_some() {
            " [Arka Plan]"
        } else {
            ""
        };
        match (&self.connected_peer, self.battery) {
            (Some(peer), Some((pct, chg))) if pct >= 0 => {
                let bolt = if chg { " ⚡" } else { "" };
                format!("KDE Connect — {} (%{}{}){}", peer, pct, bolt, suffix)
            }
            (Some(peer), _) => format!("KDE Connect — {}{}", peer, suffix),
            (None, _) => format!("KDE Connect — Bağlı değil{}", suffix),
        }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let connected = self.connected_peer.is_some();
        vec![
            make_tray_icon(TRAY_ICON_32_RGBA, 32, connected),
            make_tray_icon(TRAY_ICON_64_RGBA, 64, connected),
        ]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.toggle_window();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;

        let status_label = match (&self.connected_peer, self.battery) {
            (Some(peer), Some((pct, chg))) if pct >= 0 => {
                let bolt = if chg { " ⚡" } else { "" };
                format!("Bağlı: {} (%{}{})", peer, pct, bolt)
            }
            (Some(peer), _) => format!("Bağlı: {}", peer),
            (None, _) => "Durum: Bağlı cihaz yok".into(),
        };

        let has_peer = self.connected_peer.is_some();
        let window_label = if self.daemon_tx.is_some() {
            "Pencereyi Aç".into()
        } else {
            "Pencereyi Göster / Gizle".into()
        };

        vec![
            StandardItem {
                label: status_label,
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: window_label,
                activate: Box::new(|this: &mut Self| this.toggle_window()),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Panoyu Telefona Gönder".into(),
                enabled: has_peer,
                activate: Box::new(|this: &mut Self| {
                    let _ = this.cmd_tx.send(UiCommand::SendCurrentClipboard);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Bölge Ekran Görüntüsü Gönder".into(),
                enabled: has_peer,
                activate: Box::new(|this: &mut Self| {
                    let _ = this
                        .cmd_tx
                        .send(UiCommand::SendScreenshot { region: true });
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Telefonla Fotoğraf Çek".into(),
                enabled: has_peer,
                activate: Box::new(|this: &mut Self| {
                    let _ = this.cmd_tx.send(UiCommand::RequestPhonePhoto);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Telefon Ekranını Yansıt (scrcpy)".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this
                        .cmd_tx
                        .send(UiCommand::LaunchScrcpy { wireless: false });
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Telefonumu Çaldır".into(),
                enabled: has_peer,
                activate: Box::new(|this: &mut Self| {
                    let _ = this.cmd_tx.send(UiCommand::FindMyPhone);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Ağı ve Tailscale'ı Tara".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.cmd_tx.send(UiCommand::Scan);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Rehberi ve SMS'leri Yenile".into(),
                enabled: has_peer,
                activate: Box::new(|this: &mut Self| {
                    let _ = this.cmd_tx.send(UiCommand::SyncContacts);
                    let _ = this.cmd_tx.send(UiCommand::RequestConversations);
                    this.show_window();
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Çıkış".into(),
                activate: Box::new(|this: &mut Self| this.quit_app()),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub async fn spawn_tray(
    cmd_tx: mpsc::UnboundedSender<UiCommand>,
    ctx: egui::Context,
    window_visible: Arc<AtomicBool>,
    allow_quit: Arc<AtomicBool>,
    daemon_tx: Option<std::sync::mpsc::Sender<DaemonAction>>,
) -> Option<ksni::Handle<KdeConnectTray>> {
    let tray = KdeConnectTray {
        connected_peer: None,
        battery: None,
        cmd_tx,
        ctx,
        window_visible,
        allow_quit,
        daemon_tx,
    };
    tray.spawn().await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icons_have_valid_argb_buffers_and_status_dots() {
        assert_eq!(TRAY_ICON_32_RGBA.len(), 32 * 32 * 4);
        assert_eq!(TRAY_ICON_64_RGBA.len(), 64 * 64 * 4);

        let conn_32 = make_tray_icon(TRAY_ICON_32_RGBA, 32, true);
        let disc_32 = make_tray_icon(TRAY_ICON_32_RGBA, 32, false);
        assert_eq!(conn_32.data.len(), 32 * 32 * 4);
        assert_eq!(disc_32.data.len(), 32 * 32 * 4);
        assert_ne!(conn_32.data, disc_32.data);

        let conn_64 = make_tray_icon(TRAY_ICON_64_RGBA, 64, true);
        assert_eq!(conn_64.data.len(), 64 * 64 * 4);
        // Verify icon contains opaque content and transparent outer corner
        assert_eq!(conn_64.data[0], 0);
        assert!(conn_64.data.as_chunks::<4>().0.iter().any(|px| px[0] == 255));
    }
}

