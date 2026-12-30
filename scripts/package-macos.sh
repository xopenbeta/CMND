#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 ]]; then
    echo "usage: $0 <version>" >&2
    exit 1
fi

VERSION="$1"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

X86_BIN="target/x86_64-apple-darwin/release/cmnd"
ARM_BIN="target/aarch64-apple-darwin/release/cmnd"
if [[ ! -f "$X86_BIN" || ! -f "$ARM_BIN" ]]; then
    echo "Build both targets before packaging:" >&2
    echo "  cargo build --release -p cmnd --target x86_64-apple-darwin --features gpui_platform/runtime_shaders" >&2
    echo "  cargo build --release -p cmnd --target aarch64-apple-darwin --features gpui_platform/runtime_shaders" >&2
    exit 1
fi

APP="dist/CMND.app"
ZIP="dist/CMND-v${VERSION}-macos-universal.zip"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

lipo -create "$X86_BIN" "$ARM_BIN" -output "$APP/Contents/MacOS/CMND"
chmod +x "$APP/Contents/MacOS/CMND"
cp packaging/Info.plist "$APP/Contents/Info.plist"
cp packaging/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "$APP/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${VERSION}" "$APP/Contents/Info.plist"

# Ad-hoc signature: this avoids the unsigned-binary warning, but a release
# still needs Apple notarization to open without the usual Gatekeeper prompt.
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP"

rm -f "$ZIP" dist/SHA256SUMS.txt
(
    cd dist
    ditto -c -k --sequesterRsrc --keepParent CMND.app "CMND-v${VERSION}-macos-universal.zip"
    shasum -a 256 "CMND-v${VERSION}-macos-universal.zip" > SHA256SUMS.txt
)

echo "Packaged $ZIP"
