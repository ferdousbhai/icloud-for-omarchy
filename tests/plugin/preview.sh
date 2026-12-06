#!/usr/bin/env bash
# A picture of the bar widget and its card, for looking at a change: drawn with no display on the Omarchy shell's
# own components and the theme of the day, from made-up data only. The status files, the commands the widget
# runs and the photos' previews are the script's own stand-ins, in a runtime directory and a cache of its own: the
# real account, the running shell and the bar are never touched, and no window opens anywhere.
#
#   tests/plugin/preview.sh [out.png] [full|well|due|again|new]
#
# full is everything the card can show: reminders due, devices, notes, photos, and each app's fact. well is the
# card with nothing in it but the apps, due the reminders alone, again a sign-in to make again, new nobody signed
# in yet.
#
# The picture is 400 pixels wide, or that times QT_SCALE_FACTOR. preview.png at the root of the repository, which
# the README shows and the plugin marketplace takes as the plugin's picture, is
# `QT_SCALE_FACTOR=3 tests/plugin/preview.sh preview.png full`.
#
# Needs an Omarchy (its shell's components), quickshell and jq; ImageMagick for the previews of `full`, which are
# plain tiles without it.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$here/../..
out=$(realpath -m "${1:-icloud-bar-widget.png}")
scene=${2:-due}
real=${OMARCHY_SHELL_DIR:-/usr/share/omarchy/shell}
[ -d "$real/Ui" ] || { echo "preview: no Omarchy shell at $real" >&2; exit 1; }

work=$(mktemp -d /tmp/icloud-look.XXXXXX)
trap 'rm -rf "${work:?}"' EXIT
mkdir -p "$work/shell" "$work/run/icloud" "$work/bin" "$work/said" "$work/cache/icloud-photos/thumbs"
chmod 700 "$work/run"
for part in "$real"/*; do
  [ "$(basename "$part")" = shell.qml ] || ln -s "$part" "$work/shell/$(basename "$part")"
done
cp "$here/preview.qml" "$work/shell/shell.qml"
cp -r "$root/plugin" "$work/shell/plugin"

now=$(date +%s)
# `icloud`, which answers `<app> --quiet status` and the rest with what said/ holds; each app as its package
# leaves it: its window's command, and for iCloud Drive a systemctl that knows its service.
{
  printf '#!/bin/sh\ncase $1 in auth) said=icloud ;; *) said=icloud-$1 ;; esac\nshift\ncase "$*" in\n'
  printf '  "--quiet status") cat "%s/said/$said" 2>/dev/null ;;\n' "$work"
  printf '  "--quiet list --limit "*) cat "%s/said/$said.list" 2>/dev/null ;;\n' "$work"
  printf '  "--quiet list --cached") cat "%s/said/$said.devices" 2>/dev/null ;;\n' "$work"
  printf 'esac\nexit 0\n'
} >"$work/bin/icloud"
for app in reminders photos notes findmy; do printf '#!/bin/sh\n' >"$work/bin/icloud-$app-app"; done
printf '#!/bin/sh\n[ "$*" = "--user cat icloud-drive.service" ]\n' >"$work/bin/systemctl"
chmod +x "$work/bin/"*
for tool in sh mkdir cat; do ln -s "$(command -v "$tool")" "$work/bin/$tool"; done
session='{"signed_in":true,"signing_in":false,"signed_out":false}'
reminders='{"due":0,"titles":[]}'
drive="{\"sync\":\"on\",\"files\":90,\"last_sync\":\"$(date -u -d "@$((now - 12))" +%Y-%m-%dT%H:%M:%SZ)\",\"problem\":null}"
case $scene in
  well) ;;
  full)
    reminders='{"due":3,"open":14,"items":[{"id":"REM-1","title":"Call Dana about the keys"},{"id":"REM-2","title":"Water the plants"},{"id":"REM-3","title":"Renew the passport"}]}'
    then=$((now - 7300))
    jq -cn --argjson then "$then" '
      [["a1==", "Alex\u2019s iPhone", 82, false, true], ["b2==", "Alex\u2019s MacBook Air", 100, true, true],
       ["c3==", "Alex\u2019s Apple Watch", 14, false, false], ["d4==", "Alex\u2019s AirPods Pro", null, false, false]]
      | map({id: .[0], name: .[1], battery_percent: .[2], charging: .[3], online: .[4], as_of_unix: $then})' \
      >"$work/said/icloud-findmy.devices"
    jq -cn --argjson now "$now" '[["Notes/Groceries.md", "Groceries", 420], ["Work/Plan.md", "Quarterly plan", 10800], ["Notes/Trip.md", "Trip ideas", 190000]]
      | map({path: .[0], title: .[1], modified_ms: (($now - .[2]) * 1000)})' >"$work/said/icloud-notes.list"
    # Made-up pictures: four previews, and one photo that has none yet.
    thumbs=$work/cache/icloud-photos/thumbs
    n=0
    for colours in '#c9794b-#f1d6a8' '#3d6b8e-#a9cfe0' '#55714a-#c5d6a0' '#7a4a6d-#e3b7c8'; do
      n=$((n + 1))
      if command -v magick >/dev/null; then
        magick -size 240x240 "gradient:${colours%-*}-${colours#*-}" -rotate $((n * 40)) -gravity center -extent 240x240 \
          "$thumbs/PHOTO-$n.jpg" 2>/dev/null || true
      fi
    done
    jq -cn --arg dir "$thumbs" '[range(1; 6)] | map({id: "PHOTO-\(.)", thumb_path: (if . < 5 then "\($dir)/PHOTO-\(.).jpg" else null end)})' \
      >"$work/said/icloud-photos.list"
    ;;
  due) reminders='{"due":7,"titles":["Call Dana about the keys","Water the plants","Renew the passport","Book the dentist","Send the rent"]}' ;;
  again)
    session='{"signed_in":false,"signing_in":false,"signed_out":true}'
    reminders='{"due":2,"titles":["Call Dana about the keys","Water the plants"]}'
    drive="{\"sync\":\"on\",\"last_sync\":\"$(date -u -d "@$((now - 7300))" +%Y-%m-%dT%H:%M:%SZ)\",\"problem\":{\"code\":\"sign_in_required\"}}"
    ;;
  new)
    session='{"signed_in":false,"signing_in":false,"signed_out":false}'
    reminders=
    drive='{"sync":"off","last_sync":null,"problem":null}'
    ;;
  *) echo "preview: full, well, due, again or new, not '$scene'" >&2; exit 2 ;;
esac
jq -c --argjson at "$now" --argjson then $((now + 30 * 86400)) '. + {at: $at, expires_at: (if .signed_in then $then else 0 end)}' \
  <<<"$session" >"$work/run/icloud/session.json"
[ -z "$reminders" ] || jq -c --argjson at "$now" '. + {at: $at}' <<<"$reminders" >"$work/run/icloud/reminders.json"
printf '%s' "$drive" >"$work/said/icloud-drive"
if [ "$scene" = new ]; then
  echo '{"cloned":false,"left_icloud":false,"sync_tool":true,"flagged":{}}' >"$work/said/icloud-notes"
else
  echo '{"cloned":true,"left_icloud":false,"sync_tool":true,"notes":99,"flagged":{}}' >"$work/said/icloud-notes"
fi
if [ "$scene" = new ]; then
  echo '{"signed_in":false,"last_sync_unix":null,"left":null}' >"$work/said/icloud-photos"
else
  echo "{\"signed_in\":true,\"assets\":1563,\"last_sync_unix\":$((now - 7300)),\"left\":null}" >"$work/said/icloud-photos"
fi

# A Quickshell built with GTK exits where GTK finds no display: it gets a broadway display of its own.
gdk=()
broadway=
if command -v broadwayd >/dev/null; then
  XDG_RUNTIME_DIR="$work/run" broadwayd :47 >/dev/null 2>&1 &
  broadway=$!
  gdk=(GDK_BACKEND=broadway BROADWAY_DISPLAY=:47)
fi
# The home stays, for the theme of the day; nothing is written to it.
qs=$(command -v qs || command -v quickshell)
timeout 30 env -u WAYLAND_DISPLAY -u DISPLAY XDG_RUNTIME_DIR="$work/run" XDG_CACHE_HOME="$work/cache" PATH="$work/bin" \
  ICLOUD_PREVIEW_OUT="$out" \
  "${gdk[@]}" QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software QT_QPA_PLATFORMTHEME= QT_STYLE_OVERRIDE= \
  "$qs" --no-color -p "$work/shell" >"$work/log" 2>&1 || true
[ -z "$broadway" ] || kill "$broadway" 2>/dev/null || true
if ! grep -q PREVIEW_SAVED "$work/log" || [ ! -s "$out" ]; then
  cat "$work/log" >&2
  echo "preview: the widget did not draw" >&2
  exit 1
fi
grep -E 'WARN|ERROR' "$work/log" | grep -F "$work/shell/plugin" >&2 || true
echo "picture: $out"
