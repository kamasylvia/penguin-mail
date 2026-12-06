#!/bin/sh
# Says whether each calendar view the drive script shot drew its grid.
# A view that renders nothing leaves the pane blank: the shot then holds
# almost no dark ink, which is what this counts.
#
#   scripts/drive-gpui-macos.sh scripts/check-gpui-calendar.txt shots
#   scripts/check-gpui-calendar.sh shots
set -eu
shots=${1:?usage: check-gpui-calendar.sh <shots-folder>}
status=0
for view in month week day agenda; do
    shot="$shots/calendar-$view.png"
    if [ ! -f "$shot" ]; then
        echo "missing $shot" >&2
        status=1
        continue
    fi
    ink=$(uv run --quiet --with pillow python3 - "$shot" <<'PY'
import sys
from PIL import Image

image = Image.open(sys.argv[1]).convert("L")
# The shell draws text and rules darker than 140; a blank pane holds only
# the window's own light background.
dark = sum(1 for value in image.tobytes() if value < 140)
print(dark)
PY
)
    if [ "$ink" -lt 2000 ]; then
        echo "$view: only $ink dark pixels, the grid did not draw" >&2
        status=1
    else
        echo "$view: $ink dark pixels"
    fi
done
exit "$status"
