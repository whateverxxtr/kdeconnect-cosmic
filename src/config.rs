use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCommandEntry {
    pub id: String,
    pub name: String,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub device_name: String,
    pub clipboard_sync: bool,
    pub desktop_notifications: bool,
    pub minimize_to_tray: bool,
    pub auto_copy_otp: bool,
    pub auto_pause_media_on_call: bool,
    pub auto_open_shared_urls: bool,
    pub auto_tailscale_discovery: bool,
    pub low_battery_alert: bool,
    pub high_battery_alert: bool,
    pub high_battery_threshold: i32,
    pub remote_input_enabled: bool,
    pub pointer_sensitivity: f32,
    pub remote_commands_enabled: bool,
    pub remote_lock_enabled: bool,
    pub system_volume_enabled: bool,
    pub mpris_expose_enabled: bool,
    pub start_minimized: bool,
    pub sound_effects_enabled: bool,
    pub auto_lock_on_disconnect: bool,
    pub auto_pause_on_disconnect: bool,
    pub disconnect_grace_secs: u64,
    pub auto_mount_sftp_on_connect: bool,
    pub mute_system_on_call: bool,
    pub auto_open_received_photos: bool,
    pub scrcpy_audio: bool,
    pub scrcpy_turn_screen_off: bool,
    pub scrcpy_max_size: u32,
    pub scrcpy_max_fps: u32,
    pub auto_photo_backup: bool,
    pub photo_backup_dir: String,
    pub photo_backup_include_videos: bool,
    pub photo_backup_wifi_only: bool,
    pub quick_replies: Vec<String>,
    pub muted_apps: Vec<String>,
    pub remote_commands: Vec<RemoteCommandEntry>,
    pub manual_ip: String,
    pub download_dir: String,
}

fn default_download_dir() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let home_path = PathBuf::from(&home);
    let tr_dl = home_path.join("İndirilenler");
    if tr_dl.exists() {
        return tr_dl.to_string_lossy().into_owned();
    }
    home_path.join("Downloads").to_string_lossy().into_owned()
}

pub fn default_photo_backup_dir() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let home_path = PathBuf::from(&home);
    let tr_pic = home_path.join("Resimler");
    if tr_pic.exists() {
        return tr_pic
            .join("KDEConnect-Yedek")
            .to_string_lossy()
            .into_owned();
    }
    home_path
        .join("Pictures")
        .join("KDEConnect-Backup")
        .to_string_lossy()
        .into_owned()
}

pub fn default_quick_replies() -> Vec<String> {
    vec![
        "Şu an müsait değilim, seni arayacağım.".to_string(),
        "Toplantıdayım, birazdan döneceğim.".to_string(),
        "Yoldayım, varınca yazacağım.".to_string(),
        "Tamam, anlaştık 👍".to_string(),
    ]
}

pub fn default_remote_commands() -> Vec<RemoteCommandEntry> {
    vec![
        RemoteCommandEntry {
            id: "cmd_lock_screen".to_string(),
            name: "Ekranı Kilitle".to_string(),
            command: "loginctl lock-session".to_string(),
        },
        RemoteCommandEntry {
            id: "cmd_suspend_pc".to_string(),
            name: "Bilgisayarı Uyut".to_string(),
            command: "systemctl suspend".to_string(),
        },
        RemoteCommandEntry {
            id: "cmd_mute_toggle".to_string(),
            name: "Sesi Kapat / Aç".to_string(),
            command: "wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle || pactl set-sink-mute @DEFAULT_SINK@ toggle".to_string(),
        },
        RemoteCommandEntry {
            id: "cmd_screenshot".to_string(),
            name: "Ekran Görüntüsü Al".to_string(),
            command: "cosmic-screenshot --interactive=false || grim || xdg-open .".to_string(),
        },
        RemoteCommandEntry {
            id: "cmd_open_files".to_string(),
            name: "İndirilenler Klasörünü Aç".to_string(),
            command: "cosmic-files \"$HOME/İndirilenler\" || cosmic-files \"$HOME/Downloads\" || xdg-open \"$HOME/İndirilenler\" || xdg-open \"$HOME/Downloads\"".to_string(),
        },
    ]
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            device_name: "CachyOS-COSMIC".to_string(),
            clipboard_sync: true,
            desktop_notifications: true,
            minimize_to_tray: true,
            auto_copy_otp: true,
            auto_pause_media_on_call: true,
            auto_open_shared_urls: false,
            auto_tailscale_discovery: true,
            low_battery_alert: true,
            high_battery_alert: true,
            high_battery_threshold: 95,
            remote_input_enabled: true,
            pointer_sensitivity: 1.0,
            remote_commands_enabled: true,
            remote_lock_enabled: true,
            system_volume_enabled: true,
            mpris_expose_enabled: true,
            start_minimized: false,
            sound_effects_enabled: true,
            auto_lock_on_disconnect: false,
            auto_pause_on_disconnect: false,
            disconnect_grace_secs: 15,
            auto_mount_sftp_on_connect: false,
            mute_system_on_call: false,
            auto_open_received_photos: true,
            scrcpy_audio: true,
            scrcpy_turn_screen_off: false,
            scrcpy_max_size: 1600,
            scrcpy_max_fps: 60,
            auto_photo_backup: false,
            photo_backup_dir: default_photo_backup_dir(),
            photo_backup_include_videos: true,
            photo_backup_wifi_only: true,
            quick_replies: default_quick_replies(),
            muted_apps: Vec::new(),
            remote_commands: default_remote_commands(),
            manual_ip: String::new(),
            download_dir: default_download_dir(),
        }
    }
}

impl AppConfig {
    pub fn sanitize(&mut self) {
        if self.pointer_sensitivity <= 0.1 || self.pointer_sensitivity > 5.0 {
            self.pointer_sensitivity = 1.0;
        }
        self.high_battery_threshold = self.high_battery_threshold.clamp(80, 100);
        self.disconnect_grace_secs = self.disconnect_grace_secs.clamp(5, 120);
        self.scrcpy_max_size = self.scrcpy_max_size.clamp(480, 2560);
        self.scrcpy_max_fps = self.scrcpy_max_fps.clamp(15, 120);
        if self.photo_backup_dir.trim().is_empty() {
            self.photo_backup_dir = default_photo_backup_dir();
        }
        if self.quick_replies.is_empty() {
            self.quick_replies = default_quick_replies();
        }
    }

    pub fn load(state_dir: &Path) -> Self {
        let path = state_dir.join("config.json");
        let mut cfg: Self = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or_default();
        cfg.sanitize();
        cfg
    }

    pub fn save(&self, state_dir: &Path) {
        let path = state_dir.join("config.json");
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    pub fn default_backup_path() -> PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home).join("kdeconnect-cosmic-yedek.json")
    }

    pub fn export_backup(&self, dest: &Path) -> Result<PathBuf, String> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("JSON oluşturulamadı: {e}"))?;
        if let Some(parent) = dest.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(dest, json).map_err(|e| format!("Yedek yazılamadı: {e}"))?;
        Ok(dest.to_path_buf())
    }

    pub fn import_backup(src: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(src).map_err(|e| format!("Yedek okunamadı: {e}"))?;
        let mut cfg: Self =
            serde_json::from_str(&raw).map_err(|e| format!("Geçersiz yedek JSON: {e}"))?;
        cfg.sanitize();
        Ok(cfg)
    }

    pub fn is_app_muted(&self, app_name: &str) -> bool {
        let needle = app_name.trim();
        if needle.is_empty() {
            return false;
        }
        self.muted_apps
            .iter()
            .any(|m| m.trim().eq_ignore_ascii_case(needle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_and_imports_config_backup() {
        let mut cfg = AppConfig {
            device_name: "TestCachyOS".into(),
            high_battery_threshold: 85,
            ..Default::default()
        };
        cfg.quick_replies.push("Hemen geliyorum".into());

        let tmp = std::env::temp_dir().join("kdeconnect-cfg-backup-test.json");
        cfg.export_backup(&tmp).unwrap();
        let loaded = AppConfig::import_backup(&tmp).unwrap();
        assert_eq!(loaded.device_name, "TestCachyOS");
        assert_eq!(loaded.high_battery_threshold, 85);
        assert!(!loaded.auto_photo_backup);
        assert!(loaded.photo_backup_wifi_only);
        assert!(loaded.quick_replies.iter().any(|q| q == "Hemen geliyorum"));
        let _ = fs::remove_file(tmp);
    }
}
