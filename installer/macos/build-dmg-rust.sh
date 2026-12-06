#!/usr/bin/env bash
set -euo pipefail

# 在 macOS 上构建 Tauri v2 + Rust 原生 Agent Proxy Hub.app 与 .dmg（零 .NET 运行时依赖）
TARGET="${1:-aarch64-apple-darwin}"
VERSION="${2:-2.6.4}"
ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/AgentProxyHub.app"
MACOS_DIR="$APP_DIR/Contents/MacOS"
RES_DIR="$APP_DIR/Contents/Resources"

if [ "${SKIP_WEB_BUILD:-0}" = "1" ]; then
  echo "[1/4] 已设置 SKIP_WEB_BUILD=1，复用已编译前端产物..."
  if [ ! -f "$ROOT_DIR/src/AgentProxyHub.Host/wwwroot/index.html" ]; then
    echo "错误：未找到已编译前端产物 $ROOT_DIR/src/AgentProxyHub.Host/wwwroot/index.html" >&2
    exit 1
  fi
else
  echo "[1/4] 编译 React Cult UI 前端..."
  pnpm --dir "$ROOT_DIR/web" build
fi

echo "[2/4] 编译 Rust Release 桌面端与 aph CLI ($TARGET)..."
cargo build --release --target "$TARGET" -p agent-proxy-hub -p aph-cli

echo "[3/4] 组装 .app 应用包..."
rm -rf "$APP_DIR"
mkdir -p "$MACOS_DIR" "$RES_DIR"
cp "$ROOT_DIR/target/$TARGET/release/AgentProxyHub" "$MACOS_DIR/AgentProxyHub"
cp "$ROOT_DIR/target/$TARGET/release/aph" "$MACOS_DIR/aph"
chmod +x "$MACOS_DIR/AgentProxyHub" "$MACOS_DIR/aph"
cp -R "$ROOT_DIR/src/AgentProxyHub.Host/wwwroot" "$MACOS_DIR/wwwroot"
cp "$ROOT_DIR/src-tauri/icons/icon.png" "$RES_DIR/icon.png"

cat > "$APP_DIR/Contents/Info.plist" << EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>AgentProxyHub</string>
  <key>CFBundleIdentifier</key>
  <string>com.heyocode.agentproxyhub</string>
  <key>CFBundleName</key>
  <string>Agent Proxy Hub</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

echo "[4/4] 生成 DMG 镜像与 SHA-256..."
DMG_ARCH="macos-arm64"
if [[ "$TARGET" == x86_64-* ]]; then
  DMG_ARCH="macos-x64"
fi
DMG_NAME="AgentProxyHub-v${VERSION}-${DMG_ARCH}.dmg"
DMG_PATH="$DIST_DIR/$DMG_NAME"
rm -f "$DMG_PATH"
hdiutil create -volname "Agent Proxy Hub v${VERSION}" -srcfolder "$APP_DIR" -ov -format UDZO "$DMG_PATH"
shasum -a 256 "$DMG_PATH" > "${DMG_PATH}.sha256"
echo "macOS Rust v2 打包完成: $DMG_PATH"
