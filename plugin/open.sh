#!/bin/bash
# What a click in the iCloud card runs to open an app: its window, brought forward if it is open already, or for
# iCloud Drive, which has no window, its folder. With an id, one item in its app: a reminder, a note or a device
# shown in its window, a photo in the desktop's viewer (`icloud <app> open ID`).
#
#   open.sh reminders|calendar|drive|photos|notes|findmy
#   open.sh reminders|photos|notes|findmy ID
#
# The app is one of those six words. The id is whatever a status file or a command's answer held, so it is
# taken only if it is written as that app writes its ids, and then handed on as one argument and nothing else:
# never part of a line a shell reads, never an option. Nothing else is read from the card.
set -u

# The shell this is started from caps its own memory allocator; that is not for the apps.
unset MALLOC_CONF

app=${1:-}
id=${2:-}

have() { command -v "$1" >/dev/null 2>&1; }

# Whether $id is written as $app's ids are (icloud_reminders::shown::valid_id, icloud_findmy::seen::valid_id,
# Photos' record names, icloud_notes::cli::note_id): the widget checks the same before it runs this.
written() {
  local step
  case $app in
    reminders) [[ $id =~ ^[A-Za-z0-9_][A-Za-z0-9_-]{0,63}$ ]] ;;
    findmy) [[ $id =~ ^[A-Za-z0-9+/=_~.:][A-Za-z0-9+/=_~.:-]{0,255}$ ]] ;;
    photos) [[ $id =~ ^[A-Za-z0-9+/=_~.:][A-Za-z0-9+/=_~.:-]{0,127}$ ]] ;;
    notes)
      # A path in the vault: one line, its .md, no option, and no step that is empty, hidden or up.
      [[ ${#id} -le 1024 && ${#id} -gt 3 && ${id,,} == *.md && $id != -* && $id != *[[:cntrl:]]* ]] || return 1
      while IFS= read -r -d / step; do
        [[ -n $step && $step != .* ]] || return 1
      done <<<"${id%/}/"
      [[ $id != */ ]]
      ;;
    *) return 1 ;;
  esac
}

case $app in
  reminders | calendar | photos | notes | findmy)
    have icloud || { echo "open.sh: icloud is not installed" >&2; exit 1; }
    if (($# > 2)); then
      echo "open.sh: one id, not $(($# - 1))" >&2
      exit 2
    fi
    if (($# == 2)); then
      written || { echo "open.sh: that is no id of icloud $app's" >&2; exit 2; }
      # The app's own command for it, which checks the id against what it holds; the window that is open
      # already takes it.
      if have uwsm-app; then
        exec uwsm-app -- icloud "$app" open "$id"
      fi
      exec setsid icloud "$app" open "$id"
    fi
    # As the app launcher starts it (the desktop entry's own command), or its window, whose class is
    # icloud-<app>, if there is one.
    if have omarchy-launch-or-focus && have uwsm-app; then
      exec omarchy-launch-or-focus "icloud-$app" "uwsm-app -- icloud $app open"
    fi
    exec setsid icloud "$app" open
    ;;
  drive)
    # The background sync keeps this folder and no other (icloud drive start).
    folder=$HOME/iCloud\ Drive
    if [[ -d $folder ]]; then
      exec xdg-open "$folder"
    fi
    echo "open.sh: no $folder yet; turn the sync on with: icloud drive start" >&2
    exit 1
    ;;
  *)
    echo "open.sh: reminders, calendar, drive, photos, notes or findmy, not '$app'" >&2
    exit 2
    ;;
esac
