use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::process::Command;

pub const MAX_VOLUME: i64 = 65536;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSink {
    pub name: String,
    pub description: String,
    pub volume: i64,
    pub max_volume: i64,
    pub muted: bool,
    pub enabled: bool,
}

impl AudioSink {
    pub fn percent(&self) -> i64 {
        if self.max_volume <= 0 {
            return 0;
        }
        ((self.volume as f64 / self.max_volume as f64) * 100.0)
            .round()
            .clamp(0.0, 150.0) as i64
    }

    pub fn to_kdeconnect_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "muted": self.muted,
            "volume": self.volume,
            "maxVolume": self.max_volume,
            "enabled": self.enabled
        })
    }
}

fn command_exists(bin: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {} >/dev/null 2>&1", bin)])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// `wpctl get-volume` çıktısını ("Volume: 0.75" veya "Volume: 0.45 [MUTED]") ayrıştırır.
pub fn parse_wpctl_volume(output: &str) -> Option<(i64, bool)> {
    let trimmed = output.trim();
    if !trimmed.contains("Volume:") {
        return None;
    }
    let muted = trimmed.contains("[MUTED]");
    let after = trimmed.split("Volume:").nth(1)?.trim();
    let num_str = after.split_whitespace().next()?;
    let ratio = num_str.parse::<f64>().ok()?;
    let scaled = (ratio * MAX_VOLUME as f64).round().clamp(0.0, MAX_VOLUME as f64) as i64;
    Some((scaled, muted))
}

/// `pactl get-sink-volume` çıktısından yüzdeyi ayrıştırıp 0..=65536 aralığına çevirir.
pub fn parse_pactl_percent(output: &str) -> Option<i64> {
    for token in output.split_whitespace() {
        if let Some(num) = token.strip_suffix('%') {
            if let Ok(pct) = num.parse::<f64>() {
                let scaled = ((pct / 100.0) * MAX_VOLUME as f64)
                    .round()
                    .clamp(0.0, MAX_VOLUME as f64) as i64;
                return Some(scaled);
            }
        }
    }
    None
}

fn list_pactl_sinks() -> Option<Vec<AudioSink>> {
    if !command_exists("pactl") {
        return None;
    }
    let short_out = Command::new("pactl")
        .args(["list", "short", "sinks"])
        .output()
        .ok()?;
    if !short_out.status.success() {
        return None;
    }
    let default_sink = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    // Sink descriptions from `pactl list sinks`
    let full_text = Command::new("pactl")
        .args(["list", "sinks"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    let mut desc_map = std::collections::HashMap::new();
    let mut cur_name = String::new();
    for line in full_text.lines() {
        let t = line.trim();
        if let Some(n) = t.strip_prefix("Name:") {
            cur_name = n.trim().to_string();
        } else if let Some(d) = t.strip_prefix("Description:") {
            if !cur_name.is_empty() {
                desc_map.insert(cur_name.clone(), d.trim().to_string());
            }
        }
    }

    let mut sinks = Vec::new();
    for line in String::from_utf8_lossy(&short_out.stdout).lines() {
        let mut parts = line.split_whitespace();
        let _idx = parts.next();
        let Some(name) = parts.next() else {
            continue;
        };
        let vol = Command::new("pactl")
            .args(["get-sink-volume", name])
            .output()
            .ok()
            .and_then(|o| parse_pactl_percent(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or(MAX_VOLUME / 2);
        let muted = Command::new("pactl")
            .args(["get-sink-mute", name])
            .output()
            .ok()
            .map(|o| {
                let s = String::from_utf8_lossy(&o.stdout).to_lowercase();
                s.contains("yes") || s.contains("evet")
            })
            .unwrap_or(false);
        let description = desc_map
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_string());
        let enabled = !default_sink.is_empty() && default_sink == name;

        sinks.push(AudioSink {
            name: name.to_string(),
            description,
            volume: vol,
            max_volume: MAX_VOLUME,
            muted,
            enabled,
        });
    }

    if sinks.is_empty() {
        return None;
    }
    if !sinks.iter().any(|s| s.enabled) {
        sinks[0].enabled = true;
    }

    // Add default microphone so user can mute/adjust mic from phone too
    if let Ok(src_vol_out) = Command::new("pactl")
        .args(["get-source-volume", "@DEFAULT_SOURCE@"])
        .output()
    {
        if src_vol_out.status.success() {
            if let Some(vol) = parse_pactl_percent(&String::from_utf8_lossy(&src_vol_out.stdout)) {
                let muted = Command::new("pactl")
                    .args(["get-source-mute", "@DEFAULT_SOURCE@"])
                    .output()
                    .ok()
                    .map(|o| {
                        let s = String::from_utf8_lossy(&o.stdout).to_lowercase();
                        s.contains("yes") || s.contains("evet")
                    })
                    .unwrap_or(false);
                sinks.push(AudioSink {
                    name: "@mic_default@".to_string(),
                    description: "PC Mikrofon".to_string(),
                    volume: vol,
                    max_volume: MAX_VOLUME,
                    muted,
                    enabled: false,
                });
            }
        }
    }

    Some(sinks)
}

fn list_wpctl_sinks() -> Option<Vec<AudioSink>> {
    if !command_exists("wpctl") {
        return None;
    }
    let out = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let (vol, muted) = parse_wpctl_volume(&String::from_utf8_lossy(&out.stdout))?;
    let mut sinks = vec![AudioSink {
        name: "wpctl_default_sink".to_string(),
        description: "PC Hoparlör (PipeWire)".to_string(),
        volume: vol,
        max_volume: MAX_VOLUME,
        muted,
        enabled: true,
    }];

    if let Ok(mic_out) = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SOURCE@"])
        .output()
    {
        if mic_out.status.success() {
            if let Some((mvol, mmuted)) = parse_wpctl_volume(&String::from_utf8_lossy(&mic_out.stdout))
            {
                sinks.push(AudioSink {
                    name: "wpctl_default_source".to_string(),
                    description: "PC Mikrofon (PipeWire)".to_string(),
                    volume: mvol,
                    max_volume: MAX_VOLUME,
                    muted: mmuted,
                    enabled: false,
                });
            }
        }
    }

    Some(sinks)
}

/// Sistemdeki aktif ses çıkışlarını (ve mikrofonu) listeler.
pub fn list_audio_sinks() -> Vec<AudioSink> {
    if let Some(sinks) = list_pactl_sinks() {
        return sinks;
    }
    if let Some(sinks) = list_wpctl_sinks() {
        return sinks;
    }
    Vec::new()
}

pub fn build_sink_list_body() -> Value {
    let list: Vec<Value> = list_audio_sinks()
        .iter()
        .map(AudioSink::to_kdeconnect_json)
        .collect();
    json!({ "sinkList": list })
}

/// Yerel arayüzden veya telefondan gelen ses değişikliği isteğini uygular ve güncel durumu döndürür.
pub fn apply_systemvolume_request(req_body: &Value) -> Option<Value> {
    if req_body["requestSinks"].as_bool().unwrap_or(false) {
        return Some(build_sink_list_body());
    }

    let name = req_body["name"].as_str()?;
    let pct_opt = req_body["volume"].as_i64().map(|v| {
        ((v.clamp(0, MAX_VOLUME) as f64 / MAX_VOLUME as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as i64
    });
    let muted_opt = req_body["muted"].as_bool();
    let enabled_opt = req_body["enabled"].as_bool();

    if name == "wpctl_default_sink" || name == "wpctl_default_source" {
        let target = if name == "wpctl_default_source" {
            "@DEFAULT_AUDIO_SOURCE@"
        } else {
            "@DEFAULT_AUDIO_SINK@"
        };
        if let Some(pct) = pct_opt {
            let _ = Command::new("wpctl")
                .args(["set-volume", target, &format!("{}%", pct)])
                .output();
        }
        if let Some(m) = muted_opt {
            let _ = Command::new("wpctl")
                .args(["set-mute", target, if m { "1" } else { "0" }])
                .output();
        }
    } else if name == "@mic_default@" {
        if let Some(pct) = pct_opt {
            let _ = Command::new("pactl")
                .args(["set-source-volume", "@DEFAULT_SOURCE@", &format!("{}%", pct)])
                .output();
        }
        if let Some(m) = muted_opt {
            let _ = Command::new("pactl")
                .args([
                    "set-source-mute",
                    "@DEFAULT_SOURCE@",
                    if m { "1" } else { "0" },
                ])
                .output();
        }
    } else if command_exists("pactl") {
        if enabled_opt == Some(true) {
            let _ = Command::new("pactl")
                .args(["set-default-sink", name])
                .output();
        }
        if let Some(pct) = pct_opt {
            let _ = Command::new("pactl")
                .args(["set-sink-volume", name, &format!("{}%", pct)])
                .output();
        }
        if let Some(m) = muted_opt {
            let _ = Command::new("pactl")
                .args(["set-sink-mute", name, if m { "1" } else { "0" }])
                .output();
        }
    }

    // Güncel tekil veya tam sink durumunu geri gönder
    if enabled_opt == Some(true) {
        return Some(build_sink_list_body());
    }

    let sinks = list_audio_sinks();
    if let Some(updated) = sinks.into_iter().find(|s| s.name == name) {
        Some(json!({
            "name": updated.name,
            "volume": updated.volume,
            "muted": updated.muted,
            "enabled": updated.enabled
        }))
    } else {
        Some(build_sink_list_body())
    }
}

/// Varsayılan ses çıkışının şu an sessizde olup olmadığını döner.
pub fn get_default_sink_muted() -> Option<bool> {
    if command_exists("pactl") {
        if let Ok(out) = Command::new("pactl")
            .args(["get-sink-mute", "@DEFAULT_SINK@"])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).to_lowercase();
                return Some(s.contains("yes") || s.contains("evet"));
            }
        }
    }
    if command_exists("wpctl") {
        if let Ok(out) = Command::new("wpctl")
            .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
            .output()
        {
            if out.status.success() {
                if let Some((_, muted)) = parse_wpctl_volume(&String::from_utf8_lossy(&out.stdout))
                {
                    return Some(muted);
                }
            }
        }
    }
    None
}

/// Varsayılan ses çıkışını sessize alır veya açar.
pub fn set_default_sink_muted(muted: bool) {
    if command_exists("pactl") {
        let _ = Command::new("pactl")
            .args(["set-sink-mute", "@DEFAULT_SINK@", if muted { "1" } else { "0" }])
            .output();
    } else if command_exists("wpctl") {
        let _ = Command::new("wpctl")
            .args([
                "set-mute",
                "@DEFAULT_AUDIO_SINK@",
                if muted { "1" } else { "0" },
            ])
            .output();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wpctl_and_pactl_volume_outputs() {
        assert_eq!(parse_wpctl_volume("Volume: 0.50"), Some((32768, false)));
        assert_eq!(
            parse_wpctl_volume("Volume: 0.25 [MUTED]"),
            Some((16384, true))
        );
        assert_eq!(
            parse_pactl_percent("Volume: front-left: 32768 /  50% / -18.06 dB"),
            Some(32768)
        );
    }
}
