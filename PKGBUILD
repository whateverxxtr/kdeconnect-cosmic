# Maintainer: KDE Connect COSMIC Rust
pkgname=kdeconnect-cosmic-rs
pkgver=0.6.0
pkgrel=5
pkgdesc="COSMIC tema uyumlu saf Rust KDE Connect istemcisi (scrcpy, Galeri, Misafir QR, MMS, Medya, Ses, Touchpad, SFTP, Kilit, Otomasyon, IPC)"
arch=('x86_64')
license=('MIT')
depends=('glibc' 'gcc-libs' 'xdg-utils')
optdepends=('sshfs: Kablosuz telefon hafizasini yerel klasor olarak baglama ve galeri tarama'
            'ffmpeg: Fotograf galerisinde JPEG/WebP/HEIC kucuk onizleme olusturma'
            'scrcpy: Telefon ekranini PC ye yansitma ve kontrol etme'
            'android-tools: Kablosuz scrcpy baglantisi icin adb'
            'wl-clipboard: Wayland gorsel pano yedegi'
            'wtype: Wayland Unicode sanal klavye yedegi'
            'grim: Wayland tam ekran goruntusu -> telefona gonder'
            'slurp: Wayland bolge secerek ekran goruntusu -> telefona gonder')
makedepends=('rust' 'cargo')

build() {
    cd "$startdir"
    cargo build --release
}

package() {
    cd "$startdir"
    install -Dm755 "target/release/kdeconnect-rs" "$pkgdir/usr/bin/kdeconnect-rs"
    install -Dm644 "assets/kdeconnect-cosmic-48.png" "$pkgdir/usr/share/icons/hicolor/48x48/apps/kdeconnect-cosmic.png"
    install -Dm644 "assets/kdeconnect-cosmic-64.png" "$pkgdir/usr/share/icons/hicolor/64x64/apps/kdeconnect-cosmic.png"
    install -Dm644 "assets/kdeconnect-cosmic-128.png" "$pkgdir/usr/share/icons/hicolor/128x128/apps/kdeconnect-cosmic.png"
    install -Dm644 "assets/kdeconnect-cosmic.png" "$pkgdir/usr/share/icons/hicolor/256x256/apps/kdeconnect-cosmic.png"
    install -Dm644 "assets/kdeconnect-cosmic-512.png" "$pkgdir/usr/share/icons/hicolor/512x512/apps/kdeconnect-cosmic.png"

    install -dm755 "$pkgdir/usr/lib/udev/rules.d"
    cat <<'EOF' > "$pkgdir/usr/lib/udev/rules.d/99-kdeconnect-cosmic-uinput.rules"
KERNEL=="uinput", SUBSYSTEM=="misc", MODE="0660", GROUP="input", TAG+="uaccess", OPTIONS+="static_node=uinput"
EOF

    install -dm755 "$pkgdir/usr/share/applications"
    cat <<'EOF' > "$pkgdir/usr/share/applications/kdeconnect-cosmic.desktop"
[Desktop Entry]
Type=Application
Name=KDE Connect COSMIC
Comment=COSMIC uyumlu saf Rust KDE Connect istemcisi
Exec=kdeconnect-rs
Icon=kdeconnect-cosmic
Categories=Utility;Network;
Terminal=false
StartupWMClass=kdeconnect-rs
EOF

    cat <<'EOF' > "$pkgdir/usr/share/applications/kdeconnect-cosmic-send.desktop"
[Desktop Entry]
Type=Application
Name=Telefona Gönder (KDE Connect)
Comment=Seçili dosyaları telefona gönder
Exec=kdeconnect-rs --send-file %F
Icon=kdeconnect-cosmic
MimeType=application/octet-stream;image/*;video/*;audio/*;text/*;application/pdf;application/zip;
NoDisplay=true
Terminal=false
EOF
}
