#!/bin/sh
# Checks the screenshots the calendar interaction scripts took under Xvfb
# on Linux: every shot drew its window, the drag, resize, quick-create,
# key, nudge, search and mini-month steps changed what they should, and
# the Undo shot put the resized event back.
#
#   for script in scripts/check-gpui-calendar-*-linux.txt; do
#       scripts/drive-gpui-linux.sh "$script" shots
#   done
#   scripts/check-gpui-calendar-interactions.sh shots
set -eu
shots=${1:?usage: check-gpui-calendar-interactions.sh <shots-folder>}
uv run --quiet --with pillow python3 - "$shots" <<'PY'
import os
import sys
from PIL import Image, ImageChops

shots = sys.argv[1]
required = [
    "month-before", "month-drag-question", "month-drag-done",
    "timed-before", "timed-drag-question", "timed-drag-done",
    "resize-before", "resize-question", "resize-done", "resize-undone",
    "allday-before", "allday-drag-question", "allday-drag-done",
    "allday-resize-before", "allday-resize-question", "allday-resize-done",
    "quick-before", "quick-drag", "quick-drag-title", "quick-n",
    "quick-key-done",
    "keys-before", "keys-tab-enter", "keys-doubleclick-editor",
    "keys-enter-editor", "keys-nudge-question", "keys-nudge-done",
    "keys-next-week", "keys-prev-week", "keys-today",
    "keys-mini-next", "keys-mini-prev",
    "search-open", "search-lunch", "search-closed",
]
missing = [name for name in required if not os.path.exists(os.path.join(shots, name + ".png"))]
if missing:
    print("missing shots: " + ", ".join(missing), file=sys.stderr)
    sys.exit(1)

def image(name):
    return Image.open(os.path.join(shots, name + ".png")).convert("RGB")

def changed(left, right):
    a, b = image(left), image(right)
    diff = ImageChops.difference(a, b).convert("L")
    return sum(1 for value in diff.tobytes() if value > 24)

def dark(name):
    a = image(name).convert("L")
    return sum(1 for value in a.tobytes() if value < 140)

failed = False
for name in required:
    ink = dark(name)
    if ink < 2000:
        print(f"{name}: only {ink} dark pixels, the window did not draw", file=sys.stderr)
        failed = True

# (left, right, least changed pixels, why)
pairs = [
    ("month-before", "month-drag-question", 500000, "month drag opened the question"),
    ("month-before", "month-drag-done", 2000, "month drag moved the event and offered Undo"),
    ("timed-before", "timed-drag-question", 500000, "timed drag opened the question"),
    ("timed-before", "timed-drag-done", 2000, "timed drag moved the event and offered Undo"),
    ("resize-before", "resize-question", 500000, "resize opened the question"),
    ("resize-before", "resize-done", 1500, "resize stretched the event and offered Undo"),
    ("resize-done", "resize-undone", 1500, "Undo reverted the resize and cleared the toast"),
    ("allday-before", "allday-drag-question", 500000, "all-day drag opened the series question"),
    ("allday-before", "allday-drag-done", 2000, "all-day drag moved the event"),
    ("allday-resize-before", "allday-resize-question", 500000, "all-day resize opened the series question"),
    ("allday-resize-before", "allday-resize-done", 1500, "all-day resize stretched the event"),
    ("quick-before", "quick-drag", 5000, "empty-time drag opened quick create"),
    ("quick-drag", "quick-drag-title", 500, "typing filled the quick title"),
    ("quick-before", "quick-n", 5000, "N opened quick create"),
    ("quick-before", "quick-key-done", 300, "quick create saved a new card"),
    ("keys-before", "keys-tab-enter", 500000, "Tab and Enter opened the editor"),
    ("keys-before", "keys-doubleclick-editor", 500000, "double-click opened the editor"),
    ("keys-before", "keys-enter-editor", 500000, "click and Enter opened the editor"),
    ("keys-before", "keys-nudge-question", 500000, "Shift+Down opened the nudge question"),
    ("keys-before", "keys-nudge-done", 2000, "the nudge moved the event and offered Undo"),
    ("keys-before", "keys-next-week", 10000, "Right stepped to the next week"),
    ("keys-next-week", "keys-prev-week", 10000, "Left stepped back a week"),
    ("keys-today", "keys-mini-next", 10000, "the mini month's next arrow stepped ahead"),
    ("keys-mini-next", "keys-mini-prev", 10000, "the mini month's previous arrow stepped back"),
    ("search-open", "search-lunch", 5000, "typing listed the matches"),
    ("search-lunch", "search-closed", 5000, "Escape closed the search and restored the grid"),
    ("search-open", "search-closed", 5000, "closing search put the grid back"),
]
for left, right, least, why in pairs:
    count = changed(left, right)
    if count < least:
        print(f"{left} -> {right}: only {count} pixels changed, {why} failed", file=sys.stderr)
        failed = True
    else:
        print(f"{left} -> {right}: {count} changed pixels ({why})")
sys.exit(1 if failed else 0)
PY
