#!/bin/sh
# Build a minimal smallSkydive.app bundle around the release binary.
# A bundle gets its own TCC identity for Screen Recording / Accessibility.
set -eu
cd "$(dirname "$0")/.."
cargo build --release
APP="dist/smallSkydive.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp target/release/smalldive "$APP/Contents/MacOS/smalldive"
cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>smallSkydive</string>
  <key>CFBundleDisplayName</key><string>smallSkydive</string>
  <key>CFBundleIdentifier</key><string>com.smallskydive.app</string>
  <key>CFBundleExecutable</key><string>smalldive</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>0.1.0</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$APP" >/dev/null 2>&1 || true
echo "built $APP"
