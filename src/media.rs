use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaTrackState {
    pub player: String,
    pub players: Vec<String>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub is_playing: bool,
    pub pos_ms: i64,
    pub length_ms: i64,
    pub volume: i64,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_next: bool,
    pub can_prev: bool,
    pub can_seek: bool,
}

#[derive(Debug, Clone)]
pub struct LocalMprisPlayer {
    pub bus_name: String,
    pub display_name: String,
}

fn unquote_busctl_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    // Format: s "Value"
    let first_q = trimmed.find('"')?;
    let last_q = trimmed.rfind('"')?;
    if last_q <= first_q {
        return None;
    }
    Some(
        trimmed[first_q + 1..last_q]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\"),
    )
}

fn parse_busctl_bool(raw: &str) -> Option<bool> {
    let t = raw.trim();
    if t.ends_with("true") {
        Some(true)
    } else if t.ends_with("false") {
        Some(false)
    } else {
        None
    }
}

fn parse_busctl_i64(raw: &str) -> Option<i64> {
    raw.split_whitespace().last()?.parse::<i64>().ok()
}

fn parse_busctl_f64(raw: &str) -> Option<f64> {
    raw.split_whitespace().last()?.parse::<f64>().ok()
}

fn get_mpris_prop(bus_name: &str, iface: &str, prop: &str) -> Option<String> {
    let out = Command::new("busctl")
        .args([
            "--user",
            "get-property",
            bus_name,
            "/org/mpris/MediaPlayer2",
            iface,
            prop,
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Sistemde çalışan tüm yerel MPRIS medya oynatıcılarını listeler.
pub fn list_local_mpris_players() -> Vec<LocalMprisPlayer> {
    let Ok(out) = Command::new("busctl")
        .args(["--user", "list", "--no-legend"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }

    let text = String::from_utf8_lossy(&out.stdout);
    let mut players = Vec::new();
    let mut used_names = Vec::new();

    for line in text.lines() {
        let Some(bus_name) = line.split_whitespace().next() else {
            continue;
        };
        if !bus_name.starts_with("org.mpris.MediaPlayer2.") {
            continue;
        }
        let suffix = bus_name
            .trim_start_matches("org.mpris.MediaPlayer2.")
            .split('.')
            .next()
            .unwrap_or("Player");

        let mut display = get_mpris_prop(bus_name, "org.mpris.MediaPlayer2", "Identity")
            .and_then(|s| unquote_busctl_string(&s))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                let mut c = suffix.chars();
                match c.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                    None => "Player".to_string(),
                }
            });

        if used_names.contains(&display) {
            display = format!("{} ({})", display, suffix);
        }
        used_names.push(display.clone());

        players.push(LocalMprisPlayer {
            bus_name: bus_name.to_string(),
            display_name: display,
        });
    }

    players
}

fn resolve_bus_name(player_display: &str) -> Option<(String, String)> {
    let list = list_local_mpris_players();
    if list.is_empty() {
        return None;
    }
    if !player_display.trim().is_empty() {
        if let Some(found) = list.iter().find(|p| {
            p.display_name.eq_ignore_ascii_case(player_display.trim())
                || p.bus_name.eq_ignore_ascii_case(player_display.trim())
        }) {
            return Some((found.bus_name.clone(), found.display_name.clone()));
        }
    }
    Some((list[0].bus_name.clone(), list[0].display_name.clone()))
}

/// `busctl --user --json=short get-property ... Metadata` çıktısından şarkı bilgilerini ayıklar.
pub fn parse_mpris_metadata_json(json_text: &str) -> (String, String, String, i64, Option<String>) {
    let mut title = String::new();
    let mut artist = String::new();
    let mut album = String::new();
    let mut length_ms = 0i64;
    let mut track_id = None;

    let Ok(val) = serde_json::from_str::<Value>(json_text) else {
        return (title, artist, album, length_ms, track_id);
    };
    let Some(data) = val.get("data").and_then(|d| d.as_object()) else {
        return (title, artist, album, length_ms, track_id);
    };

    let extract_val = |key: &str| -> Option<&Value> {
        let entry = data.get(key)?;
        entry.get("data").or(Some(entry))
    };

    if let Some(t) = extract_val("xesam:title").and_then(|v| v.as_str()) {
        title = t.trim().to_string();
    }
    if let Some(a_val) = extract_val("xesam:artist") {
        if let Some(arr) = a_val.as_array() {
            let joined: Vec<&str> = arr.iter().filter_map(|x| x.as_str()).collect();
            artist = joined.join(", ");
        } else if let Some(s) = a_val.as_str() {
            artist = s.trim().to_string();
        }
    }
    if let Some(al) = extract_val("xesam:album").and_then(|v| v.as_str()) {
        album = al.trim().to_string();
    }
    if let Some(len_us) = extract_val("mpris:length")
        .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|u| u as i64)))
    {
        if len_us > 0 {
            length_ms = len_us / 1000;
        }
    }
    if let Some(tid) = extract_val("mpris:trackid").and_then(|v| v.as_str()) {
        if tid.starts_with('/') {
            track_id = Some(tid.to_string());
        }
    }

    (title, artist, album, length_ms, track_id)
}

/// Yerel MPRIS oynatıcısının anlık durumunu okur ve KDE Connect `kdeconnect.mpris` gövdesi üretir.
pub fn query_local_mpris_body(target_player: &str) -> Option<(MediaTrackState, Value)> {
    let all_players = list_local_mpris_players();
    let player_names: Vec<String> = all_players.iter().map(|p| p.display_name.clone()).collect();
    let (bus, display) = resolve_bus_name(target_player)?;

    let iface = "org.mpris.MediaPlayer2.Player";
    let status_raw = get_mpris_prop(&bus, iface, "PlaybackStatus").unwrap_or_default();
    let is_playing = status_raw.contains("\"Playing\"");

    let pos_us = get_mpris_prop(&bus, iface, "Position")
        .and_then(|s| parse_busctl_i64(&s))
        .unwrap_or(0);
    let pos_ms = (pos_us / 1000).max(0);

    let volume = get_mpris_prop(&bus, iface, "Volume")
        .and_then(|s| parse_busctl_f64(&s))
        .map(|v| (v * 100.0).round().clamp(0.0, 100.0) as i64)
        .unwrap_or(100);

    let can_play = get_mpris_prop(&bus, iface, "CanPlay")
        .and_then(|s| parse_busctl_bool(&s))
        .unwrap_or(true);
    let can_pause = get_mpris_prop(&bus, iface, "CanPause")
        .and_then(|s| parse_busctl_bool(&s))
        .unwrap_or(true);
    let can_next = get_mpris_prop(&bus, iface, "CanGoNext")
        .and_then(|s| parse_busctl_bool(&s))
        .unwrap_or(true);
    let can_prev = get_mpris_prop(&bus, iface, "CanGoPrevious")
        .and_then(|s| parse_busctl_bool(&s))
        .unwrap_or(true);
    let can_seek = get_mpris_prop(&bus, iface, "CanSeek")
        .and_then(|s| parse_busctl_bool(&s))
        .unwrap_or(false);

    let meta_json = Command::new("busctl")
        .args([
            "--user",
            "--json=short",
            "get-property",
            &bus,
            "/org/mpris/MediaPlayer2",
            iface,
            "Metadata",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    let (title, artist, album, length_ms, _) = parse_mpris_metadata_json(&meta_json);
    let now_playing = match (artist.is_empty(), title.is_empty()) {
        (false, false) => format!("{} - {}", artist, title),
        (true, false) => title.clone(),
        _ => display.clone(),
    };

    let state = MediaTrackState {
        player: display.clone(),
        players: player_names,
        title: title.clone(),
        artist: artist.clone(),
        album: album.clone(),
        is_playing,
        pos_ms,
        length_ms,
        volume,
        can_play,
        can_pause,
        can_next,
        can_prev,
        can_seek,
    };

    let body = json!({
        "player": display,
        "title": title,
        "artist": artist,
        "album": album,
        "nowPlaying": now_playing,
        "isPlaying": is_playing,
        "pos": pos_ms,
        "length": length_ms,
        "volume": volume,
        "canPlay": can_play,
        "canPause": can_pause,
        "canGoNext": can_next,
        "canGoPrevious": can_prev,
        "canSeek": can_seek
    });

    Some((state, body))
}

/// Telefondan gelen `kdeconnect.mpris.request` komutunu yerel PC oynatıcısına uygular.
pub fn handle_incoming_mpris_request(req_body: &Value) -> Vec<Value> {
    let mut responses = Vec::new();

    if req_body["requestPlayerList"].as_bool().unwrap_or(false) {
        let names: Vec<String> = list_local_mpris_players()
            .into_iter()
            .map(|p| p.display_name)
            .collect();
        responses.push(json!({
            "playerList": names,
            "supportAlbumArtPayload": false
        }));
    }

    let player_name = req_body["player"].as_str().unwrap_or("");
    let has_action = req_body.get("action").is_some()
        || req_body.get("setVolume").is_some()
        || req_body.get("Seek").is_some()
        || req_body.get("SetPosition").is_some();
    let wants_state = req_body["requestNowPlaying"].as_bool().unwrap_or(false)
        || req_body["requestVolume"].as_bool().unwrap_or(false)
        || has_action;

    if !has_action && !wants_state {
        return responses;
    }

    let Some((bus, display)) = resolve_bus_name(player_name) else {
        return responses;
    };
    let iface = "org.mpris.MediaPlayer2.Player";

    if let Some(action) = req_body["action"].as_str() {
        let method = match action {
            "Play" => Some("Play"),
            "Pause" => Some("Pause"),
            "PlayPause" => Some("PlayPause"),
            "Stop" => Some("Stop"),
            "Next" => Some("Next"),
            "Previous" => Some("Previous"),
            _ => None,
        };
        if let Some(m) = method {
            let _ = Command::new("busctl")
                .args(["--user", "call", &bus, "/org/mpris/MediaPlayer2", iface, m])
                .output();
        }
    }

    if let Some(vol) = req_body["setVolume"].as_i64() {
        let v = (vol.clamp(0, 100) as f64) / 100.0;
        let _ = Command::new("busctl")
            .args([
                "--user",
                "set-property",
                &bus,
                "/org/mpris/MediaPlayer2",
                iface,
                "Volume",
                "d",
                &format!("{:.3}", v),
            ])
            .output();
    }

    if let Some(seek_us) = req_body["Seek"].as_i64() {
        let _ = Command::new("busctl")
            .args([
                "--user",
                "call",
                &bus,
                "/org/mpris/MediaPlayer2",
                iface,
                "Seek",
                "x",
                &seek_us.to_string(),
            ])
            .output();
    }

    if let Some(pos_ms) = req_body["SetPosition"].as_i64() {
        let meta_json = Command::new("busctl")
            .args([
                "--user",
                "--json=short",
                "get-property",
                &bus,
                "/org/mpris/MediaPlayer2",
                iface,
                "Metadata",
            ])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let (_, _, _, _, track_id) = parse_mpris_metadata_json(&meta_json);
        if let Some(tid) = track_id {
            let pos_us = pos_ms.saturating_mul(1000);
            let _ = Command::new("busctl")
                .args([
                    "--user",
                    "call",
                    &bus,
                    "/org/mpris/MediaPlayer2",
                    iface,
                    "SetPosition",
                    "ox",
                    &tid,
                    &pos_us.to_string(),
                ])
                .output();
        }
    }

    if wants_state {
        if let Some((_, body)) = query_local_mpris_body(&display) {
            responses.push(body);
        }
    }

    responses
}

/// CachyOS / systemd üzerindeki `busctl --user` aracılığıyla çalan tüm MPRIS
/// medya oynatıcılarını duraklatır ve duraklatılanların listesini döndürür.
pub fn pause_playing_mpris() -> Vec<String> {
    let mut paused = Vec::new();
    for p in list_local_mpris_players() {
        if let Some(st) = get_mpris_prop(&p.bus_name, "org.mpris.MediaPlayer2.Player", "PlaybackStatus") {
            if st.contains("\"Playing\"") {
                let res = Command::new("busctl")
                    .args([
                        "--user",
                        "call",
                        &p.bus_name,
                        "/org/mpris/MediaPlayer2",
                        "org.mpris.MediaPlayer2.Player",
                        "Pause",
                    ])
                    .output();
                if res.map(|r| r.status.success()).unwrap_or(false) {
                    paused.push(p.bus_name);
                }
            }
        }
    }
    paused
}

/// Daha önce duraklatılan MPRIS oynatıcılarını kaldığı yerden devam ettirir.
pub fn resume_mpris(players: &[String]) {
    for name in players {
        let _ = Command::new("busctl")
            .args([
                "--user",
                "call",
                name,
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
                "Play",
            ])
            .output();
    }
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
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

fn clean_desktop_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_remove("APPIMAGE")
        .env_remove("APPDIR")
        .env_remove("ARGV0")
        .env_remove("OWD");
    cmd
}

fn spawn_detached(program: &str, args: &[&str]) -> std::io::Result<()> {
    clean_desktop_command(program)
        .args(args)
        .spawn()
        .map(|_| ())
}

/// Dosya yolunu RFC 8089 uyumlu `file://` URI'sine percent-encode eder (Türkçe karakter ve boşluk güvenli).
pub fn path_to_file_uri(path: &Path) -> String {
    let s = path.to_string_lossy();
    let mut out = String::from("file://");
    for &b in s.as_bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn preferred_file_managers() -> Vec<&'static str> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_uppercase();
    let mut list: Vec<&'static str> = Vec::with_capacity(9);
    if desktop.contains("COSMIC") {
        list.push("cosmic-files");
    } else if desktop.contains("KDE") {
        list.push("dolphin");
    } else if desktop.contains("GNOME") {
        list.push("nautilus");
    } else if desktop.contains("XFCE") {
        list.push("thunar");
    } else if desktop.contains("CINNAMON") {
        list.push("nemo");
    }
    for fm in [
        "cosmic-files",
        "dolphin",
        "nautilus",
        "thunar",
        "nemo",
        "pcmanfm",
        "pcmanfm-qt",
        "caja",
    ] {
        if !list.contains(&fm) {
            list.push(fm);
        }
    }
    list
}

/// Bir klasörü doğrudan sistem dosya yöneticisiyle (COSMIC Files öncelikli) açar.
/// Klasör yoksa önce otomatik oluşturur.
pub fn open_folder(dir_path: &str) -> Result<String, String> {
    let mut path = expand_home(dir_path);
    if path.as_os_str().is_empty() {
        path = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".to_string()));
    }
    if path.is_file() {
        if let Some(parent) = path.parent() {
            path = parent.to_path_buf();
        }
    }
    if !path.exists() {
        std::fs::create_dir_all(&path)
            .map_err(|e| format!("Klasör oluşturulamadı ({}): {}", path.display(), e))?;
    }
    if let Ok(canon) = std::fs::canonicalize(&path) {
        path = canon;
    }
    let dir_str = path.to_string_lossy().into_owned();

    for fm in preferred_file_managers() {
        if find_in_path(fm).is_some() && spawn_detached(fm, &[&dir_str]).is_ok() {
            return Ok(dir_str);
        }
    }
    if find_in_path("gio").is_some() && spawn_detached("gio", &["open", &dir_str]).is_ok() {
        return Ok(dir_str);
    }
    if find_in_path("xdg-open").is_some() && spawn_detached("xdg-open", &[&dir_str]).is_ok() {
        return Ok(dir_str);
    }

    Err(format!("Dosya yöneticisi bulunamadı: {}", dir_str))
}

/// Bir URL'yi, dosyayı veya klasörü varsayılan COSMIC / Linux uygulamasıyla açar.
pub fn open_external(target: &str) -> Result<(), String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("Açılacak hedef boş.".to_string());
    }

    let is_uri = trimmed.contains("://") || trimmed.starts_with("mailto:");
    if !is_uri {
        let path = expand_home(trimmed);
        if path.is_dir() {
            return open_folder(&path.to_string_lossy()).map(|_| ());
        }
        if !path.exists() {
            return Err(format!("Dosya bulunamadı: {}", path.display()));
        }
        let abs = std::fs::canonicalize(&path).unwrap_or(path);
        let abs_str = abs.to_string_lossy().into_owned();
        if find_in_path("gio").is_some() && spawn_detached("gio", &["open", &abs_str]).is_ok() {
            return Ok(());
        }
        if find_in_path("xdg-open").is_some() && spawn_detached("xdg-open", &[&abs_str]).is_ok() {
            return Ok(());
        }
        return Err(format!("Dosya açılamadı: {}", abs_str));
    }

    if find_in_path("xdg-open").is_some() && spawn_detached("xdg-open", &[trimmed]).is_ok() {
        return Ok(());
    }
    if find_in_path("gio").is_some() && spawn_detached("gio", &["open", trimmed]).is_ok() {
        return Ok(());
    }
    Err(format!("Bağlantı açılamadı: {}", trimmed))
}

/// İndirilen veya gönderilen dosyanın bulunduğu klasörü açar; mümkünse D-Bus `FileManager1.ShowItems`
/// ile dosyayı dosya yöneticisinde seçili gösterir, desteklenmiyorsa klasörü doğrudan COSMIC Files ile açar.
pub fn reveal_in_folder(file_path: &str) -> Result<String, String> {
    let raw_path = expand_home(file_path);
    if raw_path.is_dir() {
        return open_folder(&raw_path.to_string_lossy());
    }

    let abs_path = std::fs::canonicalize(&raw_path).unwrap_or(raw_path);
    let folder = abs_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    if !folder.exists() {
        return Err(format!("Klasör bulunamadı: {}", folder.display()));
    }
    let folder_str = folder.to_string_lossy().into_owned();

    if abs_path.exists() && find_in_path("busctl").is_some() {
        let uri = path_to_file_uri(&abs_path);
        let fallback_dir = folder_str.clone();
        std::thread::spawn(move || {
            let dbus_ok = clean_desktop_command("busctl")
                .args([
                    "--user",
                    "--timeout=1",
                    "call",
                    "org.freedesktop.FileManager1",
                    "/org/freedesktop/FileManager1",
                    "org.freedesktop.FileManager1",
                    "ShowItems",
                    "ass",
                    "1",
                    &uri,
                    "",
                ])
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if !dbus_ok {
                let _ = open_folder(&fallback_dir);
            }
        });
        return Ok(folder_str);
    }

    open_folder(&folder_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_busctl_mpris_metadata_json() {
        let sample = r#"{
            "type": "a{sv}",
            "data": {
                "mpris:trackid": {"type": "o", "data": "/org/spotify/track/123"},
                "mpris:length": {"type": "x", "data": 215000000},
                "xesam:title": {"type": "s", "data": "Starlight"},
                "xesam:album": {"type": "s", "data": "Black Holes"},
                "xesam:artist": {"type": "as", "data": ["Muse"]}
            }
        }"#;
        let (title, artist, album, len_ms, tid) = parse_mpris_metadata_json(sample);
        assert_eq!(title, "Starlight");
        assert_eq!(artist, "Muse");
        assert_eq!(album, "Black Holes");
        assert_eq!(len_ms, 215_000);
        assert_eq!(tid.as_deref(), Some("/org/spotify/track/123"));
    }

    #[test]
    fn percent_encodes_turkish_and_space_file_uris() {
        let uri = path_to_file_uri(Path::new("/home/ali/İndirilenler/foto 1#son.jpg"));
        assert_eq!(
            uri,
            "file:///home/ali/%C4%B0ndirilenler/foto%201%23son.jpg"
        );
    }
}
