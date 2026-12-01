#!/usr/bin/env bash
# A picture of the bar widget and its card, for looking at a change: drawn with no display on the Omarchy shell's
# own components and the theme of the day, from made-up data only. The status files and the three status commands
# are the script's own stand-ins, in a runtime directory of its own: the real account, the running shell and the
# bar are never touched.
#
#   tests/plugin/preview.sh [out.png] [well|due|again|new]
#
# The picture is 400 pixels wide, or that times QT_SCALE_FACTOR. preview.png at the root of the repository, which
# the README shows and the plugin marketplace takes as the plugin's picture, is
# `QT_SCALE_FACTOR=3 tests/plugin/preview.sh preview.png due`.
#
# Needs an Omarchy (its shell's components), quickshell and jq.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$here/../..
out=$(realpath -m "${1:-icloud-bar-widget.png}")
scene=${2:-due}
real=${OMARCHY_SHELL_DIR:-/usr/share/omarchy/shell}
[ -d "$real/Ui" ] || { echo "preview: no Omarchy shell at $real" >&2; exit 1; }

work=$(mktemp -d /tmp/icloud-look.XXXXXX)
trap 'rm -rf "${work:?}"' EXIT
mkdir -p "$work/shell" "$work/run/icloud" "$work/bin" "$work/said"
chmod 700 "$work/run"
for part in "$real"/*; do
  [ "$(basename "$part")" = shell.qml ] || ln -s "$part" "$work/shell/$(basename "$part")"
done
cp "$here/preview.qml" "$work/shell/shell.qml"
cp -r "$root/plugin" "$work/shell/plugin"

now=$(date +%s)
for tool in icloud-session icloud-reminders icloud-drive icloud-photos icloud-notes icloud-findmy; do
  printf '#!/bin/sh\n[ "$*" = "--quiet status" ] && cat "%s/said/%s" 2>/dev/null\nexit 0\n' "$work" "$tool" >"$work/bin/$tool"
  chmod +x "$work/bin/$tool"
done
for tool in sh mkdir cat; do ln -s "$(command -v "$tool")" "$work/bin/$tool"; done
session='{"signed_in":true,"signing_in":false,"signed_out":false}'
reminders='{"due":0,"titles":[]}'
drive="{\"sync\":\"on\",\"last_sync\":\"$(date -u -d "@$((now - 12))" +%Y-%m-%dT%H:%M:%SZ)\",\"problem\":null}"
case $scene in
  well) ;;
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
  *) echo "preview: well, due, again or new, not '$scene'" >&2; exit 2 ;;
esac
jq -c --argjson at "$now" --argjson then $((now + 30 * 86400)) '. + {at: $at, expires_at: (if .signed_in then $then else 0 end)}' \
  <<<"$session" >"$work/run/icloud/session.json"
[ -z "$reminders" ] || jq -c --argjson at "$now" '. + {at: $at}' <<<"$reminders" >"$work/run/icloud/reminders.json"
printf '%s' "$drive" >"$work/said/icloud-drive"
if [ "$scene" = new ]; then
  echo '{"cloned":false,"left_icloud":false,"sync_tool":true,"flagged":{}}' >"$work/said/icloud-notes"
else
  echo '{"cloned":true,"left_icloud":false,"sync_tool":true,"flagged":{}}' >"$work/said/icloud-notes"
fi
if [ "$scene" = new ]; then
  echo '{"signed_in":false,"last_sync_unix":null,"left":null}' >"$work/said/icloud-photos"
else
  echo "{\"signed_in\":true,\"last_sync_unix\":$((now - 7300)),\"left\":null}" >"$work/said/icloud-photos"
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
timeout 30 env -u WAYLAND_DISPLAY -u DISPLAY XDG_RUNTIME_DIR="$work/run" PATH="$work/bin" ICLOUD_PREVIEW_OUT="$out" \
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
