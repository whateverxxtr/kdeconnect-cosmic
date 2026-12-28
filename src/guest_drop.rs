use crate::system_ops;
use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::fs::File;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct GuestDropInfo {
    pub url: String,
    pub filename: String,
    pub size_bytes: u64,
    pub downloads: u64,
    pub port: u16,
}

pub struct GuestDropHandle {
    pub info: GuestDropInfo,
    #[cfg(test)]
    pub downloads: Arc<AtomicU64>,
    stop_tx: Option<oneshot::Sender<()>>,
    temp_zip: Option<PathBuf>,
}

impl GuestDropHandle {
    pub fn stop(mut self) {
        self.cleanup();
    }

    fn cleanup(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(tmp) = self.temp_zip.take() {
            let _ = std::fs::remove_file(tmp);
        }
    }
}

impl Drop for GuestDropHandle {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn html_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn format_size_tr(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{} B", bytes)
    }
}

fn sanitize_header_filename(raw: &str) -> String {
    raw.chars()
        .map(|c| match c {
            '"' | '\\' | '\r' | '\n' | ';' => '_',
            other => other,
        })
        .collect()
}

/// Seçili dosya (veya klasör -> otomatik ZIP) için tek seferlik güvenli yerel HTTP + QR indirme sunucusu açar.
pub async fn start_guest_drop(
    source_path: PathBuf,
    host_ip: String,
    on_download: impl Fn(String, u64) + Send + Sync + 'static,
) -> Result<GuestDropHandle> {
    if !source_path.exists() {
        return Err(anyhow!("Dosya veya klasör bulunamadı: {}", source_path.display()));
    }

    let (serve_path, temp_zip) = if source_path.is_dir() {
        let dir_clone = source_path.clone();
        let zip_path = tokio::task::spawn_blocking(move || {
            system_ops::zip_directory_to_temp(&dir_clone)
        })
        .await
        .map_err(|e| anyhow!("ZIP görevi hatası: {e}"))??;
        (zip_path.clone(), Some(zip_path))
    } else {
        (source_path, None)
    };

    let meta = tokio::fs::metadata(&serve_path).await?;
    let size_bytes = meta.len();
    let filename = serve_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("dosya.bin")
        .to_string();

    let listener = TcpListener::bind("0.0.0.0:0").await?;
    let port = listener.local_addr()?.port();
    let token = Uuid::new_v4().simple().to_string();
    let short_token = token[..16].to_string();
    let host_fmt = if host_ip.contains(':') && !host_ip.starts_with('[') {
        format!("[{}]", host_ip)
    } else {
        host_ip
    };
    let url = format!("http://{}:{}/d/{}", host_fmt, port, short_token);

    let downloads = Arc::new(AtomicU64::new(0));
    let dl_counter = downloads.clone();
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();

    let serve_path_arc = Arc::new(serve_path);
    let filename_arc = Arc::new(filename.clone());
    let token_arc = Arc::new(short_token);
    let on_dl_arc = Arc::new(on_download);
    let temp_zip_bg = temp_zip.clone();

    tokio::spawn(async move {
        let expire = tokio::time::sleep(Duration::from_secs(15 * 60));
        tokio::pin!(expire);

        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                _ = &mut expire => break,
                accepted = listener.accept() => {
                    let Ok((stream, _peer)) = accepted else { continue; };
                    let path_c = serve_path_arc.clone();
                    let name_c = filename_arc.clone();
                    let tok_c = token_arc.clone();
                    let dl_c = dl_counter.clone();
                    let cb_c = on_dl_arc.clone();
                    tokio::spawn(async move {
                        let _ = handle_http_client(
                            stream,
                            &path_c,
                            &name_c,
                            size_bytes,
                            &tok_c,
                            &dl_c,
                            cb_c.as_ref(),
                        ).await;
                    });
                }
            }
        }

        if let Some(tmp) = temp_zip_bg {
            let _ = std::fs::remove_file(tmp);
        }
    });

    Ok(GuestDropHandle {
        info: GuestDropInfo {
            url,
            filename,
            size_bytes,
            downloads: 0,
            port,
        },
        #[cfg(test)]
        downloads,
        stop_tx: Some(stop_tx),
        temp_zip,
    })
}

async fn handle_http_client(
    stream: tokio::net::TcpStream,
    file_path: &Path,
    filename: &str,
    size_bytes: u64,
    token: &str,
    downloads: &Arc<AtomicU64>,
    on_download: &(dyn Fn(String, u64) + Send + Sync),
) -> Result<()> {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut req_line))
        .await
        .map_err(|_| anyhow!("HTTP zaman aşımı"))??;
    if n == 0 {
        return Ok(());
    }

    // Başlıkların geri kalanını tüket (en fazla 64 satır)
    let mut hdr = String::new();
    for _ in 0..64 {
        hdr.clear();
        let read = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut hdr))
            .await
            .map_err(|_| anyhow!("HTTP başlık zaman aşımı"))??;
        if read == 0 || hdr == "\r\n" || hdr == "\n" {
            break;
        }
    }

    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let target = raw_target.split('?').next().unwrap_or("/");

    let mut stream = reader.into_inner();
    if method != "GET" && method != "HEAD" {
        let resp = "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    let landing_path = format!("/d/{}", token);
    let download_prefix = format!("/f/{}/", token);

    if target == landing_path {
        let safe_name = html_escape(filename);
        let size_str = format_size_tr(size_bytes);
        let dl_href = format!("/f/{}/download", token);
        let html = format!(
            "<!doctype html><html lang=\"tr\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
             <title>{safe_name} — KDE Connect COSMIC</title>\
             <style>body{{font-family:system-ui,-apple-system,sans-serif;background:#11141c;color:#f3f5f8;\
             display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;padding:20px;box-sizing:border-box;}}\
             .card{{background:#1b202d;border:1px solid #323c52;border-radius:18px;padding:28px;max-width:420px;width:100%;text-align:center;box-shadow:0 16px 40px rgba(0,0,0,.35);}}\
             h1{{font-size:19px;margin:0 0 8px;word-break:break-word;}}p{{color:#9aa7bd;margin:0 0 22px;font-size:14px;}}\
             a.btn{{display:inline-block;background:#59c9c3;color:#0b1215;text-decoration:none;font-weight:700;padding:14px 26px;border-radius:12px;font-size:16px;}}\
             .foot{{margin-top:18px;font-size:12px;color:#748199;}}</style></head>\
             <body><div class=\"card\"><h1>📦 {safe_name}</h1><p>Boyut: {size_str}</p>\
             <a class=\"btn\" href=\"{dl_href}\" download>⬇ Dosyayı İndir</a>\
             <div class=\"foot\">KDE Connect COSMIC · Geçici Yerel Paylaşım</div></div></body></html>"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            html.len()
        );
        stream.write_all(resp.as_bytes()).await?;
        if method == "GET" {
            stream.write_all(html.as_bytes()).await?;
        }
        stream.flush().await?;
        return Ok(());
    }

    if target.starts_with(&download_prefix) {
        let disp_name = sanitize_header_filename(filename);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"{}\"\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            size_bytes, disp_name
        );
        stream.write_all(header.as_bytes()).await?;
        if method == "GET" {
            let mut f = File::open(file_path).await?;
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = f.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                stream.write_all(&buf[..n]).await?;
            }
            let count = downloads.fetch_add(1, Ordering::Relaxed) + 1;
            on_download(filename.to_string(), count);
        }
        stream.flush().await?;
        return Ok(());
    }

    let body = "404 Not Found";
    let resp = format!(
        "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpStream;

    #[tokio::test]
    async fn guest_drop_serves_landing_downloads_file_and_rejects_wrong_token() {
        let tmp = std::env::temp_dir().join(format!("kdeconnect-drop-{}.txt", Uuid::new_v4()));
        let payload = b"Selam Misafir Cihaz! 1234567890";
        std::fs::write(&tmp, payload).unwrap();

        let handle = start_guest_drop(tmp.clone(), "127.0.0.1".into(), |_, _| {})
            .await
            .unwrap();
        let port = handle.info.port;
        let token = handle.info.url.rsplit('/').next().unwrap().to_string();

        // 1. Landing page 200 OK
        let mut s1 = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s1.write_all(format!("GET /d/{} HTTP/1.1\r\nHost: localhost\r\n\r\n", token).as_bytes())
            .await
            .unwrap();
        let mut r1 = String::new();
        s1.read_to_string(&mut r1).await.unwrap();
        assert!(r1.starts_with("HTTP/1.1 200 OK"));
        assert!(r1.contains("Dosyayı İndir"));

        // 2. File download 200 OK + exact bytes
        let mut s2 = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s2.write_all(
            format!(
                "GET /f/{}/download HTTP/1.1\r\nHost: localhost\r\n\r\n",
                token
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut r2 = Vec::new();
        s2.read_to_end(&mut r2).await.unwrap();
        assert!(r2.ends_with(payload));
        assert_eq!(handle.downloads.load(Ordering::Relaxed), 1);

        // 3. Wrong token -> 404
        let mut s3 = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s3.write_all(b"GET /f/wrongtoken/download HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut r3 = String::new();
        s3.read_to_string(&mut r3).await.unwrap();
        assert!(r3.starts_with("HTTP/1.1 404"));

        handle.stop();
        let _ = std::fs::remove_file(tmp);
    }
}
