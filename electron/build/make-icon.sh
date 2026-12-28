#!/bin/sh
# Build the macOS icon with AppKit (Swift from Apple's command line tools),
# sips and iconutil. See docs/design/mac-app.md §2.2.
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

master_png="$iconset/icon_512x512@2x.png"

# Quick Look flattens the transparent margins onto white. Render the vector
# into a transparent AppKit bitmap at an explicit size, independent of the display.
xcrun swift - "$svg" "$master_png" <<'SWIFT'
import AppKit

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("make-icon.sh: \(message)\n".utf8))
    exit(1)
}

let size = 1024
guard let source = NSImage(contentsOfFile: CommandLine.arguments[1]),
      let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size,
          bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
          colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0),
      let context = NSGraphicsContext(bitmapImageRep: bitmap) else {
    fail("cannot load the SVG or allocate the icon bitmap")
}
let frame = NSRect(x: 0, y: 0, width: size, height: size)
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = context
context.cgContext.clear(frame)
source.draw(in: frame, from: .zero, operation: .sourceOver, fraction: 1)
NSGraphicsContext.restoreGraphicsState()

for x in [0, size - 1] {
    for y in [0, size - 1] {
        guard bitmap.colorAt(x: x, y: y)?.alphaComponent == 0 else {
            fail("icon corners must be transparent")
        }
    }
}
guard bitmap.colorAt(x: size / 2, y: size / 2)?.alphaComponent == 1,
      let png = bitmap.representation(using: .png, properties: [:]) else {
    fail("missing artwork or PNG conversion failed")
}
try png.write(to: URL(fileURLWithPath: CommandLine.arguments[2]))
SWIFT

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
