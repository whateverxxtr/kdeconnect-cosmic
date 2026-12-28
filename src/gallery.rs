use crate::system_ops::command_exists;
use anyhow::{anyhow, Result};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone)]
pub struct GalleryPhoto {
    pub path: PathBuf,
    pub name: String,
    pub folder_label: String,
    pub size_bytes: u64,
    pub modified_secs: i64,
    pub thumb: Option<ThumbRgba>,
}

#[derive(Debug, Clone)]
pub struct ThumbRgba {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

fn is_image_ext(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "heic" | "bmp"
    )
}

fn decode_png_rgba(png_bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let w = info.width as usize;
    let h = info.height as usize;
    let raw = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(w * h * 4);
            for ch in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[ch[0], ch[1], ch[2], 255]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(w * h * 4);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(w * h * 4);
            for ch in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[ch[0], ch[0], ch[0], ch[1]]);
            }
            out
        }
        _ => return None,
    };
    Some((w, h, rgba))
}

fn resize_rgba_fit(src_w: usize, src_h: usize, src: &[u8], max_dim: usize) -> ThumbRgba {
    if src_w == 0 || src_h == 0 || (src_w <= max_dim && src_h <= max_dim) {
        return ThumbRgba {
            width: src_w,
            height: src_h,
            pixels: src.to_vec(),
        };
    }
    let scale = (max_dim as f32 / src_w as f32).min(max_dim as f32 / src_h as f32);
    let dst_w = ((src_w as f32 * scale).round() as usize).max(1);
    let dst_h = ((src_h as f32 * scale).round() as usize).max(1);
    let mut dst = vec![0u8; dst_w * dst_h * 4];
    for y in 0..dst_h {
        let sy = (y * src_h / dst_h).min(src_h - 1);
        for x in 0..dst_w {
            let sx = (x * src_w / dst_w).min(src_w - 1);
            let s_idx = (sy * src_w + sx) * 4;
            let d_idx = (y * dst_w + x) * 4;
            dst[d_idx..d_idx + 4].copy_from_slice(&src[s_idx..s_idx + 4]);
        }
    }
    ThumbRgba {
        width: dst_w,
        height: dst_h,
        pixels: dst,
    }
}

/// Bir görsel dosyasından 160px önizleme RGBA tamponu üretir.
pub fn load_thumbnail_rgba(path: &Path, max_dim: usize) -> Option<ThumbRgba> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // 1. PNG için doğrudan saf Rust ile oku
    if ext == "png" {
        if let Ok(file) = File::open(path) {
            let mut bytes = Vec::new();
            if std::io::Read::read_to_end(&mut BufReader::new(file), &mut bytes).is_ok() {
                if let Some((w, h, rgba)) = decode_png_rgba(&bytes) {
                    return Some(resize_rgba_fit(w, h, &rgba, max_dim));
                }
            }
        }
    }

    // 2. JPEG/WebP/HEIC için ffmpeg (CachyOS'ta neredeyse her zaman mevcut)
    if command_exists("ffmpeg") {
        let vf = format!(
            "scale='min({0},iw)':'min({0},ih)':force_original_aspect_ratio=decrease",
            max_dim
        );
        if let Ok(out) = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-i",
                &path.to_string_lossy(),
                "-vf",
                &vf,
                "-frames:v",
                "1",
                "-f",
                "image2pipe",
                "-vcodec",
                "png",
                "-",
            ])
            .stdin(Stdio::null())
            .output()
        {
            if out.status.success() && out.stdout.starts_with(b"\x89PNG") {
                if let Some((w, h, rgba)) = decode_png_rgba(&out.stdout) {
                    return Some(ThumbRgba {
                        width: w,
                        height: h,
                        pixels: rgba,
                    });
                }
            }
        }
    }

    // 3. ImageMagick (magick / convert)
    for tool in ["magick", "convert"] {
        if command_exists(tool) {
            let geom = format!("{}x{}>", max_dim, max_dim);
            if let Ok(out) = Command::new(tool)
                .args([
                    &format!("{}[0]", path.to_string_lossy()),
                    "-auto-orient",
                    "-thumbnail",
                    &geom,
                    "png:-",
                ])
                .stdin(Stdio::null())
                .output()
            {
                if out.status.success() && out.stdout.starts_with(b"\x89PNG") {
                    if let Some((w, h, rgba)) = decode_png_rgba(&out.stdout) {
                        return Some(ThumbRgba {
                            width: w,
                            height: h,
                            pixels: rgba,
                        });
                    }
                }
            }
        }
    }

    None
}

/// Bağlı SFTP klasöründen telefonun son fotoğraflarını (Kamera, Ekran Görüntüsü, Resimler) tarar.
pub fn scan_phone_gallery(mount_root: &Path, limit: usize) -> Result<Vec<GalleryPhoto>> {
    if !mount_root.exists() || !mount_root.is_dir() {
        return Err(anyhow!(
            "SFTP klasörü yerel olarak bağlı değil. Önce 'Telefon Hafızasını Bağla' butonunu kullanın (sshfs önerilir)."
        ));
    }

    let search_dirs: &[(&str, &str)] = &[
        ("DCIM/Camera", "Kamera"),
        ("DCIM/Screenshots", "Ekran Görüntüsü"),
        ("Pictures/Screenshots", "Ekran Görüntüsü"),
        ("Pictures", "Resimler"),
        ("Download", "İndirilenler"),
        ("DCIM", "DCIM"),
    ];

    let mut found: Vec<GalleryPhoto> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for (rel, label) in search_dirs {
        let dir = mount_root.join(rel);
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if !path.is_file() || !is_image_ext(&path) {
                continue;
            }
            if !seen.insert(path.clone()) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let modified_secs = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("foto")
                .to_string();

            found.push(GalleryPhoto {
                path,
                name,
                folder_label: (*label).to_string(),
                size_bytes: meta.len(),
                modified_secs,
                thumb: None,
            });
        }
    }

    // Alt dizinlerde hiç bulunmadıysa kök dizine de bak
    if found.is_empty() {
        if let Ok(rd) = fs::read_dir(mount_root) {
            for entry in rd.flatten() {
                let path = entry.path();
                if path.is_file() && is_image_ext(&path) {
                    if let Ok(meta) = entry.metadata() {
                        let modified_secs = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("foto")
                            .to_string();
                        found.push(GalleryPhoto {
                            path,
                            name,
                            folder_label: "Kök".into(),
                            size_bytes: meta.len(),
                            modified_secs,
                            thumb: None,
                        });
                    }
                }
            }
        }
    }

    found.sort_by_key(|a| std::cmp::Reverse(a.modified_secs));
    found.truncate(limit);

    for photo in &mut found {
        photo.thumb = load_thumbnail_rgba(&photo.path, 160);
    }

    Ok(found)
}

/// Bir görsel dosyasını PC panosuna kopyalar (Discord/WhatsApp/Tarayıcıya doğrudan Ctrl+V için).
pub fn copy_image_file_to_clipboard(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(anyhow!("Görsel dosyası bulunamadı."));
    }

    // 1. Önizleme/tam çözünürlük RGBA çözüp arboard ile kopyala
    if let Some(img) = load_thumbnail_rgba(path, 1920) {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let img_data = arboard::ImageData {
                width: img.width,
                height: img.height,
                bytes: std::borrow::Cow::Owned(img.pixels),
            };
            if cb.set_image(img_data).is_ok() {
                return Ok(());
            }
        }
    }

    // 2. Wayland yedek: wl-copy
    if command_exists("wl-copy") {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mime = if ext == "png" {
            "image/png"
        } else {
            "image/jpeg"
        };
        if let Ok(data) = fs::read(path) {
            if let Ok(mut child) = Command::new("wl-copy")
                .args(["--type", mime])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = std::io::Write::write_all(&mut stdin, &data);
                }
                if child.wait().map(|s| s.success()).unwrap_or(false) {
                    return Ok(());
                }
            }
        }
    }

    Err(anyhow!("Görsel panoya kopyalanamadı (wl-clipboard kurulu değilse: sudo pacman -S wl-clipboard)."))
}

/// Telefon galerisindeki fotoğrafı PC indirme klasörüne kopyalar.
pub fn download_gallery_photo(src: &Path, download_dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(download_dir)?;
    let name = src
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("foto.jpg");
    let mut dest = download_dir.join(name);
    if dest.exists() {
        let stem = dest
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("foto")
            .to_string();
        let ext = dest
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("jpg")
            .to_string();
        for i in 1..1000 {
            let cand = download_dir.join(format!("{}_{}.{}", stem, i, ext));
            if !cand.exists() {
                dest = cand;
                break;
            }
        }
    }
    fs::copy(src, &dest)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::encode_rgba_to_png_file;

    #[test]
    fn scans_dcim_folder_and_decodes_png_thumbnails() {
        let root = std::env::temp_dir().join(format!(
            "kdeconnect-gal-{}",
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let cam = root.join("DCIM/Camera");
        fs::create_dir_all(&cam).unwrap();
        let p = cam.join("test_shot.png");
        let rgba = vec![120u8; 4 * 4 * 4];
        encode_rgba_to_png_file(4, 4, &rgba, &p).unwrap();

        let photos = scan_phone_gallery(&root, 12).unwrap();
        assert_eq!(photos.len(), 1);
        assert_eq!(photos[0].name, "test_shot.png");
        assert_eq!(photos[0].folder_label, "Kamera");
        let thumb = photos[0].thumb.as_ref().unwrap();
        assert_eq!((thumb.width, thumb.height), (4, 4));
        assert_eq!(thumb.pixels.len(), 64);

        let _ = fs::remove_dir_all(root);
    }
}
