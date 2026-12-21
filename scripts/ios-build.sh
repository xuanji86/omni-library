#!/bin/bash
# Use separate linking directories: device arm64 and simulator arm64 are not interchangeable.
set -euo pipefail
cd "$(dirname "$0")/.."
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
export IPHONEOS_DEPLOYMENT_TARGET=18.0
ipa=
sdk=${1:-iphonesimulator}
config=${2:-debug}
# Public IPAs have their own build directory and never inherit personal signing settings.
if [[ "$sdk" = ipa ]]; then
  unset OMNI_DEVELOPMENT_TEAM OMNI_DEVICE_UDID OMNI_BUNDLE_ID
  sdk=iphoneos
  config=release
  ipa="$PWD/target/Omni-Library-iOS-arm64-unsigned.ipa"
fi
args=(--lib --locked)
case "$config" in release) args+=(--release);; debug) ;; *) exit 2;; esac
case "$sdk" in
  iphonesimulator) target=aarch64-apple-ios-sim; dest="generic/platform=iOS Simulator"; out="${OMNI_IOS_DERIVED:-$PWD/target/ios-derived}";;
  iphoneos) target=aarch64-apple-ios; dest="generic/platform=iOS"; out="$PWD/target/ios-device"
    if [[ -n "$ipa" ]]; then out="$PWD/target/ios-unsigned"; fi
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
if [[ -z "$ipa" ]]; then
  echo "$app"
  exit 0
fi

version=$(node -p "require('./src-tauri/tauri.conf.json').version")
plist="$app/Info.plist"
for key in CFBundleShortVersionString CFBundleVersion; do
  if [[ "$(plutil -extract "$key" raw "$plist")" != "$version" ]]; then
    echo "$key must match $version in the iOS project and Info.plist" >&2
    exit 1
  fi
done
test "$(plutil -extract DTPlatformName raw "$plist")" = iphoneos
test "$(plutil -extract UIDeviceFamily json -o - "$plist")" = '[1,2]'
test "$(plutil -extract CFBundleIdentifier raw "$plist")" = "$(node -p "require('./src-tauri/tauri.conf.json').identifier")"
xcrun lipo "$app/Omni Library" -verify_arch arm64
if [[ -n "$(find "$app" \( -name _CodeSignature -o -name '*.mobileprovision' -o -name '*.p12' \) -print)" ]] ||
   codesign -d "$app" 2>/dev/null; then
  echo "Refusing to package signing material in the public IPA" >&2
  exit 1
fi
stage=$(mktemp -d "$out/ipa.XXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/Payload"
ditto --norsrc --noextattr "$app" "$stage/Payload/Omni Library.app"
(cd "$stage" && COPYFILE_DISABLE=1 zip -qrX app.ipa Payload)
unzip -tq "$stage/app.ipa"
mv "$stage/app.ipa" "$ipa"
echo "$ipa"
