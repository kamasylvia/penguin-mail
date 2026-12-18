#!/bin/sh
# Runs the GPUI demo under Xvfb on Linux and drives it with a script of
# clicks, keys, scrolls and shots; see app/src/drive.rs for the steps and
# app/src/gpui/drive.rs for the ones the shell refuses. Nothing reaches the
# display the person is using: XTest events go to a throwaway Xvfb display
# and shots are saved with ImageMagick's import.
#
# Needs xvfb-run, dbus-run-session, xdotool and ImageMagick's import:
#   Debian, Ubuntu  sudo apt install xvfb xdotool imagemagick \
#                       dbus-daemon at-spi2-core
#
#   scripts/drive-gpui-linux.sh steps.txt [shots-folder] [FILE]
# FILE is handed to the app beside --gpui --demo, so a loose mail file can
# open beside the demo.
set -eu

script=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
shots=${2:-$(dirname "$script")}
file=${3:-}
mkdir -p "$shots"
cd "$(dirname "$0")/.."
# The container this usually runs in keeps rustup's cargo outside a plain
# shell's PATH.
PATH="$HOME/.cargo/bin:$PATH"
export PATH
for tool in cargo xvfb-run dbus-run-session xdotool import; do
    if ! command -v "$tool" >/dev/null; then
        echo "drive-gpui-linux.sh needs $tool" >&2
        exit 2
    fi
done
# WebKitGTK, behind the gtk feature, draws the hidden unsubscribe page.
cargo build -q -p mailrs --features gpui,gtk -p mailrs-reader-helper --ignore-rust-version
target=${CARGO_TARGET_DIR:-target}
case $target in
    /*) ;;
    *) target=$PWD/$target ;;
esac
app=$target/debug/penguin-mail
shots=$(cd "$shots" && pwd)

# The same sandbox as scripts/demo-shot.sh: its own home and runtime
# directory, so a run leaves no settings or keyrings in the person's.
sandbox=$(mktemp -d)
trap 'rm -rf "$sandbox"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
export HOME="$sandbox/home"
export XDG_RUNTIME_DIR="$sandbox/run"
export GNUPGHOME="$sandbox/gnupg"
mkdir -p "$HOME" "$XDG_RUNTIME_DIR" "$GNUPGHOME"
chmod 700 "$XDG_RUNTIME_DIR" "$GNUPGHOME"
export GSETTINGS_BACKEND=memory
# WebKit's sandbox needs user namespaces. In a container that refuses
# them, the hidden unsubscribe page's WebKit would abort; the same test
# scripts/demo-shot.sh makes turns the sandbox off only there.
if ! bwrap --ro-bind / / true 2>/dev/null; then
    export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1
fi
export PENGUIN_MAIL_LOCALE_DIR="$PWD/target/locale"
unset WAYLAND_DISPLAY

PENGUIN_MAIL_DRIVE=$script PENGUIN_MAIL_DRIVE_SHOTS=$shots \
xvfb-run -a --server-args="-screen 0 1400x900x24" \
    dbus-run-session -- sh -c '
        if [ -n "$2" ]; then
            "$1" --gpui --demo "$2" &
        else
            "$1" --gpui --demo &
        fi
        runner=$!
        # A script that never says quit still ends: two minutes is plenty.
        (
            sleep 120 &
            timer=$!
            trap "kill \"\$timer\" 2>/dev/null || true" EXIT
            trap "exit 0" INT TERM
            wait "$timer"
            kill "$runner" 2>/dev/null || true
        ) &
        watchdog=$!
        status=0
        wait "$runner" || status=$?
        kill "$watchdog" 2>/dev/null || true
        exit "$status"
    ' sh "$app" "$file"
