#!/bin/zsh
# 构建 1036VPN.app
# 用法：scripts/bundle.sh [内核路径]
# 内核路径默认取 kernel/zju-connect；不提供则 app 首次运行时内核显示「未安装」，可在 设置 › 内核 里下载
set -euo pipefail
cd "${0:A:h}/.."
KERNEL="${1:-kernel/zju-connect}"
APP="build/1036VPN.app"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

# 去掉二进制里的本机路径（cargo 源码路径）
RUSTFLAGS="--remap-path-prefix=$HOME=~" cargo build --release
[[ -d "$APP" ]] && trash "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/vpn1036 "$APP/Contents/MacOS/1036VPN"
cp packaging/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
if [[ -x "$KERNEL" ]]; then
  cp "$KERNEL" "$APP/Contents/Resources/zju-connect"
else
  echo "⚠️  未找到内核 $KERNEL，app 将不带内核"
fi
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>1036VPN</string>
  <key>CFBundleDisplayName</key><string>1036VPN</string>
  <key>CFBundleIdentifier</key><string>io.github.iceloon.1036vpn</string>
  <key>CFBundleExecutable</key><string>1036VPN</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --deep -s - "$APP"
echo "✅ $APP  ($(du -sh "$APP" | cut -f1))"
