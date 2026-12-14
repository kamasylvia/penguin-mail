#!/bin/sh
# Opens a two-event .ics at launch and drives the GPUI Calendar File
# dialog: both events listed with ticks, the second unticked, the first
# added to the account's own calendar, and Show in Calendar offered.
#
#   scripts/check-gpui-calendar-file.sh [shots-folder]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
shots=${1:-/tmp/gpui-calendar-file-shots}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cat > "$work/probe.ics" <<'EOF'
BEGIN:VCALENDAR
VERSION:2.0
PRODID:-//Probe//Calendar//EN
METHOD:PUBLISH
BEGIN:VEVENT
UID:probe-cal-1@example
DTSTART:20261220T090000Z
DTEND:20261220T100000Z
SUMMARY:Probe planning
LOCATION:Room 4
END:VEVENT
BEGIN:VEVENT
UID:probe-cal-2@example
DTSTART:20261221T110000Z
DTEND:20261221T120000Z
SUMMARY:Probe review
END:VEVENT
END:VCALENDAR
EOF
PENGUIN_MAIL_OPEN="$work/probe.ics" \
    "$here/drive-gpui-macos.sh" "$here/check-gpui-calendar-file.txt" "$shots"
