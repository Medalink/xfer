#!/usr/bin/env bash
# Builds the Linux .deb and AppImage of xfer from an exported source tree and launch-checks them. scripts/release.mjs
# runs it on the Linux build host over ssh.
#
#   build-linux.sh --src DIR --version X.Y.Z[-beta] --out DIR
#
# The app is compiled and bundled in an Ubuntu 22.04 container (glibc 2.35, WebKitGTK 4.1), so the packages run on
# any distribution at least that new; built on a rolling distribution they would need its glibc. The script stops when
# a binary needs a newer glibc. The image is built once per toolchain from scripts/linux.Containerfile.
#
# Output in --out: xfer_<version>_amd64.deb, xfer_<version>_amd64.AppImage (the updater payloads, signed by the
# caller) and evidence.txt. The updater key never comes here.
#
# Environment: XFER_TARGET_DIR (cargo target, default beside --src), XFER_CACHE_DIR (registry, git and Tauri tool
# caches and the pinned AppImage runtime, kept between runs, default beside --src), TMPDIR (the host's scratch; the
# launch check extracts there).
set -euo pipefail

fail() { echo "FAIL: $*" >&2; exit 1; }

glibc_max=2.35
tauri_cli=2.12.4
appimage_runtime_url=https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64
appimage_runtime_sha256=617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46

src='' version='' out=''
while [ $# -gt 0 ]; do
  case "$1" in
    --src) src=${2:?}; shift 2 ;;
    --version) version=${2:?}; shift 2 ;;
    --out) out=${2:?}; shift 2 ;;
    *) fail "unknown argument $1" ;;
  esac
done
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-beta)?$ ]] || fail '--version must look like 1.2.3 or 1.2.3-beta'
[ -d "$src/app" ] || fail "--src $src is not an xfer source tree"
mkdir -p "$out"
src=$(cd "$src" && pwd)
out=$(cd "$out" && pwd)
target=${XFER_TARGET_DIR:-$src/../target}
cache=${XFER_CACHE_DIR:-$src/../cache}
mkdir -p "$target" "$cache/registry" "$cache/git" "$cache/tauri" "$cache/appimage"
runtime="$cache/appimage/runtime-x86_64-$appimage_runtime_sha256"
sha256_of() { sha256sum "$1" | cut -d' ' -f1; }
if [ ! -f "$runtime" ] || [ "$(sha256_of "$runtime")" != "$appimage_runtime_sha256" ]; then
  part=$(mktemp "$runtime.XXXXXX.part")
  if ! curl -fsSL --retry 5 --retry-all-errors --connect-timeout 20 --max-time 300 -o "$part" "$appimage_runtime_url"; then
    rm -f "$part"
    fail "could not download the AppImage runtime from $appimage_runtime_url"
  fi
  got=$(sha256_of "$part")
  if [ "$got" != "$appimage_runtime_sha256" ]; then
    rm -f "$part"
    fail "the AppImage runtime at $appimage_runtime_url is now sha256 $got, not $appimage_runtime_sha256; review it and update appimage_runtime_sha256"
  fi
  chmod 644 "$part"
  mv -f "$part" "$runtime"
fi
evidence="$out/evidence.txt"
: >"$evidence"
note() { echo "$*" | tee -a "$evidence"; }

cd "$src"
(cd ui && CI=true pnpm install --frozen-lockfile)
(cd ui && CI=true pnpm build)
[ -f ui/dist/index.html ] || fail 'the UI build produced no ui/dist/index.html'

channel=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
[ -n "$channel" ] || fail 'rust-toolchain.toml names no channel'
image="localhost/xfer-linux-build:$(printf '%s %s %s' "$(cat scripts/linux.Containerfile)" "$channel" "$tauri_cli" | sha256sum | cut -c1-12)"
if ! podman image exists "$image"; then
  echo "building $image (first run for this toolchain)"
  podman build --quiet --build-arg "CHANNEL=$channel" --build-arg "TAURI_CLI=$tauri_cli" -t "$image" -f scripts/linux.Containerfile "$src/scripts"
fi

printf '{"version":"%s","build":{"beforeBuildCommand":""},"bundle":{"createUpdaterArtifacts":false}}' "$version" >"$out/build.json"
rm -rf "$target/release/bundle"
podman run --rm \
  -v "$src:$src" -v "$target:$target" -v "$out:$out" \
  -v "$cache/registry:/usr/local/cargo/registry" -v "$cache/git:/usr/local/cargo/git" -v "$cache/tauri:/root/.cache/tauri" \
  -v "$runtime:/opt/appimage-runtime:ro" -e LDAI_RUNTIME_FILE=/opt/appimage-runtime \
  -w "$src" -e CARGO_TARGET_DIR="$target" -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}" \
  -e NO_STRIP=true -e APPIMAGE_EXTRACT_AND_RUN=1 -e CI=true -e XFER_BUILD_CONFIG="$out/build.json" \
  "$image" sh -ec '
    cargo build --release --locked -p xfer
    mkdir -p app/binaries
    cp "$CARGO_TARGET_DIR/release/xfer" app/binaries/xfer-x86_64-unknown-linux-gnu
    cd app
    cargo tauri build --ci --bundles deb,appimage --config "$XFER_BUILD_CONFIG" --config tauri.bundle.linux.conf.json -- --locked
  '

bundle="$target/release/bundle"
deb="$(find "$bundle/deb" -maxdepth 1 -name '*_amd64.deb' | head -1)"
appimage="$(find "$bundle/appimage" -maxdepth 1 -name '*_amd64.AppImage' | head -1)"
[ -n "$deb" ] && [ -n "$appimage" ] || fail "the build left no .deb or AppImage under $bundle"

for bin in "$target/release/xfer-app" "$target/release/xfer"; do
  needs=$(objdump -T "$bin" | awk '$2 != "w"' | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)
  [ -n "$needs" ] || fail "could not read the glibc $bin needs"
  [ "$(printf '%s\n%s\n' "$needs" "$glibc_max" | sort -V | tail -1)" = "$glibc_max" ] || fail "$bin needs glibc $needs, over $glibc_max"
  note "$(basename "$bin") needs glibc $needs at most (limit $glibc_max)"
done

name="xfer_${version}_amd64"
cp "$deb" "$out/$name.deb"
cp "$appimage" "$out/$name.AppImage"
chmod +x "$out/$name.AppImage"

note "deb control: $(podman run --rm -v "$out:$out:ro" "$image" sh -c "dpkg-deb -f '$out/$name.deb' Package Version Architecture Depends" | tr '\n' ' ')"
contents=$(podman run --rm -v "$out:$out:ro" "$image" dpkg-deb -c "$out/$name.deb")
for path in usr/bin/xfer usr/bin/xfer-app; do
  grep -Eq " (./)?$path\$" <<<"$contents" || fail "the .deb has no $path"
done
note "deb carries /usr/bin/xfer and /usr/bin/xfer-app"

check="${TMPDIR:-$out}/xfer-launch-check"
rm -rf "$check"
mkdir -p "$check/data"
(cd "$check" && "$out/$name.AppImage" --appimage-extract >/dev/null)
note "xfer version: $("$check/squashfs-root/usr/bin/xfer" version)"
export XFER_DATA_DIR="$check/data"
if command -v xvfb-run >/dev/null; then
  APPIMAGE_EXTRACT_AND_RUN=1 setsid xvfb-run -a "$out/$name.AppImage" >"$check/app.log" 2>&1 &
  app_pid=$!
  stop_app() {
    kill -- -"$app_pid" 2>/dev/null || true
    wait "$app_pid" 2>/dev/null || true
    for _ in $(seq 1 20); do
      kill -0 -- -"$app_pid" 2>/dev/null || break
      sleep 0.5
    done
    kill -KILL -- -"$app_pid" 2>/dev/null || true
    "$check/squashfs-root/usr/bin/xfer" stop >/dev/null 2>&1 || true
  }
  trap stop_app EXIT
  trap 'exit 1' INT TERM HUP
  started=0
  for _ in $(seq 1 40); do
    if grep -q "daemon $version starts" "$check/data/daemon.log" 2>/dev/null; then started=1; break; fi
    sleep 1
  done
  answered=0
  if [ "$started" = 1 ] && "$check/squashfs-root/usr/bin/xfer" ls >/dev/null 2>&1; then answered=1; fi
  stop_app
  trap - EXIT INT TERM HUP
  [ "$started" = 1 ] || fail "the AppImage did not start its daemon under xvfb; see $check/app.log"
  [ "$answered" = 1 ] || fail "the daemon started but did not answer xfer ls; see $check/app.log"
  note "launch check: the AppImage started daemon $version under xvfb and it answered xfer ls"
else
  note 'launch check: xvfb-run is missing here, so only xfer version was checked'
fi
rm -rf "$check" "$src/app/binaries"
echo "RESULT deb=$out/$name.deb appimage=$out/$name.AppImage"
