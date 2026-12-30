#!/bin/sh
# Builds the price history packs from local price-history datasets.
# Run it there, from this project's folder:  tools/history/export.sh ~/datasets/price-history
#
# The lab is only read, through its own guard; nothing is written in its folder. The packs are
# licensed market data: keep them out of every repository.
set -eu
here=$(cd "$(dirname "$0")/../.." && pwd)
out=${1:?"usage: export.sh <output folder>"}
lab=${LAB:-$HOME/Projects/price-action-lab}
mkdir -p "$out"
out=$(cd "$out" && pwd)
case "$(git -C "$out" rev-parse --is-inside-work-tree 2>/dev/null)" in
  true) echo "export.sh: $out is inside a repository; choose another folder" >&2; exit 1 ;;
esac
. "$HOME/.cargo/env"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/qt-target}"
nice -n 15 cargo build -q --release -j 2 -p jzhistory --manifest-path "$here/Cargo.toml"
bin="$CARGO_TARGET_DIR/release"
py() {
  (cd /tmp && PYTHONPATH="$lab" PYTHONDONTWRITEBYTECODE=1 nice -n 15 "$HOME/.local/bin/uv" run -q --no-project --python 3.12 \
    --with pandas --with pyarrow --with numpy python "$@")
}
py "$here/tools/history/export.py" "$bin/jzhistory-pack" "$out"
py "$here/tools/history/check.py" "$bin/jzhistory-dump" "$out"
