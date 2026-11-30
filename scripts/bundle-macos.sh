#!/bin/sh
# Wraps the release binary in "Starlink Tray.app" (menu-bar only, no Dock icon) and zips it.
#   cargo build --release && scripts/bundle-macos.sh   ->  target/release/Starlink-Tray-macos-arm64.zip
# ARCH names the zip (default: this Mac's arch); CI sets ARCH=universal after lipo-ing both builds.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=${ARCH:-$(uname -m)}; [ "$arch" = x86_64 ] && arch=x64
out=target/release
app="$out/Starlink Tray.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$out/starlink-tray" "$app/Contents/MacOS/starlink-tray"

iconset=$(mktemp -d)/AppIcon.iconset
mkdir -p "$iconset"
sips -z 16 16 assets/starlink-48.png --out "$iconset/icon_16x16.png" >/dev/null
cp assets/starlink-32.png "$iconset/icon_16x16@2x.png"
cp assets/starlink-32.png "$iconset/icon_32x32.png"
iconutil -c icns "$iconset" -o "$app/Contents/Resources/AppIcon.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Starlink Tray</string>
  <key>CFBundleDisplayName</key><string>Starlink Tray</string>
  <key>CFBundleIdentifier</key><string>dev.dfanso.starlink-tray</string>
  <key>CFBundleExecutable</key><string>starlink-tray</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSLocalNetworkUsageDescription</key>
  <string>Starlink Tray reads live stats from your Starlink dish (192.168.100.1) and pings your router to find where packet loss happens.</string>
</dict></plist>
PLIST

# Ad-hoc signature: enough to run on Apple silicon. Downloads still need the quarantine flag
# cleared once (see README), since the app isn't notarized.
codesign --force --deep --sign - "$app"
zip_name="Starlink-Tray-macos-$arch.zip"
rm -f "$out/$zip_name"
(cd "$out" && ditto -c -k --keepParent "Starlink Tray.app" "$zip_name")
echo "$out/$zip_name"
