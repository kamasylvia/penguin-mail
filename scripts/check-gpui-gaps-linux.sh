#!/bin/sh
# Runs the Linux GPUI drive scripts that cover the gaps closed on
# 2026-12-18 and checks the screenshots each produced: Smart Mailboxes,
# the invitation card and message right click, the composer's From
# preview and suffix, Undo Send holding two drafts, and a loose
# message's page and Find bar.
#
#   scripts/check-gpui-gaps-linux.sh [shots-folder]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
shots=${1:-/tmp/gpui-gaps-shots}
mkdir -p "$shots"
shots=$(cd "$shots" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

settings() {
    now=$(( $(date +%s) * 1000 - 1000 ))
    undo=$1
    cat > "$work/settings.toml" <<EOF
$undo
[send_as]
"dana.reyes@example.com" = [{ email = "dana.reyes@example.com", default = true, suffixes = { plus = true, dot = true } }]
[send_as_checked]
"dana.reyes@example.com" = $now
EOF
}

"$here/drive-gpui-linux.sh" "$here/check-gpui-smart-mailboxes-linux.txt" "$shots"
"$here/drive-gpui-linux.sh" "$here/check-gpui-invitation-linux.txt" "$shots"
settings ""
MAILRS_SETTINGS="$work/settings.toml" \
    "$here/drive-gpui-linux.sh" "$here/check-gpui-from-linux.txt" "$shots"
settings 'undo_send = "thirty"'
MAILRS_SETTINGS="$work/settings.toml" \
    "$here/drive-gpui-linux.sh" "$here/check-gpui-undo-send-linux.txt" "$shots"
env -u MAILRS_SETTINGS \
    "$here/drive-gpui-linux.sh" "$here/check-gpui-loose-find-linux.txt" \
    "$shots" "$root/app/tests/fixtures/loose-find.eml"

if command -v uv >/dev/null 2>&1; then
    set -- uv run --quiet --with pillow python3
else
    set -- python3
fi
"$@" - "$shots" <<'PY'
import os
import sys
from PIL import Image, ImageChops

shots = sys.argv[1]
required = [
    "smart-editor", "smart-filled", "smart-created",
    "invitation-card", "invitation-guests", "invitation-menu",
    "from-preview", "from-suffix",
    "undo-compose", "undo-first", "second-compose", "second-filled",
    "undo-second", "undo-ticking", "undo-newest",
    "loose-find-first", "loose-find-next",
]
missing = [name for name in required if not os.path.exists(os.path.join(shots, name + ".png"))]
if missing:
    print("missing shots: " + ", ".join(missing), file=sys.stderr)
    sys.exit(1)

def image(name):
    return Image.open(os.path.join(shots, name + ".png")).convert("RGB")

def changed(left, right, box=None):
    a, b = image(left), image(right)
    if box is not None:
        a, b = a.crop(box), b.crop(box)
    diff = ImageChops.difference(a, b).convert("L")
    return sum(1 for value in diff.tobytes() if value > 24)

def dark(name):
    a = image(name).convert("L")
    return sum(1 for value in a.tobytes() if value < 140)

failed = False
for name in required:
    ink = dark(name)
    if ink < 1500:
        print(f"{name}: only {ink} dark pixels, the window did not draw", file=sys.stderr)
        failed = True

# (left, right, box, least changed pixels, why)
pairs = [
    ("smart-editor", "smart-filled", None, 500,
     "typing the name and condition changed the form"),
    ("smart-filled", "smart-created", None, 5000,
     "Create closed the editor and opened the smart mailbox"),
    ("invitation-card", "invitation-guests", (1000, 100, 1300, 330), 400,
     "the guest count opened the guest list popover"),
    ("invitation-card", "invitation-menu", (860, 360, 1230, 780), 500,
     "a right click in the message body opened its menu"),
    ("from-preview", "from-suffix", (420, 110, 960, 200), 200,
     "typing a suffix moved the From preview"),
    ("undo-second", "undo-ticking", (0, 845, 180, 900), 5,
     "the Undo Send countdown moved while the drafts waited"),
    ("undo-second", "undo-newest", None, 5000,
     "Undo Send reopened the newest draft"),
    ("loose-find-first", "loose-find-next", None, 5,
     "Find Next moved the current match in the loose page"),
]
for left, right, box, least, why in pairs:
    count = changed(left, right, box)
    if count < least:
        print(f"{left} -> {right}: only {count} changed pixels, {why} failed", file=sys.stderr)
        failed = True
    else:
        print(f"{left} -> {right}: {count} changed pixels ({why})")
sys.exit(1 if failed else 0)
PY
