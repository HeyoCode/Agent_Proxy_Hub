#!/usr/bin/env bash
set -euo pipefail

# 在 macOS 上构建 Tauri v2 + Rust 原生 Agent Proxy Hub.app 与 .dmg（零 .NET 运行时依赖）
TARGET="${1:-aarch64-apple-darwin}"
VERSION="${2:-2.9.2}"
ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/AgentProxyHub.app"
MACOS_DIR="$APP_DIR/Contents/MacOS"
RES_DIR="$APP_DIR/Contents/Resources"
STAGING_DIR="$DIST_DIR/dmg-staging"

if [ "${SKIP_WEB_BUILD:-0}" = "1" ]; then
  echo "[1/5] 已设置 SKIP_WEB_BUILD=1，复用已编译前端产物..."
  if [ ! -f "$ROOT_DIR/web/dist/index.html" ]; then
    echo "错误：未找到已编译前端产物 $ROOT_DIR/web/dist/index.html" >&2
    exit 1
  fi
else
  echo "[1/5] 编译 React Cult UI 前端..."
  pnpm --dir "$ROOT_DIR/web" build
fi

echo "[2/5] 编译 Rust Release 桌面端与 aph CLI ($TARGET)..."
cargo build --release --target "$TARGET" -p agent-proxy-hub -p aph-cli

echo "[3/5] 组装合规 .app 应用包与高清图标..."
rm -rf "$APP_DIR" "$STAGING_DIR"
mkdir -p "$MACOS_DIR" "$RES_DIR"
cp "$ROOT_DIR/target/$TARGET/release/AgentProxyHub" "$MACOS_DIR/AgentProxyHub"
cp "$ROOT_DIR/target/$TARGET/release/aph" "$MACOS_DIR/aph"
chmod 755 "$MACOS_DIR/AgentProxyHub" "$MACOS_DIR/aph"

# 按 Apple Bundle 规范将非代码前端静态资源放入 Contents/Resources/wwwroot（绝不放入 Contents/MacOS/）
cp -R "$ROOT_DIR/web/dist" "$RES_DIR/wwwroot"
cp "$ROOT_DIR/src-tauri/icons/icon.png" "$RES_DIR/icon.png"

# 生成 macOS 标准多分辨率 AppIcon.icns
if command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1 && [ -f "$ROOT_DIR/src-tauri/icons/icon.png" ]; then
  ICONSET_DIR="$DIST_DIR/AppIcon.iconset"
  rm -rf "$ICONSET_DIR"
  mkdir -p "$ICONSET_DIR"
  SRC_ICON="$ROOT_DIR/src-tauri/icons/icon.png"
  sips -s format png -z 16 16     "$SRC_ICON" --out "$ICONSET_DIR/icon_16x16.png" >/dev/null
  sips -s format png -z 32 32     "$SRC_ICON" --out "$ICONSET_DIR/icon_16x16@2x.png" >/dev/null
  sips -s format png -z 32 32     "$SRC_ICON" --out "$ICONSET_DIR/icon_32x32.png" >/dev/null
  sips -s format png -z 64 64     "$SRC_ICON" --out "$ICONSET_DIR/icon_32x32@2x.png" >/dev/null
  sips -s format png -z 128 128   "$SRC_ICON" --out "$ICONSET_DIR/icon_128x128.png" >/dev/null
  sips -s format png -z 256 256   "$SRC_ICON" --out "$ICONSET_DIR/icon_128x128@2x.png" >/dev/null
  sips -s format png -z 256 256   "$SRC_ICON" --out "$ICONSET_DIR/icon_256x256.png" >/dev/null
  sips -s format png -z 512 512   "$SRC_ICON" --out "$ICONSET_DIR/icon_256x256@2x.png" >/dev/null
  sips -s format png -z 512 512   "$SRC_ICON" --out "$ICONSET_DIR/icon_512x512.png" >/dev/null
  sips -s format png -z 1024 1024 "$SRC_ICON" --out "$ICONSET_DIR/icon_512x512@2x.png" >/dev/null
  iconutil -c icns "$ICONSET_DIR" -o "$RES_DIR/AppIcon.icns"
  rm -rf "$ICONSET_DIR"
fi

cat > "$APP_DIR/Contents/Info.plist" << EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>zh_CN</string>
  <key>CFBundleLocalizations</key>
  <array>
    <string>zh_CN</string>
    <string>en</string>
    <string>ru</string>
  </array>
  <key>CFBundleDisplayName</key>
  <string>Agent Proxy Hub</string>
  <key>CFBundleExecutable</key>
  <string>AgentProxyHub</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>com.heyocode.agentproxyhub</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Agent Proxy Hub</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>11.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

echo "[4/5] 执行由内向外 Ad-hoc 代码签名与严格密封校验..."
xattr -cr "$APP_DIR" 2>/dev/null || true
codesign --force --sign - --identifier "com.heyocode.agentproxyhub.cli" "$MACOS_DIR/aph"
codesign --force --sign - --identifier "com.heyocode.agentproxyhub" "$MACOS_DIR/AgentProxyHub"
codesign --force --sign - "$APP_DIR"
codesign --verify --deep --strict --verbose=2 "$APP_DIR"

echo "[5/5] 生成标准拖拽式 DMG 镜像与 SHA-256..."
DMG_ARCH="macos-arm64"
if [[ "$TARGET" == x86_64-* ]]; then
  DMG_ARCH="macos-x64"
fi
DMG_NAME="AgentProxyHub-v${VERSION}-${DMG_ARCH}.dmg"
DMG_PATH="$DIST_DIR/$DMG_NAME"
rm -f "$DMG_PATH"

mkdir -p "$STAGING_DIR"
ditto "$APP_DIR" "$STAGING_DIR/AgentProxyHub.app"
codesign --verify --deep --strict --verbose=2 "$STAGING_DIR/AgentProxyHub.app"
ln -s /Applications "$STAGING_DIR/Applications"

cat > "$STAGING_DIR/首次安装必读 (Read Me First).txt" << 'EOF'
Agent Proxy Hub — macOS 安装说明 / Installation Guide / Инструкция по установке

[简体中文]
1. 请先将 AgentProxyHub.app 拖入 Applications（应用程序）文件夹，切勿直接在磁盘映像窗口内双击运行。
2. 因开源版本未购买 Apple Developer ID 付费公证，macOS 首次打开从浏览器下载的应用若提示“已损坏”或“无法验证开发者”，请在「终端 (Terminal)」执行以下一行命令清除浏览器下载隔离标记后即可正常打开：
   xattr -cr /Applications/AgentProxyHub.app

[English]
1. Drag AgentProxyHub.app into the Applications folder first (do not launch directly inside the mounted DMG).
2. Because this open-source build is ad-hoc signed without paid Apple Notarization, if macOS reports "is damaged" or an unverified developer warning on first launch, run this command in Terminal to clear the browser quarantine attribute:
   xattr -cr /Applications/AgentProxyHub.app

[Русский]
1. Сначала перетащите AgentProxyHub.app в папку Applications (не запускайте напрямую из образа DMG).
2. Так как сборка с открытым исходным кодом подписана ad-hoc без платного нотариального заверения Apple, при сообщении «повреждено» или «неудачная проверка разработчика» выполните в Терминале одну команду для снятия атрибута карантина:
   xattr -cr /Applications/AgentProxyHub.app
EOF

xattr -cr "$STAGING_DIR" 2>/dev/null || true
hdiutil create -volname "Agent Proxy Hub v${VERSION}" -srcfolder "$STAGING_DIR" -ov -format UDZO "$DMG_PATH"
rm -rf "$STAGING_DIR"
shasum -a 256 "$DMG_PATH" > "${DMG_PATH}.sha256"
echo "macOS Rust v2 打包完成: $DMG_PATH"
