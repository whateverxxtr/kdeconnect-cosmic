use crate::network::UiCommand;
use crate::packet::now_ms;
use anyhow::{anyhow, Result};
use arboard::Clipboard;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc as std_mpsc, Arc};
use std::time::Duration;
use tokio::sync::mpsc;

pub enum LocalClipboardMsg {
    FromPhone(String),
    SetLocalOnly(String),
}

pub fn spawn_clipboard_thread(
    cmd_tx: mpsc::UnboundedSender<UiCommand>,
    enabled: Arc<AtomicBool>,
) -> std_mpsc::Sender<LocalClipboardMsg> {
    let (to_pc_tx, to_pc_rx) = std_mpsc::channel::<LocalClipboardMsg>();

    std::thread::spawn(move || {
        let mut clipboard = match Clipboard::new() {
            Ok(c) => c,
            Err(_) => return,
        };

        let mut last_text = clipboard.get_text().unwrap_or_default();

        loop {
            let mut pending: Option<(String, bool)> = None;
            while let Ok(msg) = to_pc_rx.try_recv() {
                match msg {
                    LocalClipboardMsg::FromPhone(s) => pending = Some((s, false)),
                    LocalClipboardMsg::SetLocalOnly(s) => pending = Some((s, true)),
                }
            }

            if let Some((text, force_local)) = pending {
                let allow = force_local || enabled.load(Ordering::Relaxed);
                if allow && !text.is_empty() {
                    last_text = text.clone();
                    let _ = clipboard.set_text(text);
                }
            }

            if enabled.load(Ordering::Relaxed) {
                if let Ok(current) = clipboard.get_text() {
                    if !current.is_empty() && current != last_text && current.len() <= 131_072 {
                        last_text = current.clone();
                        let _ = cmd_tx.send(UiCommand::SendClipboard(current));
                    }
                }
            }

            std::thread::sleep(Duration::from_millis(400));
        }
    });

    to_pc_tx
}

pub fn encode_rgba_to_png_file(
    width: u32,
    height: u32,
    rgba_bytes: &[u8],
    dest: &Path,
) -> Result<()> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| anyhow!("Geçersiz görsel boyutu"))?;
    if width == 0 || height == 0 || rgba_bytes.len() < expected {
        return Err(anyhow!("Görsel verisi eksik"));
    }
    let file = File::create(dest)?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&rgba_bytes[..expected])?;
    writer.finish()?;
    Ok(())
}

/// Bilgisayar panosundaki görseli (ekran görüntüsü / kopyalanmış resim) PNG olarak kaydedip yolunu döndürür.
pub fn capture_clipboard_image_png(state_dir: &Path) -> Result<PathBuf> {
    let out_dir = state_dir.join("clipboard_images");
    fs::create_dir_all(&out_dir)?;
    let out_path = out_dir.join(format!("pano_{}.png", now_ms()));

    // 1. arboard üzerinden doğrudan RGBA görsel oku
    if let Ok(mut cb) = Clipboard::new() {
        if let Ok(img) = cb.get_image() {
            encode_rgba_to_png_file(
                img.width as u32,
                img.height as u32,
                img.bytes.as_ref(),
                &out_path,
            )?;
            return Ok(out_path);
        }
    }

    // 2. Wayland yedek: wl-paste --type image/png
    if let Ok(out) = Command::new("wl-paste")
        .args(["--no-newline", "--type", "image/png"])
        .output()
    {
        if out.status.success() && out.stdout.starts_with(b"\x89PNG") {
            fs::write(&out_path, &out.stdout)?;
            return Ok(out_path);
        }
    }

    // 3. X11 yedek: xclip
    if let Ok(out) = Command::new("xclip")
        .args(["-selection", "clipboard", "-t", "image/png", "-o"])
        .output()
    {
        if out.status.success() && out.stdout.starts_with(b"\x89PNG") {
            fs::write(&out_path, &out.stdout)?;
            return Ok(out_path);
        }
    }

    Err(anyhow!(
        "Panoda gönderilecek bir görsel bulunamadı (önce ekran görüntüsü veya resim kopyalayın)."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_rgba_buffer_into_valid_png() {
        let tmp = std::env::temp_dir().join(format!("kdeconnect_png_test_{}.png", now_ms()));
        let rgba = [40u8, 180, 200, 255, 255, 120, 40, 255, 0, 0, 0, 0, 255, 255, 255, 255];
        encode_rgba_to_png_file(2, 2, &rgba, &tmp).unwrap();
        let bytes = fs::read(&tmp).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let _ = fs::remove_file(&tmp);
    }
}
