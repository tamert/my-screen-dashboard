#!/bin/sh
# Release derler, ~/Applications/Dashboard.app paketler ve oturum açılışına ekler.
set -e
cd "$(dirname "$0")"
cargo build --release
# gerçekçi tema fontu: sistemdeki değişken SF Rounded'ın 500 ağırlıklı kopyası (Apple fontu, repoya girmez). Olmazsa Nunito kullanılır.
# 800 ağırlıklı kopya yalnız sıcaklık ve kartlardaki büyük sayı için; yoksa onlar da 500 ile basılır.
for W in 500 800; do
  SF="$HOME/.config/dashboard/sf_rounded.ttf"
  [ "$W" = 500 ] || SF="$HOME/.config/dashboard/sf_rounded_$W.ttf"
  [ -f "$SF" ] && continue
  [ -x arsiv/venv/bin/python ] || { python3 -m venv arsiv/venv && arsiv/venv/bin/pip -q install fonttools; } || true
  mkdir -p "$(dirname "$SF")"
  arsiv/venv/bin/python -m fontTools.varLib.instancer -q /System/Library/Fonts/SFNSRounded.ttf wght=$W GRAD=400 -o "$SF" || true
done
APP="$HOME/Applications/Dashboard.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp assets/icon.icns "$APP/Contents/Resources/icon.icns"
cp target/release/dashboard "$APP/Contents/MacOS/dashboard"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Dashboard</string>
  <key>CFBundleIdentifier</key><string>local.my-screen-dashboard</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundleExecutable</key><string>dashboard</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
osascript -e "tell application \"System Events\" to if not (exists login item \"Dashboard\") then make login item at end with properties {path:\"$APP\", hidden:false}"
touch "$APP"  # Finder ikon önbelleğini tazele
echo "Kuruldu: $APP (oturum açılışında başlar)"
