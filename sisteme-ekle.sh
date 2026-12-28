#!/usr/bin/env bash
set -euo pipefail

OUT_NAME="KDEConnect-COSMIC-v6-x86_64.AppImage"
if [ ! -f "$OUT_NAME" ]; then
    echo "[!] Önce 'bash kur-ve-paketle.sh' çalıştırarak AppImage dosyasını üret."
    exit 1
fi

mkdir -p "$HOME/.local/bin" \
         "$HOME/.local/share/applications" \
         "$HOME/.local/share/icons/hicolor/48x48/apps" \
         "$HOME/.local/share/icons/hicolor/64x64/apps" \
         "$HOME/.local/share/icons/hicolor/128x128/apps" \
         "$HOME/.local/share/icons/hicolor/256x256/apps" \
         "$HOME/.local/share/icons/hicolor/512x512/apps" \
         "$HOME/.config/autostart"

cp "$OUT_NAME" "$HOME/.local/bin/KDEConnect-COSMIC.AppImage"
chmod +x "$HOME/.local/bin/KDEConnect-COSMIC.AppImage"
ln -sf "$HOME/.local/bin/KDEConnect-COSMIC.AppImage" "$HOME/.local/bin/kdeconnect-rs"

# Eski sürümdeki scalable SVG simge önbelleğini gölgelemesin diye temizle
rm -f "$HOME/.local/share/icons/hicolor/scalable/apps/kdeconnect-cosmic.svg"
cp "assets/kdeconnect-cosmic-48.png"  "$HOME/.local/share/icons/hicolor/48x48/apps/kdeconnect-cosmic.png"
cp "assets/kdeconnect-cosmic-64.png"  "$HOME/.local/share/icons/hicolor/64x64/apps/kdeconnect-cosmic.png"
cp "assets/kdeconnect-cosmic-128.png" "$HOME/.local/share/icons/hicolor/128x128/apps/kdeconnect-cosmic.png"
cp "assets/kdeconnect-cosmic.png"     "$HOME/.local/share/icons/hicolor/256x256/apps/kdeconnect-cosmic.png"
cp "assets/kdeconnect-cosmic-512.png" "$HOME/.local/share/icons/hicolor/512x512/apps/kdeconnect-cosmic.png"

cat <<EOF > "$HOME/.local/share/applications/kdeconnect-cosmic.desktop"
[Desktop Entry]
Type=Application
Name=KDE Connect COSMIC
Comment=COSMIC uyumlu saf Rust KDE Connect istemcisi
Exec=$HOME/.local/bin/KDEConnect-COSMIC.AppImage
Icon=kdeconnect-cosmic
Categories=Utility;Network;
Terminal=false
StartupWMClass=kdeconnect-rs
EOF

# Dosya yöneticilerinde (COSMIC Files / Nautilus / Thunar / Dolphin) "Birlikte Aç / Telefona Gönder" entegrasyonu
# Not: inode/directory özellikle hariç tutulur; aksi hâlde xdg-open ile klasör açma varsayılanı bozulabilir.
cat <<EOF > "$HOME/.local/share/applications/kdeconnect-cosmic-send.desktop"
[Desktop Entry]
Type=Application
Name=Telefona Gönder (KDE Connect)
Comment=Seçili dosyaları telefona gönder
Exec=$HOME/.local/bin/KDEConnect-COSMIC.AppImage --send-file %F
Icon=kdeconnect-cosmic
MimeType=application/octet-stream;image/*;video/*;audio/*;text/*;application/pdf;application/zip;
NoDisplay=true
Terminal=false
EOF

# Önceki kurulumdan inode/directory varsayılanı bu uygulamaya takılı kaldıysa sistem dosya yöneticisine döndür
if [ -f "$HOME/.config/mimeapps.list" ]; then
    sed -i '/^inode\/directory=.*kdeconnect-cosmic-send\.desktop/d' "$HOME/.config/mimeapps.list" || true
fi
if command -v xdg-mime >/dev/null 2>&1; then
    CUR_DIR_HANDLER="$(xdg-mime query default inode/directory 2>/dev/null || true)"
    if [ "$CUR_DIR_HANDLER" = "kdeconnect-cosmic-send.desktop" ] || [ -z "$CUR_DIR_HANDLER" ]; then
        for fm_desktop in com.system76.CosmicFiles.desktop org.kde.dolphin.desktop org.gnome.Nautilus.desktop thunar.desktop nemo.desktop pcmanfm.desktop; do
            if [ -f "/usr/share/applications/$fm_desktop" ]; then
                xdg-mime default "$fm_desktop" inode/directory >/dev/null 2>&1 || true
                break
            fi
        done
    fi
fi

# Sistem açılışında sıfır GPU tüketen arka plan servisiyle başla (--daemon)
cat <<EOF > "$HOME/.config/autostart/kdeconnect-cosmic.desktop"
[Desktop Entry]
Type=Application
Name=KDE Connect COSMIC
Comment=COSMIC uyumlu saf Rust KDE Connect istemcisi
Exec=$HOME/.local/bin/KDEConnect-COSMIC.AppImage --daemon
Icon=kdeconnect-cosmic
Categories=Utility;Network;
Terminal=false
StartupWMClass=kdeconnect-rs
EOF

if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$HOME/.local/share/icons/hicolor" >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$HOME/.local/share/applications" >/dev/null 2>&1 || true
fi

echo "[✓] Uygulama, sağ tık 'Telefona Gönder' aksiyonu, CLI kısayolu (~/.local/bin/kdeconnect-rs) ve sıfır-GPU otomatik arka plan servisi (--daemon) eklendi."
