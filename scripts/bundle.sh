#!/bin/bash
# Собрать обычное macOS-приложение dist/Metamus.app из Rust-бинаря.
# Xcode-проект не нужен: только Command Line Tools и cargo.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if [ -f "$HOME/.cargo/env" ]; then
  # shellcheck disable=SC1091
  source "$HOME/.cargo/env"
fi

echo "== release build"
cargo build --release -p metamus-app

APP="$ROOT/dist/Metamus.app"
if [ "$APP" != "$ROOT/dist/Metamus.app" ]; then
  echo "неверный путь: $APP" >&2
  exit 1
fi
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$ROOT/target/release/metamus-app" "$APP/Contents/MacOS/metamus-app"
cp "$ROOT/crates/app/assets/Metamus.icns" "$APP/Contents/Resources/Metamus.icns"
# Стандартный Quick Look-хелпер: панель + автозапуск без System Events.
# Живёт отдельным .app с LSUIElement: не подменяет menu bar и не висит в Dock.
if command -v swiftc >/dev/null 2>&1; then
  HELPER_APP="$APP/Contents/Resources/qlpreview.app"
  rm -rf "$HELPER_APP"
  mkdir -p "$HELPER_APP/Contents/MacOS"
  mkdir -p "$ROOT/target/swift-module-cache"
  swiftc -module-cache-path "$ROOT/target/swift-module-cache" \
    "$ROOT/scripts/qlpreview.swift" \
    -o "$HELPER_APP/Contents/MacOS/qlpreview" \
    -framework AppKit -framework QuickLookUI

  cat > "$HELPER_APP/Contents/Info.plist" <<'HELPER_PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>ru</string>
  <key>CFBundleExecutable</key><string>qlpreview</string>
  <key>CFBundleIdentifier</key><string>com.alexander.metamus.qlpreview</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>qlpreview</string>
  <key>CFBundleDisplayName</key><string>metamus Quick Look</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
HELPER_PLIST
else
  echo "swiftc не найден — Quick Look будет без helper-а (qlmanage)" >&2
fi

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>ru</string>
  <key>CFBundleExecutable</key><string>metamus-app</string>
  <key>CFBundleIconFile</key><string>Metamus</string>
  <key>CFBundleIdentifier</key><string>com.alexander.metamus</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>Metamus</string>
  <key>CFBundleDisplayName</key><string>Metamus</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.music</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>metamus</string>
  <key>NSAppleEventsUsageDescription</key><string>metamus добавляет выбранные треки в Music по вашему действию.</string>
  <key>NSDocumentsFolderUsageDescription</key><string>metamus читает и правит теги выбранных вами музыкальных файлов.</string>
  <key>NSDesktopFolderUsageDescription</key><string>metamus читает и правит теги выбранных вами музыкальных файлов.</string>
  <key>NSDownloadsFolderUsageDescription</key><string>metamus читает и правит теги выбранных вами музыкальных файлов.</string>
</dict>
</plist>
PLIST

echo "== ad-hoc подпись"
codesign --force --deep --sign - "$APP"

echo "готово: $APP"
echo "открыть: open \"$APP\""
