KDE Connect COSMIC (Saf Rust v6 — Tam Özellikli Sürüm)
======================================================

Öne Çıkan Özellikler
--------------------
- Otomatik Cihaz Keşfi: Çoklu ağ arayüzü UDP yayın, mDNS, Protokol v8/v7, QR eşleştirme ve Tailscale (4.5G/5G).
- Çoklu Cihaz: Aynı anda birden fazla telefon/tabletle bağlı kalma ve üst çubuktan tek tıkla geçiş.
- Tek Tıkla Telefon Ekranını Yansıtma (`scrcpy`): USB veya kablosuz Wi-Fi/Tailscale üzerinden sesli ekran yansıtma, telefon ekranını kapalı tutma, çözünürlük & FPS ayarı.
- Telefon Fotoğraf Galerisi: SFTP üzerinden Kamera & Ekran Görüntüsü klasörlerindeki son 36 fotoğrafı önizleme ızgarasıyla görme; tek tıkla Aç, İndir veya PC panosuna kopyala.
- Misafir Cihaza QR ile Dosya Paylaş (Uygulamasız — AirDrop/LocalSend tarzı): KDE Connect kurulu olmayan iPhone/Android cihazlar için tek seferlik güvenli yerel HTTP + QR indirme linki (klasörler otomatik ZIP olur).
- Çift Yönlü Medya Kontrolü (MPRIS) & PC Sistem Sesi / Mikrofon (PipeWire).
- Uzaktan Ekran Kilitleme (`kdeconnect.lock`), Uzaktan Komutlar (`kdeconnect.runcommand`), Touchpad / Klavye / Sunum Kumandası (`/dev/uinput`).
- Telefon Kamerasıyla Fotoğraf Çek (`kdeconnect.photo.request`) & Anında Ekran Görüntüsü → Telefon.
- Gelişmiş SMS & Gelen Arama:
  * MMS eklerini (`kdeconnect.sms.request_attachment`) indirme & açma, sohbet içi arama, okunmamış sayacı ve hızlı yanıt şablonları
  * Gelen aramada tek tıkla **Zili Sustur** (`kdeconnect.telephony.request_mute`) ve **Meşgulüm SMS'i**
  * Otomatik banka/OTP kodu yakalama & kopyalama
- Akıllı Otomasyonlar:
  * Düşük pil (%15 altı) ve hedef şarj (%80–%100 "şarjdan çıkar") bildirimleri + ses efektleri
  * Telefon uzaklaşınca PC ekranını otomatik kilitleme / medyayı duraklatma (bekleme süresi ayarlı)
  * Telefon bağlanınca SFTP otomatik bağlama ve gelen aramada PC sesini geçici susturma
- Zengin Sistem Tepsisi Menüsü, JSON Ayar/Komut Yedekleme, Sistem Sağlığı & Tanılama Paneli.
- Tek Örnek IPC & CLI Kısayolları:
  * `kdeconnect-rs --notify "Derleme bitti!"` (PC'den telefona anında bildirim)
  * `kdeconnect-rs --mirror` / `--mirror-wireless` (ekran yansıtma)
  * `kdeconnect-rs --send-file <dosya/klasör...>` (dosya yöneticisi sağ tık "Telefona Gönder")
  * `kdeconnect-rs --send-url <url>` / `--ring` / `--send-clipboard` / `--take-photo`
  * `kdeconnect-rs --screenshot` / `--screenshot-region` / `--minimized`

Kurulum (CachyOS / Arch / COSMIC)
---------------------------------
1. Derle ve AppImage + `/dev/uinput` udev kuralını kur:
   bash kur-ve-paketle.sh

2. Uygulama menüsüne, sağ tık menüsüne ve sessiz otomatik başlatmaya ekle:
   bash sisteme-ekle.sh

3. (Alternatif) Doğrudan yerel pacman paketi olarak kur:
   makepkg -si

İsteğe Bağlı Önerilen Paketler
------------------------------
sudo pacman -S sshfs ffmpeg scrcpy android-tools wl-clipboard wtype grim slurp
