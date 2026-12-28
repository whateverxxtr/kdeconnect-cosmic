use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

static PORTAL_TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

/// RFC 8089 `file://` URI'sini UTF-8 / Türkçe karakter güvenli yerel `PathBuf`'a çevirir.
pub fn decode_file_uri(uri: &str) -> Option<PathBuf> {
    let stripped = uri
        .trim()
        .strip_prefix("file://localhost")
        .or_else(|| uri.trim().strip_prefix("file://"))?;
    let bytes = stripped.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8_lossy(&out).into_owned();
    if decoded.is_empty() {
        None
    } else {
        Some(PathBuf::from(decoded))
    }
}

async fn open_via_xdg_portal(
    title: &str,
    accept_label: &str,
    multiple: bool,
    directory: bool,
) -> Result<Vec<PathBuf>> {
    let conn = zbus::Connection::session().await?;
    let unique = conn
        .unique_name()
        .ok_or_else(|| anyhow!("D-Bus oturum adı alınamadı"))?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let seq = PORTAL_TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    let token = format!("kdeconnect_rs_{}_{}", std::process::id(), seq);
    let expected_path = format!(
        "/org/freedesktop/portal/desktop/request/{}/{}",
        unique, token
    );

    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.portal.Request")?
        .member("Response")?
        .path(expected_path.as_str())?
        .build();
    let mut stream = zbus::MessageStream::for_match_rule(rule, &conn, Some(4)).await?;

    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.FileChooser",
    )
    .await?;

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("multiple", Value::from(multiple));
    options.insert("directory", Value::from(directory));
    options.insert("accept_label", Value::from(accept_label));

    let _request_path: OwnedObjectPath = proxy.call("OpenFile", &("", title, options)).await?;

    let msg = tokio::time::timeout(std::time::Duration::from_secs(300), stream.next())
        .await
        .map_err(|_| anyhow!("Dosya seçici zaman aşımına uğradı"))?
        .ok_or_else(|| anyhow!("Portal yanıt akışı kapandı"))??;

    let (response_code, results): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize()?;
    if response_code == 1 {
        // Kullanıcı iptal etti
        return Ok(Vec::new());
    }
    if response_code != 0 {
        return Err(anyhow!(
            "XDG Portal dosya seçici hata kodu: {}",
            response_code
        ));
    }

    let mut paths = Vec::new();
    if let Some(uris_val) = results.get("uris") {
        if let Ok(uris) = <Vec<String>>::try_from(uris_val.clone()) {
            for u in uris {
                if let Some(p) = decode_file_uri(&u) {
                    paths.push(p);
                }
            }
        }
    }
    Ok(paths)
}

fn fallback_cli_picker(title: &str, multiple: bool, directory: bool) -> Result<Vec<PathBuf>> {
    if crate::system_ops::command_exists("zenity") {
        let mut args = vec!["--file-selection", "--title", title, "--separator=\n"];
        if multiple && !directory {
            args.push("--multiple");
        }
        if directory {
            args.push("--directory");
        }
        let out = Command::new("zenity")
            .args(&args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()?;
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            return Ok(stdout
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect());
        }
        if out.status.code() == Some(1) {
            return Ok(Vec::new());
        }
    }

    if crate::system_ops::command_exists("kdialog") {
        let mut cmd = Command::new("kdialog");
        cmd.args(["--title", title]);
        if directory {
            cmd.arg("--getexistingdirectory");
        } else {
            cmd.arg("--getopenfilename");
            if multiple {
                cmd.args(["--multiple", "--separate-output"]);
            }
        }
        let out = cmd.stdin(Stdio::null()).stderr(Stdio::null()).output()?;
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            return Ok(stdout
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect());
        }
        if out.status.code() == Some(1) {
            return Ok(Vec::new());
        }
    }

    Err(anyhow!(
        "Yerel dosya seçici açılamadı (xdg-desktop-portal, zenity veya kdialog bulunamadı)."
    ))
}

/// COSMIC yerel XDG Desktop Portal (veya zenity/kdialog yedekli) dosya/klasör seçiciyi açar.
pub async fn pick_paths(
    title: &str,
    accept_label: &str,
    multiple: bool,
    directory: bool,
) -> Result<Vec<PathBuf>> {
    match open_via_xdg_portal(title, accept_label, multiple, directory).await {
        Ok(paths) => Ok(paths),
        Err(portal_err) => {
            let title_s = title.to_string();
            let fallback = tokio::task::spawn_blocking(move || {
                fallback_cli_picker(&title_s, multiple, directory)
            })
            .await
            .unwrap_or_else(|e| Err(anyhow!(e.to_string())));
            fallback.map_err(|_| portal_err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_turkish_and_spaced_file_uris() {
        let p = decode_file_uri("file:///home/ali/%C4%B0ndirilenler/resim%201%23son.png").unwrap();
        assert_eq!(p, PathBuf::from("/home/ali/İndirilenler/resim 1#son.png"));

        let local = decode_file_uri("file://localhost/tmp/test%20klasor").unwrap();
        assert_eq!(local, PathBuf::from("/tmp/test klasor"));

        assert!(decode_file_uri("https://example.com/a.png").is_none());
    }
}
