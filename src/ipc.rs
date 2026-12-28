use serde::{Deserialize, Serialize};
use std::io::Write;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IpcCommand {
    ShowWindow,
    SendFiles(Vec<String>),
    SendUrl(String),
    RingPhone,
    SendClipboard,
    TakePhoto,
    TakeScreenshot { region: bool },
    NotifyPhone { message: String },
    MirrorScreen { wireless: bool },
}

#[derive(Debug, Clone, Default)]
pub struct CliOptions {
    pub start_minimized: bool,
    pub daemon_mode: bool,
    pub wait_handoff: bool,
    pub commands: Vec<IpcCommand>,
}

pub fn socket_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("kdeconnect-rs.sock");
        }
    }
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/kdeconnect-rs-{}.sock", uid))
}

/// Çalışan yürütülebilir dosyanın gerçek yolunu döndürür (AppImage içindeyken `$APPIMAGE` önceliklidir).
pub fn relaunch_executable() -> PathBuf {
    if let Ok(appimage) = std::env::var("APPIMAGE") {
        let p = PathBuf::from(appimage);
        if p.is_file() {
            return p;
        }
    }
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("kdeconnect-rs"))
}

/// Aynı uygulamayı belirtilen bayraklarla yeni, bağımsız bir süreç olarak başlatır (GUI <-> Daemon devri).
pub fn spawn_relaunch(extra_args: &[&str]) -> std::io::Result<()> {
    let exe = relaunch_executable();
    let mut cmd = std::process::Command::new(exe);
    cmd.args(extra_args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .env_remove("APPIMAGE")
        .env_remove("APPDIR")
        .env_remove("ARGV0")
        .env_remove("OWD");
    cmd.spawn().map(|_| ())
}

/// Mevcut IPC soket dosyasını temizler (çıkış veya süreç devri sırasında).
pub fn remove_socket_file() {
    let _ = std::fs::remove_file(socket_path());
}

/// Önceki sürecin IPC soketini ve portlarını serbest bırakmasını bekler (devir yarışı önleme).
pub fn wait_for_handoff_release(timeout: std::time::Duration) {
    let path = socket_path();
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if StdUnixStream::connect(&path).is_err() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    // Önceki sürecin TCP/UDP soketlerinin çekirdekten düşmesi için kısa bekleme
    std::thread::sleep(std::time::Duration::from_millis(70));
}

/// Komut satırı argümanlarını ayrıştırır (sağ tık menüsü, global kısayol, `--daemon`, `--notify` ve `--minimized` desteği).
pub fn parse_cli_args<I, S>(args: I) -> CliOptions
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let list: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    let mut opts = CliOptions::default();
    let mut files: Vec<String> = Vec::new();
    let mut i = 1; // skip binary name

    while i < list.len() {
        match list[i].as_str() {
            "--daemon" | "-d" => {
                opts.daemon_mode = true;
                opts.start_minimized = true;
            }
            "--minimized" | "-m" => {
                opts.start_minimized = true;
                opts.daemon_mode = true;
            }
            "--wait-handoff" => {
                opts.wait_handoff = true;
            }
            "--show" => {
                opts.commands.push(IpcCommand::ShowWindow);
            }
            "--ring" => {
                opts.commands.push(IpcCommand::RingPhone);
            }
            "--send-clipboard" => {
                opts.commands.push(IpcCommand::SendClipboard);
            }
            "--take-photo" => {
                opts.commands.push(IpcCommand::TakePhoto);
            }
            "--screenshot" => {
                opts.commands
                    .push(IpcCommand::TakeScreenshot { region: false });
            }
            "--screenshot-region" => {
                opts.commands
                    .push(IpcCommand::TakeScreenshot { region: true });
            }
            "--mirror" => {
                opts.commands
                    .push(IpcCommand::MirrorScreen { wireless: false });
            }
            "--mirror-wireless" => {
                opts.commands
                    .push(IpcCommand::MirrorScreen { wireless: true });
            }
            "--notify" | "-n" => {
                if let Some(msg) = list.get(i + 1) {
                    opts.commands.push(IpcCommand::NotifyPhone {
                        message: msg.clone(),
                    });
                    i += 1;
                }
            }
            "--send-url" => {
                if let Some(url) = list.get(i + 1) {
                    opts.commands.push(IpcCommand::SendUrl(url.clone()));
                    i += 1;
                }
            }
            "--send-file" | "--send-files" => {
                while let Some(next) = list.get(i + 1) {
                    if next.starts_with("--") {
                        break;
                    }
                    files.push(next.clone());
                    i += 1;
                }
            }
            other => {
                if other.starts_with("http://") || other.starts_with("https://") {
                    opts.commands.push(IpcCommand::SendUrl(other.to_string()));
                } else if !other.starts_with('-') && Path::new(other).exists() {
                    files.push(other.to_string());
                }
            }
        }
        i += 1;
    }

    if !files.is_empty() {
        opts.commands.push(IpcCommand::SendFiles(files));
    }

    opts
}

/// Çalışan bir örnek varsa komutları Unix soketi üzerinden ona iletir ve `true` döner.
pub fn try_forward_to_running_instance(commands: &[IpcCommand], show_if_empty: bool) -> bool {
    try_forward_to_socket(&socket_path(), commands, show_if_empty)
}

pub fn try_forward_to_socket(
    sock_path: &Path,
    commands: &[IpcCommand],
    show_if_empty: bool,
) -> bool {
    let Ok(mut stream) = StdUnixStream::connect(sock_path) else {
        return false;
    };
    let to_send: Vec<IpcCommand> = if commands.is_empty() {
        if show_if_empty {
            vec![IpcCommand::ShowWindow]
        } else {
            Vec::new()
        }
    } else {
        commands.to_vec()
    };
    for cmd in &to_send {
        if let Ok(line) = serde_json::to_string(cmd) {
            if writeln!(stream, "{}", line).is_err() {
                return false;
            }
        }
    }
    let _ = stream.flush();
    true
}

/// Arka planda tek-örnek IPC Unix soket sunucusunu başlatır.
pub fn spawn_ipc_server(tx: UnboundedSender<IpcCommand>) {
    let path = socket_path();
    spawn_ipc_server_at(path, tx);
}

pub fn spawn_ipc_server_at(path: PathBuf, tx: UnboundedSender<IpcCommand>) {
    tokio::spawn(async move {
        let _ = std::fs::remove_file(&path);
        let Ok(listener) = UnixListener::bind(&path) else {
            return;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let tx_c = tx.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    if let Ok(cmd) = serde_json::from_str::<IpcCommand>(line.trim()) {
                        let _ = tx_c.send(cmd);
                    }
                    line.clear();
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn parses_cli_flags_and_multiple_files() {
        let opts = parse_cli_args([
            "kdeconnect-rs",
            "--minimized",
            "--send-file",
            "/tmp/a.txt",
            "/tmp/b.png",
            "--ring",
            "--notify",
            "Derleme bitti!",
            "--mirror-wireless",
            "--send-url",
            "https://example.com",
        ]);
        assert!(opts.start_minimized);
        assert!(opts.daemon_mode);
        let d_opts = parse_cli_args(["kdeconnect-rs", "--daemon", "--wait-handoff"]);
        assert!(d_opts.daemon_mode);
        assert!(d_opts.wait_handoff);
        assert!(opts.commands.contains(&IpcCommand::RingPhone));
        assert!(opts.commands.contains(&IpcCommand::NotifyPhone {
            message: "Derleme bitti!".into()
        }));
        assert!(opts
            .commands
            .contains(&IpcCommand::MirrorScreen { wireless: true }));
        assert!(opts
            .commands
            .contains(&IpcCommand::SendUrl("https://example.com".into())));
        assert!(opts.commands.contains(&IpcCommand::SendFiles(vec![
            "/tmp/a.txt".into(),
            "/tmp/b.png".into()
        ])));
    }

    #[tokio::test]
    async fn unix_socket_ipc_roundtrip() {
        let sock = std::env::temp_dir().join(format!(
            "kdeconnect-ipc-test-{}.sock",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        spawn_ipc_server_at(sock.clone(), tx);
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;

        assert!(try_forward_to_socket(
            &sock,
            &[IpcCommand::RingPhone, IpcCommand::TakePhoto],
            true
        ));

        let c1 = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let c2 = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(c1, IpcCommand::RingPhone);
        assert_eq!(c2, IpcCommand::TakePhoto);
        let _ = std::fs::remove_file(sock);
    }
}
