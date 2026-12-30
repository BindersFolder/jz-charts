#!/bin/sh
# Builds "JZ Charts.app" (JZ Charts, Quant Rust remix; formerly Quant Terminal RS) (app bundle only, ad-hoc signed; no dmg, no notarisation).
#
#   app/build.sh            release build
#   app/build.sh --debug    debug build (faster to compile)
#
# The target dir goes on the external drive when it's mounted (/Volumes/Dev/qt-target-mac): the
# internal disk is small. Builds with 4 jobs (fanless Mac). The .app path is printed at the end.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
export PATH="$HOME/.cargo/bin:$PATH"

ext=/Volumes/Dev/qt-target-mac
if [ -n "${CARGO_TARGET_DIR:-}" ]; then
  :
elif [ -d /Volumes/Dev ] && { [ -w "$ext" ] || mkdir "$ext" 2>/dev/null; }; then
  export CARGO_TARGET_DIR="$ext"
elif [ -d /Volumes/Dev ]; then
  # The drive's top folder belongs to root, so the folder has to be made once by hand.
  echo "Can't create $ext (the drive's top folder is root-owned). Building in app/src-tauri/target." >&2
  echo "To build on the external drive, run once: sudo mkdir $ext && sudo chown $(id -un) $ext" >&2
else
  echo "External drive not mounted: building in app/src-tauri/target." >&2
fi
if [ -d /Volumes/Dev ]; then df -h / /Volumes/Dev; else df -h /; fi

# Xcode lives on the external drive; use it if the command-line tools aren't selected elsewhere.
if [ -z "${DEVELOPER_DIR:-}" ] && [ -d /Volumes/Dev/Xcode.app/Contents/Developer ] && ! xcode-select -p >/dev/null 2>&1; then
  export DEVELOPER_DIR=/Volumes/Dev/Xcode.app/Contents/Developer
fi

export CARGO_BUILD_JOBS=4
profile=release
extra=""
if [ "${1:-}" = "--debug" ]; then
  profile=debug
  extra="--debug"
fi

# The screens: the original with this app's own files over it (app/gen/public).
"$here/stage.sh"

cd "$here/src-tauri"
start=$(date +%s)
# shellcheck disable=SC2086
cargo tauri build --bundles app $extra
end=$(date +%s)

target="${CARGO_TARGET_DIR:-$here/src-tauri/target}"
app="$target/$profile/bundle/macos/JZ Charts.app"
echo
echo "Built in $((end - start)) s: $app"
du -sh "$app" "$target" 2>/dev/null || true
