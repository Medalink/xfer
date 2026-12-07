#!/usr/bin/env bash
# Builds the macOS .app and .dmg of xfer from an exported source tree, signs them with a Developer ID identity,
# notarizes and staples both, and launch-checks the result. scripts/release.mjs runs it on the Mac over ssh.
#
#   build-macos.sh --src DIR --version X.Y.Z[-beta] --out DIR [--arch universal|arm64] [--no-notarize]
#
# Output in --out: xfer_<version>_macos.dmg, xfer_<version>_macos.app.tar.gz (the updater payload, signed by the
# caller) and evidence.txt (the codesign, spctl and stapler output). The updater key never comes here.
#
# Environment: XFER_APPLE_ENV (a file that sets ASC_KEY_ID, ASC_ISSUER_ID, ASC_KEY_PATH, APPLE_TEAM_ID),
# XFER_APPLE_KEYCHAIN and XFER_APPLE_KEYCHAIN_PASS_FILE (the signing keychain and the file holding its password),
# XFER_BUILD_LOCK (optional script that defines apple_build_lock / apple_build_unlock), XFER_TARGET_DIR.
set -euo pipefail

fail() { echo "FAIL: $*" >&2; exit 1; }

if [ -z "${XFER_CAFFEINATED:-}" ] && command -v caffeinate >/dev/null; then
  XFER_CAFFEINATED=1 exec caffeinate -ims /bin/bash "$0" "$@"
fi

src='' version='' out='' arch=universal notarize=1
while [ $# -gt 0 ]; do
  case "$1" in
    --src) src=${2:?}; shift 2 ;;
    --version) version=${2:?}; shift 2 ;;
    --out) out=${2:?}; shift 2 ;;
    --arch) arch=${2:?}; shift 2 ;;
    --no-notarize) notarize=0; shift ;;
    *) fail "unknown argument $1" ;;
  esac
done
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-beta)?$ ]] || fail '--version must look like 1.2.3 or 1.2.3-beta'
[ -d "$src/app" ] || fail "--src $src is not an xfer source tree"
case "$arch" in universal|arm64) ;; *) fail '--arch must be universal or arm64' ;; esac
mkdir -p "$out"

if [ -n "${XFER_BUILD_LOCK:-}" ] && [ -f "$XFER_BUILD_LOCK" ]; then
  # shellcheck source=/dev/null
  source "$XFER_BUILD_LOCK"
  apple_build_lock "xfer $version" 5400 || fail 'another Apple build held the Mac for 5400 seconds'
  trap 'apple_build_unlock' EXIT
fi

cd "$src"
target=${XFER_TARGET_DIR:-$src/../target}
export CARGO_TARGET_DIR="$target" CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}
evidence="$out/evidence.txt"
: >"$evidence"
note() { echo "$*" | tee -a "$evidence"; }

signed=adhoc
if [ -n "${XFER_APPLE_ENV:-}" ] && [ -f "$XFER_APPLE_ENV" ] && [ -n "${XFER_APPLE_KEYCHAIN:-}" ] && [ -f "$XFER_APPLE_KEYCHAIN" ]; then
  # shellcheck source=/dev/null
  source "$XFER_APPLE_ENV"
  security unlock-keychain -p "$(cat "$XFER_APPLE_KEYCHAIN_PASS_FILE")" "$XFER_APPLE_KEYCHAIN"
  identity="$(security find-identity -v -p codesigning "$XFER_APPLE_KEYCHAIN" | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)"
  [ -n "$identity" ] || fail 'no Developer ID Application identity in the signing keychain'
  export APPLE_SIGNING_IDENTITY="$identity" APPLE_TEAM_ID
  if [ "$notarize" = 1 ]; then export APPLE_API_KEY="$ASC_KEY_ID" APPLE_API_ISSUER="$ASC_ISSUER_ID" APPLE_API_KEY_PATH="$ASC_KEY_PATH"; fi
  signed=developer-id
fi
[ "$signed" = developer-id ] || fail 'the Developer ID identity or the App Store Connect key is not set up on this Mac'

(cd ui && pnpm install --frozen-lockfile)
(cd ui && pnpm build)

mkdir -p app/binaries
if [ "$arch" = universal ]; then
  triple=universal-apple-darwin
  for t in aarch64-apple-darwin x86_64-apple-darwin; do
    rustup target add "$t" >/dev/null
    cargo build --release --locked -p xfer --target "$t"
    cp "$target/$t/release/xfer" "app/binaries/xfer-$t"
  done
  lipo -create -output app/binaries/xfer-universal-apple-darwin \
    "$target/aarch64-apple-darwin/release/xfer" "$target/x86_64-apple-darwin/release/xfer"
  bundle_dir="$target/universal-apple-darwin/release/bundle"
else
  triple=aarch64-apple-darwin
  cargo build --release --locked -p xfer --target "$triple"
  cp "$target/$triple/release/xfer" "app/binaries/xfer-$triple"
  bundle_dir="$target/$triple/release/bundle"
fi
rm -rf "$bundle_dir"

printf '{"version":"%s","build":{"beforeBuildCommand":""},"bundle":{"createUpdaterArtifacts":false}}' "$version" >"$out/build.json"
(
  cd app
  cargo tauri build --ci --target "$triple" --bundles app \
    --config "$out/build.json" --config tauri.bundle.macos.conf.json -- --locked
)

app="$bundle_dir/macos/xfer.app"
[ -d "$app" ] || fail "the build left no .app under $bundle_dir"

shown=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist")
[ "$shown" = "$version" ] || fail "the bundle says $shown, not $version"
note "bundle version: $shown"
note "lipo: $(lipo -archs "$app/Contents/MacOS/xfer-app") (xfer-app), $(lipo -archs "$app/Contents/MacOS/xfer") (xfer)"

codesign --verify --deep --strict --verbose=2 "$app" 2>&1 | tee -a "$evidence"
for bin in xfer-app xfer; do
  details=$(codesign -dvv --verbose=4 "$app/Contents/MacOS/$bin" 2>&1)
  grep -q 'flags=.*runtime' <<<"$details" || fail "$bin is not signed with the hardened runtime"
  grep -q 'Authority=Developer ID Application' <<<"$details" || fail "$bin is not signed by a Developer ID identity"
  grep -q '^Timestamp=' <<<"$details" || fail "$bin is signed without a secure timestamp"
  note "$bin: $(grep -E '^(Identifier|Authority=Developer ID Application|Timestamp|flags)' <<<"$details" | tr '\n' ' ')"
done
if [ "$notarize" = 1 ]; then
  note "app stapler: $(xcrun stapler validate "$app" 2>&1 | tail -1)"
  note "app spctl: $(spctl -a -vv -t exec "$app" 2>&1 | tr '\n' ' ')"
fi

name="xfer_${version}_macos"
rm -f "$out/$name".*
dmg="$out/$name.dmg"
stage="$out/dmg-stage"
rm -rf "$stage"
mkdir -p "$stage"
ditto "$app" "$stage/xfer.app"
ln -s /Applications "$stage/Applications"
hdiutil create -quiet -volname xfer -srcfolder "$stage" -ov -format UDZO "$dmg"
rm -rf "$stage"
if [ "$notarize" = 1 ]; then
  codesign --force --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$dmg"
  verdict=$(xcrun notarytool submit "$dmg" --key "$ASC_KEY_PATH" --key-id "$ASC_KEY_ID" --issuer "$ASC_ISSUER_ID" --wait 2>&1) || true
  echo "$verdict" >>"$evidence"
  grep -q 'status: Accepted' <<<"$verdict" || fail "Apple did not accept the dmg; see $evidence"
  xcrun stapler staple "$dmg" >/dev/null
  note "dmg stapler: $(xcrun stapler validate "$dmg" 2>&1 | tail -1)"
  note "dmg spctl: $(spctl -a -vv -t open --context context:primary-signature "$dmg" 2>&1 | tr '\n' ' ')"
fi
COPYFILE_DISABLE=1 tar --no-xattrs -czf "$out/$name.app.tar.gz" -C "$(dirname "$app")" "$(basename "$app")"

check="$out/launch-check"
rm -rf "$check"
mkdir -p "$check/data"
mount="$check/mount"
mkdir -p "$mount"
hdiutil attach "$out/$name.dmg" -nobrowse -readonly -mountpoint "$mount" >/dev/null
ditto "$mount/xfer.app" "$check/xfer.app"
hdiutil detach "$mount" >/dev/null
export XFER_DATA_DIR="$check/data"
note "xfer version: $("$check/xfer.app/Contents/MacOS/xfer" version)"
"$check/xfer.app/Contents/MacOS/xfer-app" >"$check/app.log" 2>&1 &
app_pid=$!
started=0
for _ in $(seq 1 30); do
  if grep -q "daemon $version starts" "$check/data/daemon.log" 2>/dev/null; then started=1; break; fi
  sleep 1
done
answered=0
if [ "$started" = 1 ] && "$check/xfer.app/Contents/MacOS/xfer" ls >/dev/null 2>&1; then answered=1; fi
"$check/xfer.app/Contents/MacOS/xfer" stop >/dev/null 2>&1 || true
kill "$app_pid" 2>/dev/null || true
wait "$app_pid" 2>/dev/null || true
[ "$started" = 1 ] || fail "the app did not start its daemon; see $check/app.log"
[ "$answered" = 1 ] || fail "the daemon started but did not answer xfer ls; see $check/app.log"
note "launch check: the app started daemon $version and it answered xfer ls"
rm -rf "$check" app/binaries
echo "RESULT dmg=$out/$name.dmg app_tar=$out/$name.app.tar.gz signed=$signed notarized=$notarize arch=$arch"
