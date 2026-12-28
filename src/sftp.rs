use serde_json::Value;
use std::fs;
use std::io::Write;
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SftpFolder {
    pub name: String,
    pub remote_path: String,
    pub uri: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SftpSessionInfo {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub folders: Vec<SftpFolder>,
    pub local_mount: Option<String>,
    pub error_message: Option<String>,
}

fn format_sftp_uri(user: &str, host: &str, port: u16, remote_path: &str) -> String {
    let clean_path = if remote_path.starts_with('/') {
        remote_path.to_string()
    } else {
        format!("/{}", remote_path)
    };
    let host_part = if host.contains(':') && !host.starts_with('[') {
        format!("[{}]", host)
    } else {
        host.to_string()
    };
    format!("sftp://{}@{}:{}{}", user, host_part, port, clean_path)
}

/// Telefondan gelen `kdeconnect.sftp` paketini ayrıştırır.
pub fn parse_sftp_packet(body: &Value, fallback_ip: IpAddr) -> SftpSessionInfo {
    if let Some(err) = body["errorMessage"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        return SftpSessionInfo {
            error_message: Some(err.trim().to_string()),
            ..Default::default()
        };
    }

    let host = body["ip"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| fallback_ip.to_string());
    let port = body["port"].as_u64().unwrap_or(1739) as u16;
    let user = body["user"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("kdeconnect")
        .to_string();
    let password = body["password"].as_str().unwrap_or_default().to_string();

    let mut folders = Vec::new();
    if let Some(paths) = body["multiPaths"].as_array() {
        let names = body["pathNames"].as_array();
        for (idx, pval) in paths.iter().enumerate() {
            if let Some(rpath) = pval.as_str().filter(|s| !s.trim().is_empty()) {
                let label = names
                    .and_then(|arr| arr.get(idx))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(rpath)
                    .to_string();
                let uri = format_sftp_uri(&user, &host, port, rpath);
                folders.push(SftpFolder {
                    name: label,
                    remote_path: rpath.to_string(),
                    uri,
                });
            }
        }
    }

    if folders.is_empty() {
        let single_path = body["path"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("/storage/emulated/0");
        folders.push(SftpFolder {
            name: "Telefon Hafızası".to_string(),
            remote_path: single_path.to_string(),
            uri: format_sftp_uri(&user, &host, port, single_path),
        });
    }

    SftpSessionInfo {
        host,
        port,
        user,
        password,
        folders,
        local_mount: None,
        error_message: None,
    }
}

fn command_exists(bin: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {} >/dev/null 2>&1", bin)])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn sanitize_segment(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(28)
        .collect();
    if s.is_empty() {
        "telefon".to_string()
    } else {
        s
    }
}

fn mount_base_dir(peer_name: &str, folder_name: &str) -> PathBuf {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            PathBuf::from(home).join(".cache")
        });
    base.join("kdeconnect-sftp")
        .join(sanitize_segment(peer_name))
        .join(sanitize_segment(folder_name))
}

/// Telefon SFTP klasörünü `sshfs` (varsa yerel FUSE klasörü olarak) veya `gio mount` + `xdg-open` ile açar.
pub fn open_sftp_folder(
    peer_name: &str,
    info: &SftpSessionInfo,
    folder: &SftpFolder,
) -> Result<String, String> {
    mount_sftp_folder_inner(peer_name, info, folder, true)
}

/// Telefon SFTP klasörünü dosya yöneticisi açmadan arka planda bağlar.
pub fn mount_sftp_folder_silent(
    peer_name: &str,
    info: &SftpSessionInfo,
    folder: &SftpFolder,
) -> Result<String, String> {
    mount_sftp_folder_inner(peer_name, info, folder, false)
}

fn try_sshfs_mount(
    remote_spec: &str,
    mount_str: &str,
    port: u16,
    password: &str,
    extra_opts: &str,
) -> Result<(), String> {
    let mut opts = String::from(
        "password_stdin,StrictHostKeyChecking=no,UserKnownHostsFile=/dev/null,reconnect,ServerAliveInterval=15,ConnectTimeout=8",
    );
    if !extra_opts.is_empty() {
        opts.push(',');
        opts.push_str(extra_opts);
    }

    let mut child = Command::new("sshfs")
        .args([
            remote_spec,
            mount_str,
            "-p",
            &port.to_string(),
            "-o",
            &opts,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("sshfs başlatılamadı: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = writeln!(stdin, "{}", password);
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("sshfs beklenemedi: {e}"))?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            format!("sshfs çıkış kodu: {:?}", output.status.code())
        } else {
            stderr
        })
    }
}

fn mount_sftp_folder_inner(
    peer_name: &str,
    info: &SftpSessionInfo,
    folder: &SftpFolder,
    open_file_manager: bool,
) -> Result<String, String> {
    let mut sshfs_err: Option<String> = None;

    // 1. sshfs kuruluysa doğrudan yerel dizine bağla (tüm COSMIC uygulamalarında şifresiz çalışır)
    if command_exists("sshfs") && !info.password.is_empty() {
        let mount_dir = mount_base_dir(peer_name, &folder.name);
        let _ = fs::create_dir_all(&mount_dir);
        let mount_str = mount_dir.to_string_lossy().into_owned();

        // Zaten bağlı değilse bağla
        let already_mounted = Command::new("mountpoint")
            .args(["-q", &mount_str])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

        if already_mounted {
            if open_file_manager {
                let _ = crate::media::open_folder(&mount_str);
            }
            return Ok(mount_str);
        }

        let remote_spec = format!("{}@{}:{}", info.user, info.host, folder.remote_path);
        // Arch / CachyOS OpenSSH 9+ istemcileri Android Apache MINA SSHD ile ssh-rsa anahtarlarını kabul etsin diye önce uyumluluk bayraklarıyla dene
        let mounted = try_sshfs_mount(
            &remote_spec,
            &mount_str,
            info.port,
            &info.password,
            "HostKeyAlgorithms=+ssh-rsa,PubkeyAcceptedAlgorithms=+ssh-rsa",
        )
        .or_else(|_| try_sshfs_mount(&remote_spec, &mount_str, info.port, &info.password, ""));

        match mounted {
            Ok(()) => {
                if open_file_manager {
                    let _ = crate::media::open_folder(&mount_str);
                }
                return Ok(mount_str);
            }
            Err(e) => {
                sshfs_err = Some(e);
            }
        }
    }

    // 2. GVFS / gio mount (+ isteğe bağlı dosya yöneticisi açma)
    let mut gio_mounted = false;
    if command_exists("gio") {
        if let Ok(mut child) = Command::new("gio")
            .args(["mount", &folder.uri])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                if !info.password.is_empty() {
                    let _ = writeln!(stdin, "{}", info.password);
                }
            }
            gio_mounted = child.wait().map(|s| s.success()).unwrap_or(false);
        }
    }

    if !gio_mounted {
        if let Some(err) = sshfs_err {
            return Err(format!("SFTP bağlanamadı: {}", err));
        }
    }

    if open_file_manager {
        crate::media::open_external(&folder.uri)
            .map_err(|e| format!("Dosya yöneticisi açılamadı: {e}"))?;
    }

    Ok(folder.uri.clone())
}

pub fn unmount_sftp_path(local_mount: &str) {
    if local_mount.starts_with("sftp://") {
        let _ = Command::new("gio").args(["mount", "-u", local_mount]).spawn();
    } else {
        let _ = Command::new("sh")
            .args([
                "-c",
                "fusermount3 -u \"$1\" 2>/dev/null || fusermount -u \"$1\" 2>/dev/null || umount \"$1\" 2>/dev/null",
                "--",
                local_mount,
            ])
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::Ipv4Addr;

    #[test]
    fn parses_multi_path_sftp_packet() {
        let body = json!({
            "ip": "192.168.1.42",
            "port": 1743,
            "user": "kdeconnect",
            "password": "secret_token",
            "multiPaths": ["/storage/emulated/0", "/storage/emulated/0/DCIM/Camera"],
            "pathNames": ["Tüm Dosyalar", "Kamera"]
        });
        let info = parse_sftp_packet(&body, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 99)));
        assert_eq!(info.host, "192.168.1.42");
        assert_eq!(info.port, 1743);
        assert_eq!(info.password, "secret_token");
        assert_eq!(info.folders.len(), 2);
        assert_eq!(info.folders[1].name, "Kamera");
        assert_eq!(
            info.folders[1].uri,
            "sftp://kdeconnect@192.168.1.42:1743/storage/emulated/0/DCIM/Camera"
        );
    }
}
