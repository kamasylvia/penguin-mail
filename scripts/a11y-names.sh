#!/usr/bin/env bash
# Walks the GPUI shell's accessibility tree and names every control a
# screen reader would announce as nothing.
#
#   scripts/a11y-names.sh          open the demo on a hidden display
#
# It drives the demo through the kit driver's socket (the `driver`
# cargo feature) and reads the element snapshots the driver reports:
# every visible element whose role is one a person acts on must carry
# a label. The exit status is 1 while anything visible is unnamed, 2
# when the walk cannot run, so a build machine can hold the line.
#
# The walk opens the mail list, the composer, the calendar and the
# contacts page, since each view owns controls the others do not.
# It needs a debug build with the driver feature, cargo, Xvfb,
# xvfb-run, dbus-run-session and python3:
#   Debian, Ubuntu  sudo apt install xvfb dbus-daemon python3
set -euo pipefail

cd "$(dirname "$0")/.."
PATH="$HOME/.cargo/bin:$PATH"
export PATH

for tool in cargo xvfb-run dbus-run-session python3; do
    if ! command -v "$tool" >/dev/null; then
        echo "a11y-names.sh needs $tool" >&2
        exit 2
    fi
done

cargo build -q -p mailrs --features gpui,driver -p mailrs-reader-helper \
    --ignore-rust-version
app=${CARGO_TARGET_DIR:-target}/debug/penguin-mail
case $app in
    /*) ;;
    *) app=$PWD/$app ;;
esac
if [ ! -x "$app" ]; then
    echo "a11y-names.sh built no $app" >&2
    exit 2
fi

sock=$(mktemp -u /tmp/penguin-mail-a11y.XXXXXX.sock)
sandbox=$(mktemp -d)
trap 'rm -rf "$sandbox" "$sock"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

walk=$(mktemp)
trap 'rm -f "$walk"; rm -rf "$sandbox" "$sock"' EXIT
cat > "$walk" <<'PY'
import json
import os
import socket
import sys
import time

SOCK = os.environ["A11Y_SOCK"]
ACCOUNT = "dana.reyes@example.com"

# Roles a person acts on. Everything else is scenery, and a heading or
# a label says what it says through its own text. The roles are the
# kit driver's normalized spellings (see its reply.rs role_name).
ACTS = {
    "button", "checkbox", "combobox", "link", "listitem", "menuitem",
    "radiobutton", "searchbox", "slider", "spinbutton", "switch",
    "tab", "textinput", "togglebutton",
}

# The driver reads a snapshot of the last drawn frame; the demo needs
# a few seconds to seed its mailboxes before anything is drawn.
PATIENCE = 60

sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.settimeout(60)
deadline = time.time() + PATIENCE
while True:
    try:
        sock.connect(SOCK)
        break
    except OSError:
        if time.time() > deadline:
            print("chipmail driver socket never appeared.", file=sys.stderr)
            sys.exit(2)
        time.sleep(0.5)

wire = sock.makefile("rwb", buffering=0)


def cmd(line):
    wire.write((line + "\n").encode())
    wire.flush()
    reply = wire.readline().decode().strip()
    if not reply:
        print(f"driver said nothing to {line!r}", file=sys.stderr)
        sys.exit(2)
    return json.loads(reply)


def elements(role):
    reply = cmd(f"find role:{role}")
    if not reply.get("ok"):
        print(f"find role:{role} failed: {reply.get('error')}", file=sys.stderr)
        sys.exit(2)
    return [e for e in reply.get("elements", []) if e.get("visible")]


def wait_for_textinput(label, seconds=15):
    deadline = time.time() + seconds
    while time.time() < deadline:
        if any((e.get("label") or "") == label for e in elements("textinput")):
            return True
        time.sleep(0.5)
    return False


found = []


def walk(where):
    here = []
    for role in sorted(ACTS):
        for el in elements(role):
            label = (el.get("label") or "").strip()
            path = el.get("path") or []
            here.append((role, label, "/".join(str(p) for p in path[-3:])))
            if not label:
                found.append((where, role, "/".join(str(p) for p in path[-4:])))
    return here


def click(label):
    reply = cmd(f'click label:"{label}"')
    if not reply.get("ok"):
        print(f"could not click {label!r}: {reply.get('error')}", file=sys.stderr)
        sys.exit(2)
    time.sleep(1.5)


windows = cmd("windows")
if not windows.get("ok") or not windows.get("windows"):
    print(f"driver sees no window: {windows}", file=sys.stderr)
    sys.exit(2)

# Wait until the mail list has drawn rows: its list items appear only
# once the store answers.
deadline = time.time() + PATIENCE
while time.time() < deadline:
    if elements("listitem"):
        break
    time.sleep(1)
else:
    print("chipmail never drew its mail list.", file=sys.stderr)
    sys.exit(2)

mail = walk("mail list")

# The composer, reached by its own button.
click("New Message")
if not wait_for_textinput("To"):
    print("composer never showed its To field.", file=sys.stderr)
    sys.exit(2)
composer = walk("composer")
cmd("key Escape")
time.sleep(1.5)
# Escape may leave the composer open; close it by clicking its close
# control when one is named, else the walk below still reads the
# composer, which is fine: its controls are already counted.
for el in elements("button"):
    label = (el.get("label") or "")
    if label.strip().lower() in ("close", "cancel", "discard"):
        pid = (el.get("path") or [""])[-1]
        cmd(f'click id:"{pid}"')
        time.sleep(1.5)
        break

# The calendar and contacts pages, from wherever the shell is now.
for label, where in (("Calendar", "calendar"), ("Contacts", "contacts")):
    buttons = elements("button")
    if any((e.get("label") or "") == label for e in buttons):
        click(label)
        time.sleep(2)
        walk(where)

cmd("quit")

unnamed = [(where, role, path) for where, role, path in found]
if unnamed:
    print(f"{len(unnamed)} visible control(s) have no name:")
    for where, role, path in unnamed:
        print(f"  [{where}] {role}  {path}")
    sys.exit(1)
print("a11y-names: every visible control is named "
      f"({len(mail)} controls on the mail list).")
PY

export HOME="$sandbox/home"
export XDG_RUNTIME_DIR="$sandbox/run"
export GNUPGHOME="$sandbox/gnupg"
mkdir -p "$HOME" "$XDG_RUNTIME_DIR" "$GNUPGHOME"
chmod 700 "$XDG_RUNTIME_DIR" "$GNUPGHOME"
export GSETTINGS_BACKEND=memory
if ! bwrap --ro-bind / / true 2>/dev/null; then
    export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1
fi
export PENGUIN_MAIL_LOCALE_DIR="$PWD/target/locale"

export GPUI_KIT_DRIVER="socket:$sock"
export A11Y_SOCK="$sock"
unset WAYLAND_DISPLAY

xvfb-run -a --server-args="-screen 0 1400x900x24" \
    dbus-run-session -- sh -c '
        "$1" --gpui --demo &
        runner=$!
        (
            sleep 180 &
            timer=$!
            trap "kill \"\$timer\" 2>/dev/null || true" EXIT
            trap "exit 0" INT TERM
            wait "$timer"
            kill "$runner" 2>/dev/null || true
        ) &
        watchdog=$!
        python3 "$2"
        status=$?
        kill "$watchdog" 2>/dev/null || true
        kill "$runner" 2>/dev/null || true
        wait "$runner" 2>/dev/null || true
        exit "$status"
    ' sh "$app" "$walk"
