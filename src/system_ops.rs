use anyhow::{anyhow, Result};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn command_exists(bin: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {} >/dev/null 2>&1", bin)])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Mevcut oturumun kilitli olup olmadığını `loginctl` ile sorgular.
pub fn is_session_locked() -> bool {
    if !command_exists("loginctl") {
        return false;
    }
    let session_id = std::env::var("XDG_SESSION_ID").unwrap_or_else(|_| "self".to_string());
    let out = Command::new("loginctl")
        .args(["show-session", &session_id, "-p", "LockedHint", "--value"])
        .output();
    if let Ok(o) = out {
        if o.status.success() {
            let v = String::from_utf8_lossy(&o.stdout).trim().to_lowercase();
            return v == "yes" || v == "true" || v == "1";
        }
    }
    false
}

/// Bilgisayar ekranını kilitler (COSMIC / systemd-logind uyumlu).
pub fn lock_screen() -> Result<()> {
    if command_exists("loginctl") {
        let status = Command::new("loginctl").arg("lock-session").status();
        if matches!(status, Ok(s) if s.success()) {
            return Ok(());
        }
    }
    if command_exists("xdg-screensaver") {
        let status = Command::new("xdg-screensaver").arg("lock").status();
        if matches!(status, Ok(s) if s.success()) {
            return Ok(());
        }
    }
    if command_exists("swaylock") {
        let _ = Command::new("swaylock")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        return Ok(());
    }
    Err(anyhow!("Ekran kilitleme aracı bulunamadı (loginctl)."))
}

/// Bilgisayar ekran kilidini açmayı dener (`loginctl unlock-session`).
pub fn unlock_screen() -> Result<()> {
    if command_exists("loginctl") {
        let status = Command::new("loginctl").arg("unlock-session").status();
        if matches!(status, Ok(s) if s.success()) {
            return Ok(());
        }
    }
    Err(anyhow!("Ekran kilidi açılamadı (loginctl)."))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundCue {
    Ping,
    Alert,
    Done,
}

/// Arka planda bloklamadan kısa bir masaüstü ses efekti çalar.
pub fn play_sound_async(cue: SoundCue) {
    std::thread::spawn(move || {
        let (event_id, candidates): (&str, &[&str]) = match cue {
            SoundCue::Ping => (
                "bell",
                &[
                    "/usr/share/sounds/freedesktop/stereo/bell.oga",
                    "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga",
                    "/usr/share/sounds/freedesktop/stereo/message.oga",
                ],
            ),
            SoundCue::Alert => (
                "dialog-warning",
                &[
                    "/usr/share/sounds/freedesktop/stereo/dialog-warning.oga",
                    "/usr/share/sounds/freedesktop/stereo/battery-low.oga",
                    "/usr/share/sounds/freedesktop/stereo/message.oga",
                ],
            ),
            SoundCue::Done => (
                "complete",
                &[
                    "/usr/share/sounds/freedesktop/stereo/complete.oga",
                    "/usr/share/sounds/freedesktop/stereo/message.oga",
                ],
            ),
        };

        if command_exists("canberra-gtk-play") {
            let ok = Command::new("canberra-gtk-play")
                .args(["-i", event_id])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                return;
            }
        }

        let sound_file = candidates.iter().find(|p| Path::new(p).exists());
        if let Some(path) = sound_file {
            if command_exists("pw-play") {
                let _ = Command::new("pw-play")
                    .arg(path)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                return;
            }
            if command_exists("paplay") {
                let _ = Command::new("paplay")
                    .arg(path)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    });
}

/// Ekran görüntüsü alır (tam ekran veya seçili bölge) ve geçici PNG dosyasının yolunu döner.
pub fn capture_screenshot_png(region: bool) -> Result<PathBuf> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let out_path = std::env::temp_dir().join(format!("kdeconnect-screenshot-{}.png", ts));
    let out_str = out_path.to_string_lossy().into_owned();

    // 1. Wayland: grim (+ slurp for region)
    if command_exists("grim") {
        if region && command_exists("slurp") {
            let slurp_out = Command::new("slurp").output()?;
            if !slurp_out.status.success() {
                return Err(anyhow!("Bölge seçimi iptal edildi."));
            }
            let geom = String::from_utf8_lossy(&slurp_out.stdout).trim().to_string();
            if geom.is_empty() {
                return Err(anyhow!("Bölge seçilmedi."));
            }
            let st = Command::new("grim").args(["-g", &geom, &out_str]).status()?;
            if st.success() && out_path.exists() {
                return Ok(out_path);
            }
        } else {
            let st = Command::new("grim").arg(&out_str).status()?;
            if st.success() && out_path.exists() {
                return Ok(out_path);
            }
        }
    }

    // 2. COSMIC native screenshot tool
    if command_exists("cosmic-screenshot") {
        let tmp_dir = std::env::temp_dir().join(format!("kdeconnect-ss-{}", ts));
        let _ = fs::create_dir_all(&tmp_dir);
        let mut cmd = Command::new("cosmic-screenshot");
        cmd.args([
            &format!("--interactive={}", if region { "true" } else { "false" }),
            "--modal=false",
            "--notify=false",
            "--save-dir",
            &tmp_dir.to_string_lossy(),
        ]);
        let st = cmd.status();
        if matches!(st, Ok(s) if s.success()) {
            if let Ok(rd) = fs::read_dir(&tmp_dir) {
                if let Some(entry) = rd.flatten().find(|e| {
                    e.path()
                        .extension()
                        .and_then(|x| x.to_str())
                        .map(|x| x.eq_ignore_ascii_case("png"))
                        .unwrap_or(false)
                }) {
                    let _ = fs::copy(entry.path(), &out_path);
                    let _ = fs::remove_dir_all(&tmp_dir);
                    if out_path.exists() {
                        return Ok(out_path);
                    }
                }
            }
        }
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    // 3. KDE Spectacle
    if command_exists("spectacle") {
        let mut args = vec!["-b", "-n", "-o", &out_str];
        if region {
            args.push("-r");
        } else {
            args.push("-f");
        }
        let st = Command::new("spectacle").args(&args).status()?;
        if st.success() && out_path.exists() {
            return Ok(out_path);
        }
    }

    // 4. X11 scrot / gnome-screenshot
    if command_exists("gnome-screenshot") {
        let mut args = vec!["-f", &out_str];
        if region {
            args.push("-a");
        }
        let st = Command::new("gnome-screenshot").args(&args).status()?;
        if st.success() && out_path.exists() {
            return Ok(out_path);
        }
    }

    if command_exists("scrot") {
        let mut args = Vec::new();
        if region {
            args.push("-s");
        }
        args.push(&out_str);
        let st = Command::new("scrot").args(&args).status()?;
        if st.success() && out_path.exists() {
            return Ok(out_path);
        }
    }

    Err(anyhow!(
        "Ekran görüntüsü aracı bulunamadı. CachyOS/Wayland için: sudo pacman -S grim slurp"
    ))
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn collect_files_recursive(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_files_recursive(base, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

/// Bir klasörü harici araca ihtiyaç duymadan standart STORE .zip arşivine paketler.
pub fn zip_directory_to_temp(dir_path: &Path) -> Result<PathBuf> {
    if !dir_path.is_dir() {
        return Err(anyhow!("Klasör bulunamadı: {}", dir_path.display()));
    }
    let folder_name = dir_path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("klasor");

    let mut files = Vec::new();
    collect_files_recursive(dir_path, dir_path, &mut files)?;
    if files.is_empty() {
        return Err(anyhow!("Klasör boş: {}", folder_name));
    }
    if files.len() > 5000 {
        return Err(anyhow!(
            "Klasörde çok fazla dosya var ({} > 5000); lütfen önce manuel sıkıştırın.",
            files.len()
        ));
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let zip_path = std::env::temp_dir().join(format!("{}-{}.zip", folder_name, ts));
    let mut out = File::create(&zip_path)?;

    struct CentralEntry {
        name: Vec<u8>,
        crc: u32,
        size: u32,
        offset: u32,
    }

    let mut central: Vec<CentralEntry> = Vec::with_capacity(files.len());
    let mut offset: u32 = 0;

    for (rel, full_path) in files {
        let data = fs::read(&full_path)?;
        let size = u32::try_from(data.len())
            .map_err(|_| anyhow!("Dosya 4 GB ZIP sınırını aşıyor: {}", rel))?;
        let crc = crc32(&data);
        let name_bytes = format!("{}/{}", folder_name, rel).into_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| anyhow!("Dosya yolu çok uzun: {}", rel))?;

        // Local file header (30 bytes)
        let mut lfh = Vec::with_capacity(30 + name_bytes.len());
        lfh.extend_from_slice(&0x0403_4b50u32.to_le_bytes()); // signature
        lfh.extend_from_slice(&20u16.to_le_bytes()); // version needed
        lfh.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        lfh.extend_from_slice(&0u16.to_le_bytes()); // method 0 = STORE
        lfh.extend_from_slice(&0u16.to_le_bytes()); // mod time
        lfh.extend_from_slice(&0u16.to_le_bytes()); // mod date
        lfh.extend_from_slice(&crc.to_le_bytes());
        lfh.extend_from_slice(&size.to_le_bytes());
        lfh.extend_from_slice(&size.to_le_bytes());
        lfh.extend_from_slice(&name_len.to_le_bytes());
        lfh.extend_from_slice(&0u16.to_le_bytes()); // extra len
        lfh.extend_from_slice(&name_bytes);

        out.write_all(&lfh)?;
        out.write_all(&data)?;

        central.push(CentralEntry {
            name: name_bytes,
            crc,
            size,
            offset,
        });

        offset = offset
            .checked_add(lfh.len() as u32)
            .and_then(|o| o.checked_add(size))
            .ok_or_else(|| anyhow!("ZIP arşivi 4 GB sınırını aşıyor"))?;
    }

    let cd_offset = offset;
    let mut cd_size: u32 = 0;

    for e in &central {
        let name_len = e.name.len() as u16;
        let mut cdfh = Vec::with_capacity(46 + e.name.len());
        cdfh.extend_from_slice(&0x0201_4b50u32.to_le_bytes()); // signature
        cdfh.extend_from_slice(&20u16.to_le_bytes()); // version made by
        cdfh.extend_from_slice(&20u16.to_le_bytes()); // version needed
        cdfh.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        cdfh.extend_from_slice(&0u16.to_le_bytes()); // method STORE
        cdfh.extend_from_slice(&0u16.to_le_bytes()); // mod time
        cdfh.extend_from_slice(&0u16.to_le_bytes()); // mod date
        cdfh.extend_from_slice(&e.crc.to_le_bytes());
        cdfh.extend_from_slice(&e.size.to_le_bytes());
        cdfh.extend_from_slice(&e.size.to_le_bytes());
        cdfh.extend_from_slice(&name_len.to_le_bytes());
        cdfh.extend_from_slice(&0u16.to_le_bytes()); // extra len
        cdfh.extend_from_slice(&0u16.to_le_bytes()); // comment len
        cdfh.extend_from_slice(&0u16.to_le_bytes()); // disk start
        cdfh.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        cdfh.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        cdfh.extend_from_slice(&e.offset.to_le_bytes());
        cdfh.extend_from_slice(&e.name);

        out.write_all(&cdfh)?;
        cd_size += cdfh.len() as u32;
    }

    // End of central directory record (22 bytes)
    let count = central.len() as u16;
    let mut eocd = Vec::with_capacity(22);
    eocd.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes()); // disk num
    eocd.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    eocd.extend_from_slice(&count.to_le_bytes());
    eocd.extend_from_slice(&count.to_le_bytes());
    eocd.extend_from_slice(&cd_size.to_le_bytes());
    eocd.extend_from_slice(&cd_offset.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out.write_all(&eocd)?;
    out.flush()?;

    Ok(zip_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zips_directory_into_valid_zip_header_and_eocd() {
        let dir = std::env::temp_dir().join(format!(
            "kdeconnect-ziptest-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("alt")).unwrap();
        fs::write(dir.join("merhaba.txt"), b"selam dunya").unwrap();
        fs::write(dir.join("alt/not.txt"), b"12345").unwrap();

        let zip_path = zip_directory_to_temp(&dir).unwrap();
        let bytes = fs::read(&zip_path).unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"));
        assert!(bytes.windows(4).any(|w| w == b"PK\x01\x02"));
        assert!(bytes.windows(4).any(|w| w == b"PK\x05\x06"));

        let _ = fs::remove_file(zip_path);
        let _ = fs::remove_dir_all(dir);
    }
}
