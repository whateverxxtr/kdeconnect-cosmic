#!/usr/bin/env bash
set -euo pipefail

APP_NAME="kdeconnect-rs"
OUT_NAME="KDEConnect-COSMIC-v6-x86_64.AppImage"

echo "[1/5] Eksik derleme ve özellik paketleri kontrol ediliyor (CachyOS / Arch)..."
MISSING=()
command -v cargo >/dev/null 2>&1 || MISSING+=(rust)
command -v cc >/dev/null 2>&1 || MISSING+=(base-devel)
command -v curl >/dev/null 2>&1 || MISSING+=(curl)

FEATURE_PKGS=(sshfs ffmpeg scrcpy android-tools wl-clipboard wtype grim slurp)
for pkg in "${FEATURE_PKGS[@]}"; do
    pacman -Q "$pkg" >/dev/null 2>&1 || MISSING+=("$pkg")
done

if [ ${#MISSING[@]} -gt 0 ]; then
    echo "Eksik paketler kuruluyor: ${MISSING[*]}"
    sudo pacman -S --needed --noconfirm "${MISSING[@]}"
fi

if command -v ufw >/dev/null 2>&1; then
    if sudo ufw status | grep -q "Status: active"; then
        echo "[*] UFW aktif, KDE Connect (1714:1764) ve mDNS (5353/udp) portları açılıyor..."
        sudo ufw allow 1714:1764/tcp >/dev/null
        sudo ufw allow 1714:1764/udp >/dev/null
        sudo ufw allow 5353/udp >/dev/null
        sudo ufw reload >/dev/null
    fi
fi

if [ -d /etc/udev/rules.d ] && [ ! -f /etc/udev/rules.d/99-kdeconnect-cosmic-uinput.rules ]; then
    echo "[*] COSMIC Wayland Touchpad & Klavye için /dev/uinput udev kuralı ayarlanıyor..."
    printf 'KERNEL=="uinput", SUBSYSTEM=="misc", MODE="0660", GROUP="input", TAG+="uaccess", OPTIONS+="static_node=uinput"\n' \
        | sudo tee /etc/udev/rules.d/99-kdeconnect-cosmic-uinput.rules >/dev/null || true
    sudo modprobe uinput 2>/dev/null || true
    sudo udevadm control --reload-rules 2>/dev/null || true
    sudo udevadm trigger /dev/uinput 2>/dev/null || true
    sudo setfacl -m "u:${USER}:rw" /dev/uinput 2>/dev/null || true
fi

echo "[2/5] KDE Connect COSMIC derleniyor..."
cargo build --release

echo "[3/5] AppDir yapısı ve uygulama simgesi hazırlanıyor..."
rm -rf AppDir
mkdir -p AppDir/usr/bin
cp "target/release/${APP_NAME}" "AppDir/usr/bin/${APP_NAME}"
cp "assets/kdeconnect-cosmic.png" "AppDir/${APP_NAME}.png"
cp "assets/kdeconnect-cosmic.png" "AppDir/.DirIcon"

cat <<'EOF' > AppDir/AppRun
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/kdeconnect-rs" "$@"
EOF
chmod +x AppDir/AppRun

cat <<'EOF' > "AppDir/${APP_NAME}.desktop"
[Desktop Entry]
Type=Application
Name=KDE Connect COSMIC
Comment=COSMIC uyumlu saf Rust KDE Connect istemcisi
Exec=kdeconnect-rs
Icon=kdeconnect-rs
Categories=Utility;Network;
Terminal=false
EOF

echo "[4/5] appimagetool kontrol ediliyor..."
if command -v appimagetool >/dev/null 2>&1; then
    TOOL="appimagetool"
else
    TOOL="./appimagetool-x86_64.AppImage"
    if [ ! -f "$TOOL" ]; then
        curl -fL "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage" -o "$TOOL"
        chmod +x "$TOOL"
    fi
fi

echo "[5/5] AppImage oluşturuluyor..."
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" AppDir "$OUT_NAME"

echo ""
echo "[✓] Hazır: ./${OUT_NAME}"
echo "    Uygulama menüsüne + otomatik başlatmaya eklemek için: bash sisteme-ekle.sh"
echo "    Alternatif yerel CachyOS paketi için:                 makepkg -si"
