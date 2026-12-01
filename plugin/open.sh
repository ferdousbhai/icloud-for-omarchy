#!/bin/bash
# What a click on a row of the iCloud card runs to open an app: its window, brought forward if it is open
# already, or for iCloud Drive, which has no window, its folder.
#
#   open.sh reminders|drive|photos|notes|findmy
#
# The app is one of those five words and nothing else is read from the card: no title of a reminder, and nothing
# from a status file, ever reaches a command.
set -u

app=${1:-}

have() { command -v "$1" >/dev/null 2>&1; }

case $app in
  reminders | photos | notes | findmy)
    tool=icloud-$app
    have "$tool" || { echo "open.sh: $tool is not installed" >&2; exit 1; }
    # As the app launcher starts it (the desktop entry's own command), or its window if there is one.
    if have omarchy-launch-or-focus && have uwsm-app; then
      exec omarchy-launch-or-focus "$tool" "uwsm-app -- $tool open"
    fi
    exec setsid "$tool" open
    ;;
  drive)
    # The background sync keeps this folder and no other (icloud-drive start).
    folder=$HOME/iCloud\ Drive
    if [[ -d $folder ]]; then
      exec xdg-open "$folder"
    fi
    echo "open.sh: no $folder yet; turn the sync on with: icloud-drive start" >&2
    exit 1
    ;;
  *)
    echo "open.sh: reminders, drive, photos, notes or findmy, not '$app'" >&2
    exit 2
    ;;
esac
