use anyhow::{anyhow, Result};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct PhotoBackupState {
    pub backed_up: HashSet<String>,
    pub last_sync_ms: i64,
    pub total_backed_up: usize,
}

#[derive(Debug, Clone)]
pub struct PhotoBackupSummary {
    pub copied: usize,
    pub skipped: usize,
    pub failed: usize,
    pub bytes_copied: u64,
    pub dest_dir: PathBuf,
}

impl PhotoBackupState {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }
}

/// Tailscale (`100.64.0.0/10`) veya genel internet yerine sadece yerel ev/ofis LAN Wi-Fi IP'lerini `true` döndürür.
pub fn is_local_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let is_tailscale_cgnat = o[0] == 100 && (64..=127).contains(&o[1]);
            if is_tailscale_cgnat {
                return false;
            }
            v4.is_private() || v4.is_link_local() || v4.is_loopback()
        }
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            v6.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
        }
    }
}

fn is_backup_media(path: &Path, include_videos: bool) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let low = ext.to_ascii_lowercase();
    let is_photo = matches!(
        low.as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "heic" | "heif" | "dng"
    );
    if is_photo {
        return true;
    }
    include_videos && matches!(low.as_str(), "mp4" | "mov" | "mkv" | "3gp" | "webm")
}

fn sanitize_folder_name(raw: &str) -> String {
    let clean: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .take(36)
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        "Telefon".to_string()
    } else {
        trimmed.to_string()
    }
}

fn expand_home(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    } else if trimmed == "~" {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home);
        }
    }
    PathBuf::from(trimmed)
}

fn month_bucket(meta: &fs::Metadata) -> String {
    let secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if secs > 0 {
        if let Some(utc) = DateTime::from_timestamp(secs, 0) {
            return utc.with_timezone(&Local).format("%Y-%m").to_string();
        }
    }
    "Diger".to_string()
}

fn unique_dest_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let stem = candidate
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("medya");
    let ext = candidate.extension().and_then(|e| e.to_str());
    for idx in 1..1000 {
        let name = match ext {
            Some(e) => format!("{}_{}.{}", stem, idx, e),
            None => format!("{}_{}", stem, idx),
        };
        let p = dir.join(name);
        if !p.exists() {
            return p;
        }
    }
    dir.join(format!("{}_{}", crate::packet::now_ms(), filename))
}

/// Bağlı SFTP dizinindeki `DCIM/Camera` (veya SAF ile seçilen kamera klasörü) içindeki
/// sadece yeni fotoğraf/videoları artımlı (incremental) olarak PC'ye yedekler.
pub fn run_incremental_backup(
    mount_root: &Path,
    dest_root_raw: &str,
    peer_id: &str,
    peer_name: &str,
    include_videos: bool,
    state_path: &Path,
) -> Result<PhotoBackupSummary> {
    if !mount_root.exists() || !mount_root.is_dir() {
        return Err(anyhow!(
            "SFTP klasörü yerel olarak bağlı değil (önce telefon hafızasına izin verin)."
        ));
    }

    let dest_base = expand_home(dest_root_raw);
    let peer_dest = dest_base.join(sanitize_folder_name(peer_name));
    fs::create_dir_all(&peer_dest)?;

    let mut source_dirs: Vec<(String, PathBuf)> = Vec::new();
    for rel in [
        "DCIM/Camera",
        "Camera",
        "DCIM/Screenshots",
        "Pictures/Screenshots",
    ] {
        let p = mount_root.join(rel);
        if p.is_dir() {
            source_dirs.push((rel.to_string(), p));
        }
    }
    // Android 11+ SAF ile kullanıcı doğrudan DCIM/Camera klasörünü eklediyse kökü tara
    if source_dirs.is_empty() {
        source_dirs.push(("root".to_string(), mount_root.to_path_buf()));
    }

    let mut state = PhotoBackupState::load(state_path);
    let mut copied = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut bytes_copied = 0u64;
    let mut seen_paths = HashSet::new();

    for (rel_prefix, dir) in source_dirs {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let src = entry.path();
            if !src.is_file() || !is_backup_media(&src, include_videos) {
                continue;
            }
            if !seen_paths.insert(src.clone()) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let size = meta.len();
            if size == 0 {
                continue;
            }
            let fname = match src.file_name().and_then(|n| n.to_str()) {
                Some(n) if !n.starts_with('.') => n.to_string(),
                _ => continue,
            };

            let key = format!("{}|{}/{}|{}", peer_id, rel_prefix, fname, size);
            if state.backed_up.contains(&key) {
                skipped += 1;
                continue;
            }

            let bucket_dir = peer_dest.join(month_bucket(&meta));
            if fs::create_dir_all(&bucket_dir).is_err() {
                failed += 1;
                continue;
            }

            let direct_target = bucket_dir.join(&fname);
            if let Ok(existing_meta) = fs::metadata(&direct_target) {
                if existing_meta.len() == size {
                    state.backed_up.insert(key);
                    skipped += 1;
                    continue;
                }
            }

            let target = unique_dest_path(&bucket_dir, &fname);
            let tmp_name = format!(
                ".{}.part",
                target
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("tmp")
            );
            let tmp_path = bucket_dir.join(tmp_name);

            match fs::copy(&src, &tmp_path).and_then(|n| fs::rename(&tmp_path, &target).map(|_| n))
            {
                Ok(n) => {
                    copied += 1;
                    bytes_copied += n;
                    state.backed_up.insert(key);
                    state.total_backed_up += 1;
                    if copied.is_multiple_of(10) {
                        state.last_sync_ms = crate::packet::now_ms();
                        state.save(state_path);
                    }
                }
                Err(_) => {
                    let _ = fs::remove_file(&tmp_path);
                    failed += 1;
                }
            }
        }
    }

    state.last_sync_ms = crate::packet::now_ms();
    state.save(state_path);

    Ok(PhotoBackupSummary {
        copied,
        skipped,
        failed,
        bytes_copied,
        dest_dir: peer_dest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn distinguishes_lan_wifi_from_tailscale_ips() {
        assert!(is_local_lan_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 42))));
        assert!(is_local_lan_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))));
        assert!(!is_local_lan_ip(IpAddr::V4(Ipv4Addr::new(100, 88, 12, 34))));
        assert!(!is_local_lan_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
        assert!(is_local_lan_ip(IpAddr::V6(Ipv6Addr::new(
            0xfe80, 0, 0, 0, 0, 0, 0, 1
        ))));
    }

    #[test]
    fn incremental_backup_copies_only_new_media_and_respects_video_flag() {
        let base = std::env::temp_dir().join(format!(
            "kdeconnect-backup-test-{}",
            crate::packet::now_ms()
        ));
        let mount = base.join("mount");
        let cam = mount.join("DCIM").join("Camera");
        let dest = base.join("dest");
        let state = base.join("state.json");
        fs::create_dir_all(&cam).unwrap();
        fs::write(cam.join("IMG_001.jpg"), b"fake-jpeg-bytes").unwrap();
        fs::write(cam.join("VID_001.mp4"), b"fake-mp4-video-bytes").unwrap();
        fs::write(cam.join("notes.txt"), b"ignore-me").unwrap();

        // 1. Videolar kapalıyken sadece JPG alınmalı
        let s1 = run_incremental_backup(
            &mount,
            dest.to_str().unwrap(),
            "peer1",
            "Galaxy S22 Ultra",
            false,
            &state,
        )
        .unwrap();
        assert_eq!(s1.copied, 1);
        assert_eq!(s1.skipped, 0);
        assert_eq!(s1.failed, 0);

        // 2. Aynı klasör tekrar çalıştırılınca JPG atlanmalı, videolar açılınca sadece MP4 kopyalanmalı
        let s2 = run_incremental_backup(
            &mount,
            dest.to_str().unwrap(),
            "peer1",
            "Galaxy S22 Ultra",
            true,
            &state,
        )
        .unwrap();
        assert_eq!(s2.copied, 1);
        assert_eq!(s2.skipped, 1);

        // 3. Üçüncü çalıştırmada sıfır yeni kopya
        let s3 = run_incremental_backup(
            &mount,
            dest.to_str().unwrap(),
            "peer1",
            "Galaxy S22 Ultra",
            true,
            &state,
        )
        .unwrap();
        assert_eq!(s3.copied, 0);
        assert_eq!(s3.skipped, 2);

        let _ = fs::remove_dir_all(&base);
    }
}
