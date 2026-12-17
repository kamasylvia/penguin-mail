#!/bin/sh
# Checks the screenshots the Add Account Linux scripts took under Xvfb:
# each page drew its dialog and every click changed what it should.
#
#   MAILRS_DEMO_ADD_ACCOUNT=pick scripts/drive-gpui-linux.sh \
#       scripts/check-gpui-add-account-pages-linux.txt shots
#   MAILRS_DEMO_ADD_ACCOUNT=pick scripts/drive-gpui-linux.sh \
#       scripts/check-gpui-add-account-calendar-linux.txt shots
#   MAILRS_DEMO_ADD_ACCOUNT=settings scripts/drive-gpui-linux.sh \
#       scripts/check-gpui-add-account-settings-linux.txt shots
#   MAILRS_DEMO_ADD_ACCOUNT=own-file-ready scripts/drive-gpui-linux.sh \
#       scripts/check-gpui-add-account-own-file-linux.txt shots
#   MAILRS_DEMO_ADD_ACCOUNT=goa-add scripts/drive-gpui-linux.sh \
#       scripts/check-gpui-add-account-goa-linux.txt shots
#   MAILRS_DEMO_ADD_ACCOUNT=again-imap scripts/drive-gpui-linux.sh \
#       scripts/check-gpui-add-account-again-linux.txt shots
#   MAILRS_DEMO_ADD_ACCOUNT=added scripts/drive-gpui-linux.sh \
#       scripts/check-gpui-add-account-added-linux.txt shots
#   MAILRS_DEMO_ADD_ACCOUNT=consent scripts/drive-gpui-linux.sh \
#       scripts/check-gpui-add-account-consent-linux.txt shots
#   scripts/check-gpui-add-account-linux.sh shots
set -eu
shots=${1:?usage: check-gpui-add-account-linux.sh <shots-folder>}
uv run --quiet --with pillow python3 - "$shots" <<'PY'
import os
import sys
from PIL import Image, ImageChops

shots = sys.argv[1]
required = [
    "add-route", "add-own-intro", "add-own-step1", "add-own-step2",
    "add-pick-scrolled", "add-calendar", "add-calendar-typed",
    "add-settings", "add-settings-pop3", "add-settings-jmap",
    "add-settings-jmap-signin",
    "add-own-file-ready", "add-own-warning",
    "add-goa-add", "add-goa-other-ways",
    "add-again-imap", "add-again-settings",
    "add-added", "add-added-again",
    "add-consent", "add-consent-not-now",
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
    ("add-route", "add-own-intro", 5000, "OwnProject row opened the setup intro"),
    ("add-own-intro", "add-own-step1", 5000, "Start opened step 1"),
    ("add-own-step1", "add-own-step2", 3000, "Next opened step 2"),
    ("add-pick-scrolled", "add-calendar", 5000, "calendar row opened the calendar page"),
    ("add-calendar", "add-calendar-typed", 300, "typing a password enabled Add Calendar"),
    ("add-settings", "add-settings-pop3", 1000, "POP3 showed its removal rows"),
    ("add-settings-pop3", "add-settings-jmap", 3000, "JMAP swapped the servers for a session URL"),
    ("add-settings-jmap", "add-settings-jmap-signin", 3000, "Use These Settings opened the JMAP sign-in"),
    ("add-own-file-ready", "add-own-warning", 3000, "Sign in with Google opened the warning page"),
    ("add-goa-add", "add-goa-other-ways", 3000, "Other ways to sign in left Online Accounts out"),
    ("add-again-imap", "add-again-settings", 3000, "server row opened Server Settings"),
    ("add-added", "add-added-again", 3000, "Add Another Account returned to the pick page"),
    ("add-consent", "add-consent-not-now", 20000, "Not Now closed the consent dialog"),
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
