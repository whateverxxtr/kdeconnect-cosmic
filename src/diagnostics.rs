use crate::ipc;
use crate::system_ops::command_exists;
use std::fs::OpenOptions;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagFixAction {
    None,
    InstallUinputRule,
    OpenUfwPorts,
    CopyInstallCmd(String),
}

#[derive(Debug, Clone)]
pub struct DiagItem {
    pub title: String,
    pub status: DiagStatus,
    pub detail: String,
    pub fix_hint: String,
    pub fix_action: DiagFixAction,
}

/// Sistem sağlığı, portlar, izinler ve isteğe bağlı araçların durumunu tek seferde tarar.
pub fn run_health_checks() -> Vec<DiagItem> {
    let mut items = Vec::new();

    // 1. /dev/uinput Touchpad & Klavye izni
    let uinput_ok = OpenOptions::new().write(true).open("/dev/uinput").is_ok();
    items.push(DiagItem {
        title: "Touchpad / Klavye (/dev/uinput)".to_string(),
        status: if uinput_ok {
            DiagStatus::Ok
        } else {
            DiagStatus::Fail
        },
        detail: if uinput_ok {
            "/dev/uinput yazılabilir — COSMIC Wayland touchpad hazır.".to_string()
        } else {
            "/dev/uinput yazma izni yok (udev kuralı gerekiyor).".to_string()
        },
        fix_hint: "Tek tıkla udev kuralı eklenebilir.".to_string(),
        fix_action: if uinput_ok {
            DiagFixAction::None
        } else {
            DiagFixAction::InstallUinputRule
        },
    });

    // 2. Güvenlik Duvarı (UFW)
    if command_exists("ufw") {
        let ufw_out = Command::new("sh")
            .args(["-c", "ufw status 2>/dev/null || true"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        if ufw_out.contains("Status: active") {
            let has_kdec = ufw_out.contains("1714:1764");
            let has_mdns = ufw_out.contains("5353");
            if has_kdec && has_mdns {
                items.push(DiagItem {
                    title: "Güvenlik Duvarı (UFW)".to_string(),
                    status: DiagStatus::Ok,
                    detail: "1714:1764 ve 5353/udp kuralları aktif.".to_string(),
                    fix_hint: String::new(),
                    fix_action: DiagFixAction::None,
                });
            } else {
                items.push(DiagItem {
                    title: "Güvenlik Duvarı (UFW)".to_string(),
                    status: DiagStatus::Warn,
                    detail: "UFW aktif ama 1714:1764 veya 5353/udp kuralı eksik olabilir."
                        .to_string(),
                    fix_hint: "Tek tıkla KDE Connect ve mDNS portlarını aç.".to_string(),
                    fix_action: DiagFixAction::OpenUfwPorts,
                });
            }
        } else {
            items.push(DiagItem {
                title: "Güvenlik Duvarı (UFW)".to_string(),
                status: DiagStatus::Ok,
                detail: "UFW devre dışı veya erişim engeli yok.".to_string(),
                fix_hint: String::new(),
                fix_action: DiagFixAction::None,
            });
        }
    } else {
        items.push(DiagItem {
            title: "Güvenlik Duvarı (UFW)".to_string(),
            status: DiagStatus::Ok,
            detail: "UFW kurulu değil (port engeli beklenmiyor).".to_string(),
            fix_hint: String::new(),
            fix_action: DiagFixAction::None,
        });
    }

    // 3. PipeWire / Sistem Sesi
    let has_pactl = command_exists("pactl");
    let has_wpctl = command_exists("wpctl");
    items.push(DiagItem {
        title: "PC Sistem Sesi (PipeWire)".to_string(),
        status: if has_pactl || has_wpctl {
            DiagStatus::Ok
        } else {
            DiagStatus::Fail
        },
        detail: match (has_pactl, has_wpctl) {
            (true, true) => "pactl ve wpctl hazır.".to_string(),
            (true, false) => "pactl hazır.".to_string(),
            (false, true) => "wpctl hazır.".to_string(),
            (false, false) => "pactl veya wpctl bulunamadı.".to_string(),
        },
        fix_hint: "sudo pacman -S pipewire-pulse wireplumber".to_string(),
        fix_action: if has_pactl || has_wpctl {
            DiagFixAction::None
        } else {
            DiagFixAction::CopyInstallCmd("sudo pacman -S pipewire-pulse wireplumber".to_string())
        },
    });

    // 4. MPRIS Medya Kontrolü
    let has_busctl = command_exists("busctl");
    let has_playerctl = command_exists("playerctl");
    items.push(DiagItem {
        title: "PC Medya Kontrolü (MPRIS)".to_string(),
        status: if has_busctl || has_playerctl {
            DiagStatus::Ok
        } else {
            DiagStatus::Warn
        },
        detail: if has_busctl {
            "busctl (systemd D-Bus) hazır.".to_string()
        } else if has_playerctl {
            "playerctl hazır.".to_string()
        } else {
            "busctl/playerctl bulunamadı.".to_string()
        },
        fix_hint: "sudo pacman -S playerctl".to_string(),
        fix_action: if has_busctl || has_playerctl {
            DiagFixAction::None
        } else {
            DiagFixAction::CopyInstallCmd("sudo pacman -S playerctl".to_string())
        },
    });

    // 5. Kablosuz Telefon Hafızası (SFTP)
    let has_sshfs = command_exists("sshfs");
    let has_gio = command_exists("gio");
    items.push(DiagItem {
        title: "Kablosuz Dosya Sistemi (SFTP)".to_string(),
        status: if has_sshfs {
            DiagStatus::Ok
        } else if has_gio {
            DiagStatus::Warn
        } else {
            DiagStatus::Fail
        },
        detail: if has_sshfs {
            "sshfs kurulu (yerel klasör olarak bağlanır).".to_string()
        } else if has_gio {
            "gio var, ancak en sorunsuz deneyim için sshfs önerilir.".to_string()
        } else {
            "sshfs ve gio bulunamadı.".to_string()
        },
        fix_hint: "sudo pacman -S sshfs".to_string(),
        fix_action: if has_sshfs {
            DiagFixAction::None
        } else {
            DiagFixAction::CopyInstallCmd("sudo pacman -S sshfs".to_string())
        },
    });

    // 6. Pano Görseli & Wayland Unicode Yazım
    let has_wl_paste = command_exists("wl-paste");
    let has_wtype = command_exists("wtype");
    items.push(DiagItem {
        title: "Wayland Pano Görseli & Türkçe Klavye".to_string(),
        status: if has_wl_paste && has_wtype {
            DiagStatus::Ok
        } else {
            DiagStatus::Warn
        },
        detail: format!(
            "wl-paste: {} · wtype: {}",
            if has_wl_paste { "OK" } else { "eksik" },
            if has_wtype { "OK" } else { "eksik" }
        ),
        fix_hint: "sudo pacman -S wl-clipboard wtype".to_string(),
        fix_action: if has_wl_paste && has_wtype {
            DiagFixAction::None
        } else {
            DiagFixAction::CopyInstallCmd("sudo pacman -S wl-clipboard wtype".to_string())
        },
    });

    // 7. Ekran Görüntüsü Aracı
    let has_ss = command_exists("grim")
        || command_exists("cosmic-screenshot")
        || command_exists("spectacle")
        || command_exists("scrot");
    items.push(DiagItem {
        title: "Anında Ekran Görüntüsü".to_string(),
        status: if has_ss {
            DiagStatus::Ok
        } else {
            DiagStatus::Warn
        },
        detail: if command_exists("grim") && command_exists("slurp") {
            "grim + slurp hazır (tam ekran ve bölge seçimi).".to_string()
        } else if command_exists("cosmic-screenshot") {
            "cosmic-screenshot hazır.".to_string()
        } else if has_ss {
            "Sistem ekran görüntüsü aracı hazır.".to_string()
        } else {
            "grim/slurp veya cosmic-screenshot bulunamadı.".to_string()
        },
        fix_hint: "sudo pacman -S grim slurp".to_string(),
        fix_action: if command_exists("grim") && command_exists("slurp") {
            DiagFixAction::None
        } else {
            DiagFixAction::CopyInstallCmd("sudo pacman -S grim slurp".to_string())
        },
    });

    // 8. Ekran Kilitleme (loginctl)
    let has_loginctl = command_exists("loginctl");
    items.push(DiagItem {
        title: "Uzaktan Ekran Kilitleme (loginctl)".to_string(),
        status: if has_loginctl {
            DiagStatus::Ok
        } else {
            DiagStatus::Warn
        },
        detail: if has_loginctl {
            "loginctl hazır (telefondan kilitleme & uzaklaşınca kilit).".to_string()
        } else {
            "loginctl bulunamadı.".to_string()
        },
        fix_hint: String::new(),
        fix_action: DiagFixAction::None,
    });

    // 9. Tek Örnek IPC Soketi
    let sock = ipc::socket_path();
    let sock_ok = sock.exists();
    items.push(DiagItem {
        title: "Tek Örnek IPC / Sağ Tık Desteği".to_string(),
        status: if sock_ok {
            DiagStatus::Ok
        } else {
            DiagStatus::Warn
        },
        detail: if sock_ok {
            format!("Aktif: {}", sock.display())
        } else {
            "Soket henüz oluşturulmadı (uygulama açılırken oluşur).".to_string()
        },
        fix_hint: String::new(),
        fix_action: DiagFixAction::None,
    });

    // 10. Ekran Yansıtma (scrcpy)
    let has_scrcpy = command_exists("scrcpy");
    let has_adb = command_exists("adb");
    items.push(DiagItem {
        title: "Telefon Ekran Yansıtma (scrcpy)".to_string(),
        status: if has_scrcpy {
            DiagStatus::Ok
        } else {
            DiagStatus::Warn
        },
        detail: if has_scrcpy && has_adb {
            "scrcpy ve adb hazır (USB + kablosuz yansıtma).".to_string()
        } else if has_scrcpy {
            "scrcpy hazır (kablosuz için android-tools önerilir).".to_string()
        } else {
            "scrcpy kurulu değil (isteğe bağlı ekran yansıtma).".to_string()
        },
        fix_hint: "sudo pacman -S scrcpy android-tools".to_string(),
        fix_action: if has_scrcpy && has_adb {
            DiagFixAction::None
        } else {
            DiagFixAction::CopyInstallCmd("sudo pacman -S scrcpy android-tools".to_string())
        },
    });

    // 11. Galeri Önizleme (JPEG/WebP -> PNG dönüştürücü)
    let has_thumb =
        command_exists("ffmpeg") || command_exists("magick") || command_exists("convert");
    items.push(DiagItem {
        title: "Fotoğraf Galerisi Önizleme (ffmpeg)".to_string(),
        status: if has_thumb {
            DiagStatus::Ok
        } else {
            DiagStatus::Warn
        },
        detail: if command_exists("ffmpeg") {
            "ffmpeg hazır (JPEG/WebP/HEIC küçük önizlemeleri aktif).".to_string()
        } else if has_thumb {
            "ImageMagick hazır.".to_string()
        } else {
            "Yalnızca PNG önizlenir; JPEG önizleme için ffmpeg önerilir.".to_string()
        },
        fix_hint: "sudo pacman -S ffmpeg".to_string(),
        fix_action: if has_thumb {
            DiagFixAction::None
        } else {
            DiagFixAction::CopyInstallCmd("sudo pacman -S ffmpeg".to_string())
        },
    });

    items
}

/// UFW üzerinde KDE Connect (1714:1764) ve mDNS (5353/udp) portlarını `pkexec` ile açar.
pub fn open_ufw_ports_via_pkexec() -> Result<(), String> {
    let script = "ufw allow 1714:1764/tcp && ufw allow 1714:1764/udp && ufw allow 5353/udp && ufw reload";
    let status = Command::new("pkexec")
        .args(["sh", "-c", script])
        .status()
        .map_err(|e| format!("pkexec çalıştırılamadı: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("UFW port açma işlemi iptal edildi veya başarısız oldu.".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_checks_return_expected_items() {
        let checks = run_health_checks();
        assert!(checks.len() >= 8);
        assert!(checks.iter().any(|c| c.title.contains("uinput")));
        assert!(checks.iter().any(|c| c.title.contains("SFTP")));
    }
}
