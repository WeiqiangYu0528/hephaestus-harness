#!/bin/sh
# Rasterizes electron/build/icon.svg to electron/build/icon.icns for electron-builder.yml's
# `mac.icon` (mac-app.md §2.2). macOS-only (Global Constraint 7a): `.icns` itself is a
# macOS-only format, and this script calls only `sips`/`qlmanage`/`iconutil`, all preinstalled.
#
# Q9 (mac-app.md §12): rasterizer path actually exercised. `sips` cannot rasterize SVG directly
# on this machine (macOS 26.6.2 / Tahoe — `sips -z <n> <n> icon.svg -o out.png` fails with
# "Error: Can't write format: public.svg-image"), so this script auto-detects that at run time
# and falls back to the path mac-app.md §2.2 names: `qlmanage -t -s 1024 -o . icon.svg` renders
# ONE 1024x1024 PNG from the SVG (QuickLook's thumbnailer, also preinstalled), then `sips -z`
# resizes PNG-to-PNG (which `sips` handles natively) for the rest of the iconset's size ladder.
# On a macOS version where `sips` CAN rasterize SVG directly, the script uses that path instead
# and skips `qlmanage` entirely — it tries `sips` first, every run, rather than hard-coding the
# fallback.
#
# Idempotent: re-running clears and rebuilds build/icon.iconset/ and build/icon.icns from
# scratch. Exits non-zero if any of the required sizes is missing before writing the .icns —
# via `set -e` for a hard failure partway through, and via an explicit completeness check right
# before the `iconutil` call, because `iconutil -c icns` was measured (not assumed) to accept a
# partial iconset and exit 0 rather than failing loudly on a missing size.

set -eu

script_dir=$(cd "$(dirname "$0")" && pwd)
cd "$script_dir"

svg="icon.svg"
iconset="icon.iconset"
icns="icon.icns"

if [ ! -f "$svg" ]; then
  echo "make-icon.sh: missing $script_dir/$svg" >&2
  exit 1
fi

rm -rf "$iconset" "$icns"
mkdir "$iconset"

master_png="$iconset/.master-1024.png"

# Detect whether `sips` can rasterize SVG directly on this machine, without letting a probe
# failure trip `set -e`.
sips_can_svg=0
if sips -z 64 64 "$svg" --out "$iconset/.sips-probe.png" >/dev/null 2>&1; then
  sips_can_svg=1
fi
rm -f "$iconset/.sips-probe.png"

if [ "$sips_can_svg" = "1" ]; then
  rasterizer="sips"
  sips -z 1024 1024 "$svg" --out "$master_png" >/dev/null
else
  rasterizer="qlmanage"
  # qlmanage names its output "<basename-of-input>.png" in the -o directory; move it into place.
  qlmanage -t -s 1024 -o "$iconset" "$svg" >/dev/null
  mv "$iconset/$svg.png" "$master_png"
fi

echo "make-icon.sh: rasterizer path used this run: $rasterizer" >&2

# iconset naming convention (Apple's `iconutil`): each base size plus its @2x, built by
# resizing the 1024px master PNG (sips resizes PNG->PNG on every macOS version).
make_size() {
  name=$1
  px=$2
  sips -z "$px" "$px" "$master_png" --out "$iconset/$name" >/dev/null
}

make_size icon_16x16.png 16
make_size icon_16x16@2x.png 32
make_size icon_32x32.png 32
make_size icon_32x32@2x.png 64
make_size icon_128x128.png 128
make_size icon_128x128@2x.png 256
make_size icon_256x256.png 256
make_size icon_256x256@2x.png 512
make_size icon_512x512.png 512
make_size icon_512x512@2x.png 1024

rm -f "$master_png"

# Explicit completeness check: `iconutil -c icns` was measured (not assumed) to accept a
# partial iconset silently and exit 0 with whatever sizes are present — it does NOT fail loudly
# on a missing size, contrary to the naive expectation. So this script enforces "exits non-zero
# on a missing size" itself, before calling iconutil at all.
missing=""
for f in icon_16x16.png icon_16x16@2x.png icon_32x32.png icon_32x32@2x.png \
         icon_128x128.png icon_128x128@2x.png icon_256x256.png icon_256x256@2x.png \
         icon_512x512.png icon_512x512@2x.png; do
  if [ ! -s "$iconset/$f" ]; then
    missing="$missing $f"
  fi
done
if [ -n "$missing" ]; then
  echo "make-icon.sh: missing iconset entries:$missing" >&2
  exit 1
fi

iconutil -c icns "$iconset" -o "$icns"

echo "make-icon.sh: wrote $script_dir/$icns" >&2
