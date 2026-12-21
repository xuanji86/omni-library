#!/bin/bash
# Use separate linking directories: device arm64 and simulator arm64 are not interchangeable.
set -euo pipefail
cd "$(dirname "$0")/.."
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
export IPHONEOS_DEPLOYMENT_TARGET=18.0
sdk=${1:-iphonesimulator}
config=${2:-debug}
args=(--lib --locked)
case "$config" in release) args+=(--release);; debug) ;; *) exit 2;; esac
case "$sdk" in
  iphonesimulator) target=aarch64-apple-ios-sim; dest="generic/platform=iOS Simulator"; out="${OMNI_IOS_DERIVED:-$PWD/target/ios-derived}";;
  iphoneos) target=aarch64-apple-ios; dest="generic/platform=iOS"; out="$PWD/target/ios-device"
    if [[ -n "${OMNI_DEVICE_UDID:-}" ]]; then dest="platform=iOS,id=$OMNI_DEVICE_UDID"; fi;;
  *) exit 2;;
esac
npm run build >/dev/null
mkdir -p src-tauri/gen/apple/assets src-tauri/gen/apple/Externals
(cd src-tauri && cargo build "${args[@]}" --features custom-protocol --target "$target")
libdir="$PWD/target/$target/$config/ios-link"
mkdir -p "$libdir"
cp "target/$target/$config/libomni_library_lib.a" "$libdir/libapp.a"
sign=(CODE_SIGNING_ALLOWED=NO)
if [[ "$sdk" = iphoneos && -n "${OMNI_DEVELOPMENT_TEAM:-}" ]]; then
  sign=(-allowProvisioningUpdates CODE_SIGN_STYLE=Automatic "DEVELOPMENT_TEAM=$OMNI_DEVELOPMENT_TEAM" "CODE_SIGN_IDENTITY=Apple Development")
  if [[ -n "${OMNI_DEVICE_UDID:-}" ]]; then sign+=(-allowProvisioningDeviceRegistration); fi
fi
if [[ -n "${OMNI_BUNDLE_ID:-}" ]]; then sign+=("PRODUCT_BUNDLE_IDENTIFIER=$OMNI_BUNDLE_ID"); fi
OMNI_PREBUILT_RUST=1 xcodebuild -quiet -destination-timeout 300 -project src-tauri/gen/apple/omni-library.xcodeproj \
  -scheme omni-library_iOS -configuration "$config" -sdk "$sdk" -destination "$dest" \
  -derivedDataPath "$out" "OMNI_RUST_LIB_DIR=$libdir" "${sign[@]}" build
app="$out/Build/Products/$config-$sdk/Omni Library.app"
test -x "$app/Omni Library"
echo "$app"
