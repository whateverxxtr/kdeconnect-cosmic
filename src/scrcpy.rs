use crate::system_ops::command_exists;
use anyhow::{anyhow, Result};
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct ScrcpyOptions {
    pub wireless: bool,
    pub peer_ip: Option<String>,
    pub peer_name: Option<String>,
    pub audio: bool,
    pub turn_screen_off: bool,
    pub max_size: u32,
    pub max_fps: u32,
}

impl Default for ScrcpyOptions {
    fn default() -> Self {
        Self {
            wireless: false,
            peer_ip: None,
            peer_name: None,
            audio: true,
            turn_screen_off: false,
            max_size: 1600,
            max_fps: 60,
        }
    }
}

pub fn scrcpy_available() -> bool {
    command_exists("scrcpy")
}

/// `adb devices` çıktısından bağlı cihaz seri numaralarını listeler.
pub fn parse_adb_devices(output: &str) -> Vec<String> {
    output
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let serial = parts.next()?;
            let state = parts.next()?;
            if state == "device" {
                Some(serial.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn adb_devices() -> Vec<String> {
    if !command_exists("adb") {
        return Vec::new();
    }
    Command::new("adb")
        .arg("devices")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| parse_adb_devices(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}

/// Telefon ekranını `scrcpy` ile USB veya mevcut Wi-Fi/Tailscale IP üzerinden yansıtır.
pub fn launch_scrcpy(opts: &ScrcpyOptions) -> Result<String> {
    if !scrcpy_available() {
        return Err(anyhow!(
            "scrcpy kurulu değil. CachyOS/Arch için: sudo pacman -S scrcpy android-tools"
        ));
    }

    let title = match &opts.peer_name {
        Some(n) if !n.trim().is_empty() => format!("KDE Connect — {}", n.trim()),
        _ => "KDE Connect — Telefon Ekranı".to_string(),
    };

    let mut args: Vec<String> = vec![
        "--window-title".into(),
        title,
        "--stay-awake".into(),
    ];

    if opts.max_size >= 480 {
        args.push("--max-size".into());
        args.push(opts.max_size.to_string());
    }
    if opts.max_fps >= 15 {
        args.push("--max-fps".into());
        args.push(opts.max_fps.to_string());
    }
    if !opts.audio {
        args.push("--no-audio".into());
    }
    if opts.turn_screen_off {
        args.push("--turn-screen-off".into());
    }

    let mode_desc = if opts.wireless {
        if let Some(ip) = opts.peer_ip.as_deref().filter(|s| !s.trim().is_empty()) {
            let devices = adb_devices();
            let existing = devices
                .iter()
                .find(|d| d.starts_with(&format!("{}:", ip)))
                .cloned();

            if let Some(serial) = existing {
                args.push("-s".into());
                args.push(serial.clone());
                format!("kablosuz ({})", serial)
            } else if command_exists("adb") {
                let target = format!("{}:5555", ip);
                let conn = Command::new("adb")
                    .args(["connect", &target])
                    .output()
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase())
                    .unwrap_or_default();
                if conn.contains("connected") {
                    args.push("-s".into());
                    args.push(target.clone());
                    format!("kablosuz ({})", target)
                } else {
                    args.push(format!("--tcpip={}", ip));
                    format!("kablosuz tcpip ({})", ip)
                }
            } else {
                args.push(format!("--tcpip={}", ip));
                format!("kablosuz ({})", ip)
            }
        } else {
            args.push("--tcpip".into());
            "kablosuz (otomatik)".to_string()
        }
    } else {
        "USB / varsayılan ADB".to_string()
    };

    Command::new("scrcpy")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| anyhow!("scrcpy başlatılamadı: {e}"))?;

    Ok(format!("Telefon ekran yansıtma başlatıldı ({}).", mode_desc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_adb_devices_list() {
        let sample = "List of devices attached\nR58M1234ABC\tdevice\n192.168.1.44:5555\tdevice\nemulator-5554\toffline\n";
        let devs = parse_adb_devices(sample);
        assert_eq!(devs, vec!["R58M1234ABC", "192.168.1.44:5555"]);
    }
}
