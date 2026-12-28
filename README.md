<div align="center">

<img src="assets/kdeconnect-cosmic-512.png" alt="KDE Connect COSMIC Logo" width="128" height="128" />

# KDE Connect COSMIC — Desktop

**COSMIC Desktop (CachyOS / Arch Linux) için sıfırdan saf Rust ile yazılmış, sıfır Qt/KDE bağımlılıklı KDE Connect v8 istemcisi.**

*A native pure-Rust KDE Connect v8 desktop client crafted for the System76 COSMIC Desktop (Wayland), with zero Qt/KDE dependencies.*

[![Release](https://img.shields.io/github/v/release/whateverxxtr/kdeconnect-cosmic?color=94EBEB&style=flat-square)](https://github.com/whateverxxtr/kdeconnect-cosmic/releases)
[![Rust](https://img.shields.io/badge/Rust-Edition%202021-DEA584?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Wayland / COSMIC](https://img.shields.io/badge/Desktop-COSMIC%20%2F%20Wayland-94EBEB?style=flat-square)](#)
[![Protocol](https://img.shields.io/badge/KDE%20Connect-Protocol%20v8%20%2F%20v7-94EBEB?style=flat-square)](#)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue?style=flat-square)](LICENSE)

[📥 Linux x86_64 İndir (`v0.6.0`)](https://github.com/whateverxxtr/kdeconnect-cosmic/raw/downloads/v0.6.0/kdeconnect-cosmic-v0.6.0-linux-x86_64.tar.gz) · [🏷️ Releases](https://github.com/whateverxxtr/kdeconnect-cosmic/releases/latest) · [📱 Android Uygulaması (Kotlin / Compose)](https://github.com/whateverxxtr/kdeconnect-cosmic-android)

</div>

---

## Nedir?

**KDE Connect COSMIC**, KDE / Qt kütüphaneleri kurmadan **COSMIC Desktop** ortamında akıcı, hafif ve tam özellikli bir telefon-bilgisayar köprüsü sunmak için saf **Rust** (`egui/eframe`, `tokio`, `rustls`, `zbus`) ile geliştirilmiştir.

Arka planda **`--daemon`** moduyla sıfır GPU tüketerek sistem tepsisinde (tray) çalışır; pencere kapatıldığında bağlantıyı koparmadan tepsiye çekilir ve tek tıkla anında açılır.

---

## Öne Çıkan Özellikler

- **Çoklu Ağ Keşfi & Güvenlik:** Çoklu arayüz UDP 1716 yayını, mDNS (`_kdeconnect._udp.`), **Tailscale VPN** (4.5G/5G üzerinden erişim), **QR kodla hızlı eşleştirme** ve Protokol v8 / v7 mTLS şifreleme.
- **Çoklu Cihaz Desteği:** Aynı anda birden fazla telefon veya tabletle bağlı kalma ve üst çubuktan anında geçiş.
- **Sıfır-GPU Arka Plan Modu (`--daemon`):** Sistem açılışında yalnızca hafif arka plan servisi ve zengin sistem tepsisi menüsü çalışır; GPU tüketmez.
- **Gelişmiş SMS, MMS & OTP:** Sohbet içi arama, okunmamış sayacı, hızlı yanıt şablonları, **MMS eklerini indirme/açma**, gelen **banka/doğrulama (OTP) kodlarını otomatik yakalayıp panoya kopyalama**.
- **Bildirim & Arama Yönetimi:** Masaüstü bildirimleri + satır içi hızlı yanıt, gelen aramada tek tıkla **Zili Sustur**, **Meşgulüm SMS'i** ve PC sesini geçici kısma.
- **Kablosuz Dosya, Galeri & Yedekleme:** SFTP (`sshfs`) ile telefon hafızasını yerel klasör olarak bağlama, son fotoğrafları ızgara önizleme ile açma/indirme/panoya kopyalama ve **Wi-Fi otomatik fotoğraf yedekleme**.
- **Misafir Cihaza QR ile Dosya Paylaşımı (AirDrop / LocalSend tarzı):** KDE Connect kurulu olmayan iPhone veya Android cihazlara tek seferlik yerel HTTP + QR kodla dosya/klasör (otomatik ZIP) paylaşma.
- **Tek Tıkla Ekran Yansıtma (`scrcpy`):** USB veya kablosuz Wi-Fi / Tailscale üzerinden sesli ekran yansıtma, çözünürlük & FPS seçimi ve telefon ekranını kapalı tutma.
- **Medya & Ses Kontrolü:** Çift yönlü **MPRIS** medya kontrolü ve **PipeWire / PulseAudio** sistem sesi & mikrofon mikseri.
- **Wayland Touchpad, Klavye & Sunum:** `/dev/uinput` tabanlı düşük gecikmeli kablosuz fare, Türkçe Unicode klavye ve sunum kumandası.
- **Kamera & Ekran Görüntüsü:** Telefon kamerasıyla uzaktan fotoğraf çekme ve PC ekran görüntüsünü (tam ekran veya seçili bölge) tek tıkla telefona gönderme.
- **Akıllı Otomasyonlar:** Düşük pil (%15) ve hedef şarj (%80–%100) uyarıları, telefon uzaklaşınca PC ekranını otomatik kilitleme / medyayı duraklatma, bağlanınca otomatik SFTP mount.

---

## Kurulum (CachyOS / Arch Linux / COSMIC)

### Seçenek 1 — Hazır Binary Paketi (En Hızlı)

[**Releases**](https://github.com/whateverxxtr/kdeconnect-cosmic/releases/latest) sayfasından `kdeconnect-cosmic-v0.6.0-linux-x86_64.tar.gz` arşivini indirip çıkarın:

```bash
tar -xzf kdeconnect-cosmic-v0.6.0-linux-x86_64.tar.gz
cd kdeconnect-cosmic-v0.6.0-linux-x86_64
./kdeconnect-rs
```

### Seçenek 2 — Arch / CachyOS Pacman Paketi (`PKGBUILD`)

```bash
git clone https://github.com/whateverxxtr/kdeconnect-cosmic.git
cd kdeconnect-cosmic
makepkg -si
```

### Seçenek 3 — AppImage + Masaüstü / Sağ Tık / Autostart Kurulumu

```bash
git clone https://github.com/whateverxxtr/kdeconnect-cosmic.git
cd kdeconnect-cosmic

# 1. Eksik araçları kurar, UFW & /dev/uinput kuralını ayarlar, derler ve AppImage üretir
bash kur-ve-paketle.sh

# 2. Uygulama menüsüne, dosya yöneticisi sağ tık "Telefona Gönder" aksiyonuna
#    ve sıfır-GPU otomatik başlatmaya (--daemon) ekler
bash sisteme-ekle.sh
```

### Önerilen İsteğe Bağlı Paketler

```bash
sudo pacman -S sshfs ffmpeg scrcpy android-tools wl-clipboard wtype grim slurp
```

---

## CLI & IPC Kısayolları

Uygulama çalışırken başka bir terminalden veya klavye kısayolundan tek-örnek IPC üzerinden komut gönderebilirsiniz:

```bash
kdeconnect-rs --daemon                     # Sıfır-GPU arka plan servisi (sistem tepsisi)
kdeconnect-rs --notify "Derleme bitti!"    # Telefona anında bildirim gönder
kdeconnect-rs --send-file dosya.pdf        # Dosya/klasör gönder
kdeconnect-rs --send-url "https://..."     # Linki telefonda aç
kdeconnect-rs --send-clipboard             # PC panosunu telefona gönder
kdeconnect-rs --ring                       # Telefonumu bul alarmını çal
kdeconnect-rs --take-photo                 # Telefon kamerasıyla fotoğraf çek
kdeconnect-rs --screenshot                 # Tam ekran görüntüsü → telefona gönder
kdeconnect-rs --screenshot-region          # Seçili bölge ekran görüntüsü → telefona gönder
kdeconnect-rs --mirror                     # scrcpy USB ekran yansıtma
kdeconnect-rs --mirror-wireless            # scrcpy kablosuz ekran yansıtma
```

---

## Güvenlik Duvarı (UFW)

UFW aktifse keşif ve mTLS aktarımı için şu portları açın (`kur-ve-paketle.sh` bunu otomatik yapar):

```bash
sudo ufw allow 1714:1764/tcp
sudo ufw allow 1714:1764/udp
sudo ufw allow 5353/udp
```

---

## Eşlik Eden Android Uygulaması

Aynı COSMIC tasarım dili, simgesi ve Protocol v8 mTLS motoruyla sıfırdan geliştirilen Android istemcisi:

➡️ **[`whateverxxtr/kdeconnect-cosmic-android`](https://github.com/whateverxxtr/kdeconnect-cosmic-android)**

---

## Lisans

Bu proje [MIT Lisansı](LICENSE) ile lisanslanmıştır.
