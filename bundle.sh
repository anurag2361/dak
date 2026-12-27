#!/bin/sh
# Builds "Dak.app" for macOS. Move it to /Applications to install it.
set -e
cd "$(dirname "$0")"
cargo build --release
app="target/Dak.app/Contents"
mkdir -p "$app/MacOS" "$app/Resources"
cp target/release/dak "$app/MacOS/"
cp assets/icon.icns "$app/Resources/"
cat > "$app/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Dak</string>
  <key>CFBundleIdentifier</key><string>local.dak</string>
  <key>CFBundleExecutable</key><string>dak</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --sign - "target/Dak.app"
echo "Built target/Dak.app"
