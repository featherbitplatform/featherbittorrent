#!/usr/bin/env bash
# Regenerates the desktop app's icons under crates/featherbittorrent-desktop/icons/ from the
# featherbit brand mark and the download sign (dev/assets/icon-download-sign.png), composed by
# dev/icon_master.py: icon.icns and the PNGs (32x32, 64x64, 128x128, 128x128@2x and the 512 px
# icon.png) on the macOS icon grid, and icon.ico (16 to 256 px) with the tile filling the whole
# canvas, because Windows draws an icon at its full size. It also writes website/static/img/icon.png
# (256 px, the full tile), which the docs site shows in its navbar and as its favicon and the README
# beside its title. icons/tray.png is the plain mark and is not made here; icons/tray-template.png,
# the macOS menu bar icon, is made here by dev/tray_template.py.
# Needs macOS (sips, iconutil) and python3 with Pillow.
# Usage: dev/make-desktop-icons.sh [path/to/featherbit-mark.png]
set -euo pipefail
[[ "$(uname -s)" == "Darwin" ]] || { echo "make-desktop-icons.sh runs on macOS only" >&2; exit 1; }

python3 -c "import PIL" 2>/dev/null || { echo "make-desktop-icons.sh needs python3 with Pillow (pip install pillow)" >&2; exit 1; }

root="$(cd "$(dirname "$0")/.." && pwd)"
mark="${1:-$root/../design-system-v2/assets/featherbit-mark.png}"
[[ -f "$mark" ]] || { echo "mark not found: $mark" >&2; exit 1; }
sign="$root/dev/assets/icon-download-sign.png"
[[ -f "$sign" ]] || { echo "sign not found: $sign" >&2; exit 1; }
out="$root/crates/featherbittorrent-desktop/icons"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
iconset="$work/icon.iconset"
mkdir -p "$iconset"

python3 "$root/dev/icon_master.py" "$mark" "$sign" "$work/inset.png" inset
python3 "$root/dev/icon_master.py" "$mark" "$sign" "$work/full.png" full

for s in 16 32 128 256 512; do
  sips -z "$s" "$s" "$work/inset.png" --out "$iconset/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  sips -z "$d" "$d" "$work/inset.png" --out "$iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$out/icon.icns"

python3 - "$work/inset.png" "$work/full.png" "$out" "$root/website/static/img/icon.png" <<'PY'
import os, sys
from PIL import Image
inset = Image.open(sys.argv[1]).convert("RGBA")
full = Image.open(sys.argv[2]).convert("RGBA")
out = sys.argv[3]
# No timestamps or text chunks, so a rerun from the same inputs gives the same bytes.
for name, s in (("32x32", 32), ("64x64", 64), ("128x128", 128), ("128x128@2x", 256), ("icon", 512)):
    inset.resize((s, s), Image.LANCZOS).save(os.path.join(out, name + ".png"), optimize=True)
# Each size resampled from the master (not from the next larger one), largest first.
sizes = (256, 128, 64, 48, 32, 24, 16)
frames = [full.resize((s, s), Image.LANCZOS) for s in sizes]
frames[0].save(os.path.join(out, "icon.ico"), format="ICO", sizes=[(s, s) for s in sizes], append_images=frames[1:])
full.resize((256, 256), Image.LANCZOS).save(sys.argv[4], optimize=True)
PY

python3 "$root/dev/tray_template.py" "$mark" "$out/tray-template.png"
echo "wrote $out and $root/website/static/img/icon.png"
