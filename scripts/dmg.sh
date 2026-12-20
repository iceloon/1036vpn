#!/bin/zsh
# 生成 build/1036VPN-<版本>.dmg（内含 app + 「应用程序」快捷方式，拖进去即安装）
# 用法：scripts/dmg.sh [内核路径]   参数同 bundle.sh
set -euo pipefail
cd "${0:A:h}/.."
scripts/bundle.sh "$@"

VERSION=$(/usr/libexec/PlistBuddy -c "Print CFBundleShortVersionString" build/1036VPN.app/Contents/Info.plist)
DMG="build/1036VPN-${VERSION}.dmg"
STAGE=$(mktemp -d)
cp -R build/1036VPN.app "$STAGE/"
ln -s /Applications "$STAGE/Applications"
cp packaging/安装说明.txt "$STAGE/"
[[ -f "$DMG" ]] && trash "$DMG"
hdiutil create -quiet -volname "1036VPN ${VERSION}" -srcfolder "$STAGE" -fs HFS+ -format UDZO -ov "$DMG"
trash "$STAGE"
codesign --force -s - "$DMG"
echo "✅ $DMG  ($(du -h "$DMG" | cut -f1))"
