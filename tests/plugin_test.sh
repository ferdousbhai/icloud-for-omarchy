#!/usr/bin/env bash
# The bar widget (manifest.json, plugin/) is linted, then run in a Quickshell of its own, with no display, on
# stand-ins for the types it takes from the Omarchy shell (tests/plugin/qs/Ui) and the ones it reads its words and
# sizes through (tests/plugin/qs/Commons). It is handed the status files as icloud-sessiond and Reminders' timer
# write them, and stand-ins for the three status commands it runs, and every state has to read as it should: in
# the bar (lit, dimmed, the count, the tooltip) and in the card a click drops from it, whose every text is read
# back, with what its buttons run.
#
# What it reads is not trusted: a reminder's title shaped like markup has to stay the text it is, a long one is
# cut, a list is capped, a number is clamped, and nothing read may reach a command. The only commands it runs are
# the three status ones, each with the same fixed arguments; the sign-in is only ever started by its button, in a
# terminal.
#
#   tests/plugin_test.sh
#
# Needs quickshell, qmllint and jq (Arch: quickshell, qt6-declarative, jq). The runtime directory, the home and
# the commands are the test's own: the running shell, the real status files and the real account are never read,
# and every name and title here is made up.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$here/..
plugin=$root/plugin
# Qt 6's, which Arch keeps out of PATH; a plain `qmllint` may be an older Qt's, with other options.
qmllint=/usr/lib/qt6/bin/qmllint
[ -x "$qmllint" ] || qmllint=qmllint6
qs=$(command -v qs || command -v quickshell || true)
[ -n "$qs" ] || { echo "plugin: quickshell is required" >&2; exit 1; }
for tool in "$qmllint" jq; do
  command -v "$tool" >/dev/null || { echo "plugin: $tool is required" >&2; exit 1; }
done
fail() { echo "plugin: $*" >&2; exit 1; }

# Every warning is an error here: QML reports a property that does not exist only as the file loads.
"$qmllint" -W 0 -I "$here/plugin" "$plugin/Widget.qml" "$plugin/Card.qml"
jq -e '.id == "ferdousbhai.icloud" and .entryPoints.barWidget == "plugin/Widget.qml" and .license == "MIT"' \
  "$root/manifest.json" >/dev/null || fail "manifest.json is not this plugin's"
# The plugin marketplace takes a name, author and license of at most 120 characters and a description of at most 500.
jq -e '(.description | length) <= 500 and (.name | length) <= 120 and (.author | length) <= 120 and (.license | length) <= 120' \
  "$root/manifest.json" >/dev/null || fail "manifest.json: a field is longer than the plugin marketplace takes"
bash -n "$plugin/open.sh"
bash -n "$plugin/signin.sh"
# Every catalog is a flat object of strings, or for a string that counts, of the forms its language has; and English
# has every word the widget and its card ask for.
for catalog in "$plugin"/i18n/*.json; do
  jq -e 'type == "object" and all(.[]; type == "string" or (type == "object" and has("other") and all(.[]; type == "string")))' \
    "$catalog" >/dev/null || fail "$catalog is not a flat catalog"
done
{
  grep -ohE '(strings|words)\.tn?\("[^"]*"' "$plugin"/*.qml | sed 's/.*("//; s/"$//' | grep -v '\.$'
  printf 'app.%s\n' reminders drive photos notes findmy
} | sort -u | while IFS= read -r key; do
  jq -e --arg k "$key" 'has($k)' "$plugin/i18n/en.json" >/dev/null || fail "en.json lacks '$key'"
done
# A text reads its words as markup unless told not to, and a reminder's title is anything that was typed: every
# Text the plugin writes says it is plain, on its next line.
for qml in "$plugin"/*.qml; do
  if awk '/(^|[^A-Za-z_.])Text \{/ { getline next_line; if (next_line !~ /textFormat: Text\.PlainText/) { print FILENAME ":" NR ": " $0; bad = 1 } } END { exit !bad }' "$qml"; then
    fail "a Text that is not plain text"
  fi
done
# Omarchy's own check of the manifest, where there is an Omarchy. It takes the folder a plugin is installed as:
# the repository, without what a plugin must not hold (the checkout's own links and build output).
if command -v omarchy-plugin-validate >/dev/null; then
  as_installed=$(mktemp -d /tmp/icloud-plugin.XXXXXX)
  cp -r "$root/manifest.json" "$plugin" "$as_installed/"
  omarchy-plugin-validate "$as_installed" >/dev/null || { rm -rf "$as_installed"; exit 1; }
  rm -rf "$as_installed"
fi
# A timer that repeats is a poll.
if grep -n 'repeat: *true' "$plugin"/*.qml; then
  fail "the widget polls"
fi
# The plugin asks nothing of the network: no request of its own, and the one address it knows is where the apps
# are to be had, which only a click on "How to install" hands to the browser.
if grep -nE 'XMLHttpRequest|WebSocket|fetch\(|curl|wget' "$plugin"/*.qml "$plugin"/*.sh; then
  fail "the plugin reaches for the network"
fi
urls=$(grep -ohE 'https?://[^" ]+' "$plugin"/*.qml "$plugin"/*.sh | sort -u)
[ "$urls" = "https://github.com/ferdousbhai/icloud-for-omarchy#install" ] || fail "an address that is not the install page: $urls"
# The only programs the widget starts by itself, with these arguments and no others.
commands=$(grep -ohE 'command: \[[^]]*\]' "$plugin/Widget.qml" | sort)
expected='command: ["icloud-drive", "--quiet", "status"]
command: ["icloud-notes", "--quiet", "status"]
command: ["icloud-photos", "--quiet", "status"]
command: ["icloud-session", "--quiet", "status"]'
[ "$commands" = "$expected" ] || fail "the widget runs something else: $commands"

# Short: Quickshell puts a socket under the runtime directory, and a socket's path has little room.
work=$(mktemp -d /tmp/icloud-bar.XXXXXX)
shell=
broadway=
cleanup() {
  [ -n "$shell" ] && kill "$shell" 2>/dev/null || true
  [ -n "$broadway" ] && kill "$broadway" 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "${work:?}"
}
trap cleanup EXIT
mkdir -p "$work/shell/Ui" "$work/shell/Commons" "$work/run" "$work/home" "$work/bin" "$work/sys" "$work/stubs" \
  "$work/said" "$work/off"
chmod 700 "$work/run"
cp "$here/plugin/shell.qml" "$work/shell/"
cp -r "$plugin" "$work/shell/plugin"
cp "$here/plugin/qs/Ui/"* "$work/shell/Ui/"
cp "$here/plugin/qs/Commons/"* "$work/shell/Commons/"

# What the card runs to open an app (plugin/open.sh), with stand-ins for Omarchy's launchers that only say what
# they were asked: each app is started as its desktop entry starts it, its window brought forward if there is one,
# and iCloud Drive, which has none, opens its folder.
for stub in omarchy-launch-or-focus uwsm-app xdg-open setsid icloud-reminders icloud-photos icloud-notes icloud-findmy; do
  printf '#!/bin/sh\necho "%s $*"\n' "$stub" >"$work/stubs/$stub"
  chmod +x "$work/stubs/$stub"
done
opens() { # path home expected-output arguments...
  local path=$1 home=$2 expected=$3 got
  shift 3
  got=$(HOME="$home" PATH="$path" /bin/bash "$plugin/open.sh" "$@" 2>&1) || true
  [ "$got" = "$expected" ] || fail "open.sh $* gives '$got', expected '$expected'"
}
mkdir -p "$work/bare" "$work/home/iCloud Drive"
for tool in setsid icloud-notes xdg-open; do ln -s "$work/stubs/$tool" "$work/bare/$tool"; done
for app in reminders photos notes findmy; do
  opens "$work/stubs" "$work/home" "omarchy-launch-or-focus icloud-$app uwsm-app -- icloud-$app open" "$app"
done
# Without Omarchy's launcher: the app's own command.
opens "$work/bare" "$work/home" 'setsid icloud-notes open' notes
opens "$work/bare" "$work/home" 'open.sh: icloud-photos is not installed' photos
opens "$work/stubs" "$work/home" "xdg-open $work/home/iCloud Drive" drive
opens "$work/stubs" "$work/off" "open.sh: no $work/off/iCloud Drive yet; turn the sync on with: icloud-drive start" drive
# Any other word is refused, and none is run.
opens "$work/stubs" "$work/home" "open.sh: reminders, drive, photos, notes or findmy, not 'x; touch $work/pwned'" "x; touch $work/pwned"
opens "$work/stubs" "$work/home" "open.sh: reminders, drive, photos, notes or findmy, not ''"
[ ! -e "$work/pwned" ] || fail "open.sh ran its argument"

# "Sign in" (plugin/signin.sh) runs the apps' own sign-in command and nothing else: never the real one here.
printf '#!/bin/sh\necho "icloud-session $*" >>"%s/signin-calls"\nexit "$(cat "%s/signin-exit")"\n' "$work" "$work" >"$work/stubs/icloud-session"
chmod +x "$work/stubs/icloud-session"
echo 0 >"$work/signin-exit"
PATH="$work/stubs:$work/sys:/usr/bin" /bin/bash "$plugin/signin.sh" >"$work/signin-out" || fail "signin.sh failed on a sign-in that worked"
echo 1 >"$work/signin-exit"
if PATH="$work/stubs:$work/sys:/usr/bin" /bin/bash "$plugin/signin.sh" >>"$work/signin-out"; then
  fail "signin.sh passed a sign-in that failed"
fi
[ "$(cat "$work/signin-calls")" = 'icloud-session sign-in
icloud-session sign-in' ] || fail "signin.sh ran: $(cat "$work/signin-calls")"
grep -q 'Not signed in' "$work/signin-out" || fail "signin.sh did not say the sign-in failed"
if PATH="$work/off" /bin/bash "$plugin/signin.sh" >"$work/signin-out"; then
  fail "signin.sh passed with no icloud-session"
fi
grep -q 'icloud-session is not installed' "$work/signin-out" || fail "signin.sh did not say what is missing"
rm "$work/stubs/icloud-session"

# The widget asks which apps are installed by their names on the path: the path it runs with here holds what it
# needs for that and, in bin, only the stand-ins the test puts there. A stand-in that answers a status command
# says what the test left for it in said/, and notes how it was called.
for tool in sh mkdir cat; do ln -s "$(command -v "$tool")" "$work/sys/$tool"; done
install() { # tool...
  local tool
  for tool in "$@"; do
    printf '#!/bin/sh\necho "%s $*" >>"%s/calls"\n[ "$*" = "--quiet status" ] && cat "%s/said/%s" 2>/dev/null\nexit 0\n' \
      "$tool" "$work" "$work" "$tool" >"$work/bin/$tool"
    chmod +x "$work/bin/$tool"
  done
}
uninstall() { local tool; for tool in "$@"; do rm -f "$work/bin/$tool"; done; }
answers() { printf '%s' "$2" >"$work/said/$1"; } # tool what-its-status-prints
called() { grep -c "^$1 " "$work/calls" 2>/dev/null || true; }

# A Quickshell built with GTK (Omarchy's, from 0.3.2.r7) exits where GTK finds no display, offscreen or not: it
# gets a broadway display of its own, which nothing shows.
gdk=()
if command -v broadwayd >/dev/null; then
  XDG_RUNTIME_DIR="$work/run" broadwayd :49 >/dev/null 2>&1 &
  broadway=$!
  gdk=(GDK_BACKEND=broadway BROADWAY_DISPLAY=:49)
fi
start() { # extra environment...
  env -u WAYLAND_DISPLAY -u DISPLAY HOME="$work/home" XDG_RUNTIME_DIR="$work/run" XDG_CACHE_HOME="$work/home/cache" \
    XDG_CONFIG_HOME="$work/home/config" XDG_STATE_HOME="$work/home/state" XDG_DATA_HOME="$work/home/data" \
    PATH="$work/bin:$work/sys" "$@" \
    "${gdk[@]}" QT_QPA_PLATFORM=offscreen "$qs" --no-color -p "$work/shell" >"$work/log" 2>&1 &
  shell=$!
}
start ICLOUD_TEST_BAR=1

now() { date +%s; }
# A status file as its writer leaves it: whole beside the file, then moved over it.
say() { # session|reminders fields-json [age-in-seconds]
  mkdir -p "$work/run/icloud"
  jq -c --argjson at $(($(now) - ${3:-0})) '. + {at: $at}' <<<"$2" >"$work/run/icloud/.$1.part"
  mv "$work/run/icloud/.$1.part" "$work/run/icloud/$1.json"
}
# What the widget last said has to become `standing | tooltip` within the seconds given.
last() { # what seconds expected
  local got=
  for _ in $(seq $(($2 * 10))); do
    got=$(sed -n "s/.*$1: //p" "$work/log" | tail -n 1)
    [ "$got" = "$3" ] && return
    kill -0 "$shell" 2>/dev/null || break
    sleep 0.1
  done
  echo "plugin: expected $1 '$3', the widget says '$got'" >&2
  cat "$work/log" >&2
  exit 1
}
shows() { last standing "$1" "$2"; }
reads() { last card "$1" "$2"; }
ran() { last ran "$1" "$2"; }
# Asks the shell the widget runs in to do something (tests/plugin/shell.qml).
asks=0
ask() {
  asks=$((asks + 1))
  printf '%s\n' "$1" >"$work/run/icloud-test.part"
  mv "$work/run/icloud-test.part" "$work/run/icloud-test"
}
# Opens the card as a click on the widget does: it looks again for the installed apps and asks how they stand.
open_card() {
  ask "close $asks"
  sleep 0.3
  ask "open $asks"
}
# A text the card would read as markup fails, whenever it was shown.
plain() {
  if grep -n 'RICH(' "$work/log"; then
    fail "the card reads a title as markup"
  fi
}
there=$work/shell/plugin
signin="omarchy-launch-floating-terminal-with-presentation 'bash '\\''$there/signin.sh'\\'''"

# ---- nothing is installed ------------------------------------------------------------------------------------
shows 10 'none dim | iCloud: not installed'
for _ in $(seq 100); do
  [ -d "$work/run/icloud" ] && break
  sleep 0.1
done
[ -d "$work/run/icloud" ] || fail "the widget did not make the folder it watches"
[ "$(stat -c %a "$work/run/icloud")" = 700 ] || fail "the folder the widget made is not the owner's alone"
# so that the watches are set before the first file, as they are long before a daemon's
sleep 0.5
reads 5 "iCloud | NOT INSTALLED | This widget shows what iCloud for Omarchy's apps do. None of them is installed. | How to install"
ask 'click How to install'
ran 5 'xdg-open https://github.com/ferdousbhai/icloud-for-omarchy#install'
[ ! -e "$work/calls" ] || fail "the widget ran something with nothing installed: $(cat "$work/calls")"

# ---- the sign-in, as the status command tells it (a daemon that writes no file, or none yet) -----------------
in_a_month=$(($(now) + 30 * 86400))
signed_in="{\"signed_in\":true,\"apple_id\":\"alex@example.com\",\"full_name\":\"Alex Example\",\"dsid\":\"1000\",\"expires_at\":$in_a_month,\"signing_in\":false,\"find_my_authorized\":false,\"find_my_password_stored\":false,\"sign_out_reason\":null}"
signed_out() { jq -c --arg why "$1" '.signed_in = false | .apple_id = null | .expires_at = null | .sign_out_reason = (if $why == "" then null else $why end)' <<<"$signed_in"; }
install icloud-session icloud-notes
# Notes as its status has it: a vault that is set up, with its sync engine, and nothing to settle.
notes() { # cloned [conflicts-json]
  jq -cn --argjson cloned "$1" --argjson conflict "${2:-[]}" \
    '{vault: "/home/alex/<b>Notes</b>", cloned: $cloned, left_icloud: false, sync_tool: true, signed_in: true, apple_id: "alex@example.com", notes: 97, folders: 11, flagged: (if ($conflict | length) > 0 then {conflict: $conflict} else {} end)}'
}
answers icloud-notes "$(notes true)"
answers icloud-session "$signed_in"
open_card
shows 5 'well | iCloud: signed in'
# Notes says nothing of itself here: its row is its name.
reads 5 'iCloud | SIGNED IN | Notes | (green)'
ask 'click Notes'
ran 5 "bash '$there/open.sh' notes"
# Notes' own health: a vault not set up yet, notes with a conflict to settle (their count, never their names), no
# answer, and a vault that left iCloud for Omacloud, which is no longer needed here.
answers icloud-notes "$(notes false)"
open_card
reads 5 'iCloud | SIGNED IN | Notes | (yellow) | not set up yet'
answers icloud-notes "$(notes true '["Work/<b>Plan</b>.md","Groceries.md"]')"
open_card
reads 5 'iCloud | SIGNED IN | Notes | (red) | 2 conflicts'
answers icloud-notes ''
open_card
reads 5 'iCloud | SIGNED IN | Notes | (red) | a problem'
answers icloud-notes "$(notes true | jq -c '.left_icloud = true')"
open_card
reads 5 'iCloud | SIGNED IN'
answers icloud-notes "$(notes true)"
open_card
reads 5 'iCloud | SIGNED IN | Notes | (green)'
# Nobody has signed in yet: quiet, with the way to.
answers icloud-session "$(signed_out '')"
open_card
shows 5 'out dim | iCloud: not signed in'
reads 5 'iCloud | NOT SIGNED IN | Notes | (yellow) | Sign in'
ask 'click Sign in'
ran 5 "$signin"
# Signed out because the owner asked: as quiet as before anyone signed in.
answers icloud-session "$(signed_out 'Signed out of iCloud')"
open_card
ask 'click Notes'
ran 5 "bash '$there/open.sh' notes"
shows 5 'out dim | iCloud: not signed in'
# Apple ended the session: that is the one to make again, and it lights the bar. The reason, which is the
# daemon's to word, is not shown.
answers icloud-session "$(signed_out 'Apple ended the iCloud session (<b>it expired</b>)')"
open_card
shows 5 'again lit | iCloud: sign in again'
reads 5 'iCloud | SIGN IN AGAIN | Notes | (red) | Sign in'
ask 'click Sign in'
ran 5 "$signin"
# A sign-in that has run out reads the same, whatever else the answer says.
answers icloud-session "$(jq -c --argjson then $(($(now) - 60)) '.expires_at = $then' <<<"$signed_in")"
open_card
ask 'click Notes'
ran 5 "bash '$there/open.sh' notes"
shows 5 'again lit | iCloud: sign in again'
reads 5 'iCloud | SIGN IN AGAIN | Notes | (red) | Sign in'
# The window is open.
answers icloud-session "$(jq -c '.signing_in = true' <<<"$(signed_out '')")"
open_card
reads 5 'iCloud | SIGNING IN | Notes | (green)'
# No answer (the daemon cannot be reached), or one that is no status: unknown, quiet, and nothing to click that
# would not help.
for answer in '' 'half a li' '[1,2]' '{"signed_in":"<b>yes</b>"}' "{\"signed_in\":true,\"pad\":\"$(head -c 70000 /dev/zero | tr '\0' x)\"}"; do
  answers icloud-session "$signed_in"
  open_card
  shows 5 'well | iCloud: signed in'
  answers icloud-session "$answer"
  open_card
  shows 5 'unknown dim | iCloud: sign-in unknown'
  reads 5 'iCloud | SIGN-IN UNKNOWN | Notes | (green)'
done

# ---- the sign-in, as icloud-sessiond writes it ----------------------------------------------------------------
# The file is followed as it changes, within seconds and with nothing asked.
asked=$(called icloud-session)
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
shows 5 'well | iCloud: signed in'
say session '{"signed_in":false,"signing_in":false,"expires_at":0,"signed_out":true}'
shows 5 'again lit | iCloud: sign in again'
say session '{"signed_in":false,"signing_in":false,"expires_at":0,"signed_out":false}'
shows 5 'out dim | iCloud: not signed in'
say session '{"signed_in":false,"signing_in":true,"expires_at":0,"signed_out":false}'
shows 5 'well | iCloud: signing in'
# One that runs out in three seconds: the bar says so when it does, with nothing written.
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$(($(now) + 3)),\"signed_out\":false}"
shows 5 'well | iCloud: signed in'
shows 8 'again lit | iCloud: sign in again'
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
shows 5 'well | iCloud: signed in'
# While the file tells of the sign-in, opening the card asks nothing of the session.
answers icloud-session "$(signed_out '')"
open_card
ask 'click Notes'
ran 5 "bash '$there/open.sh' notes"
shows 5 'well | iCloud: signed in'
[ "$(called icloud-session)" = "$asked" ] || fail "the widget asked for the sign-in although its file was there"
# A file that is no status says nothing: the daemon is asked instead.
printf 'half a li' >"$work/run/icloud/session.json"
shows 5 'out dim | iCloud: not signed in'
[ "$(called icloud-session)" -gt "$asked" ] || fail "the widget did not ask for the sign-in when its file no longer read"
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
shows 5 'well | iCloud: signed in'

# ---- Reminders, as its timer writes each minute ----------------------------------------------------------------
# A file without the app is not shown.
say reminders '{"due":2,"titles":["Call Dana","Water the plants"]}'
sleep 1
shows 5 'well | iCloud: signed in'
install icloud-reminders
open_card
shows 5 'due lit [2] | iCloud: 2 reminders due today'
reads 5 'iCloud | 2 REMINDERS DUE TODAY | Call Dana | Water the plants | Reminders | (green) | Notes | (green)'
# A click on a title opens Reminders, and no title is part of what runs.
ask 'click Water the plants'
ran 5 "bash '$there/open.sh' reminders"
# Nothing due reads as that, not as nothing known.
say reminders '{"due":0,"titles":[]}'
shows 5 'well | iCloud: no reminders due today'
reads 5 'iCloud | NO REMINDERS DUE TODAY | Reminders | (green) | Notes | (green)'
say reminders '{"due":1,"titles":["Renew the passport"]}'
shows 5 'due lit [1] | iCloud: 1 reminder due today'
# More than the card names: the first five, and how many more.
say reminders "$(jq -cn '{due: 12, titles: [range(1;9) | "Errand \(.)"]}')"
shows 5 'due lit [12] | iCloud: 12 reminders due today'
reads 5 'iCloud | 12 REMINDERS DUE TODAY | Errand 1 | Errand 2 | Errand 3 | Errand 4 | Errand 5 | and 7 more | Reminders | (green) | Notes | (green)'
# A count alone, from a file that names none.
say reminders '{"due":3}'
reads 5 'iCloud | 3 REMINDERS DUE TODAY | Reminders | (green) | Notes | (green)'
# A title is anything that was typed: markup stays the text it is, a quote ends nothing, a long one is cut, one
# of several lines is one line, and what is no title is passed over. Clicking one runs what any other does.
long=$(printf 'x%.0s' $(seq 300))
say reminders "$(jq -cn --arg long "$long" --arg quote "'; touch $work/pwned; '" \
  '{due: 4, titles: ["<b>Bold</b> <img src=\"file:///etc/passwd\">", null, 7, {name: "x"}, "", $quote, $long, "two\nlines"]}')"
reads 5 "iCloud | 4 REMINDERS DUE TODAY | <b>Bold</b> <img src=\"file:///etc/passwd\"> | '; touch $work/pwned; ' | ${long:0:80} | two lines | Reminders | (green) | Notes | (green)"
ask "click '; touch $work/pwned; '"
ran 5 "bash '$there/open.sh' reminders"
ask 'click <b>Bold</b> <img src="file:///etc/passwd">'
ran 5 "bash '$there/open.sh' reminders"
plain
# A count that is no count is none, and one beyond belief is capped.
say reminders '{"due":"<b>9</b>","titles":["Call Dana"]}'
shows 5 'well | iCloud: no reminders due today'
say reminders '{"due":-4,"titles":"Call Dana"}'
reads 5 'iCloud | NO REMINDERS DUE TODAY | Reminders | (green) | Notes | (green)'
say reminders '{"due":123456789012,"titles":["Call Dana"]}'
shows 5 'due lit [9999] | iCloud: 9999 reminders due today'
reads 5 'iCloud | 9999 REMINDERS DUE TODAY | Call Dana | and 9998 more | Reminders | (green) | Notes | (green)'
# The sign-in comes first, and the reminders still count.
say reminders '{"due":2,"titles":["Call Dana","Water the plants"]}'
say session '{"signed_in":false,"signing_in":false,"expires_at":0,"signed_out":true}'
shows 5 'again lit [2] | iCloud: sign in again · 2 reminders'
reads 5 'iCloud | SIGN IN AGAIN · 2 REMINDERS | Call Dana | Water the plants | Reminders | (red) | Notes | (red) | Sign in'
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
shows 5 'due lit [2] | iCloud: 2 reminders due today'
# A timer that stopped: its last line is two seconds from old, and nothing more is written. The reminders are
# then not known, which is not the same as none due.
say reminders '{"due":2,"titles":["Call Dana","Water the plants"]}' 298
shows 5 'due lit [2] | iCloud: 2 reminders due today'
shows 6 'well | iCloud: signed in'
reads 5 'iCloud | SIGNED IN | Reminders | (red) | not running | Notes | (green)'
# One that comes back is believed at once, and a line that is no JSON reads as no line.
say reminders '{"due":1,"titles":["Call Dana"]}'
shows 5 'due lit [1] | iCloud: 1 reminder due today'
printf 'half a li' >"$work/run/icloud/reminders.json"
shows 5 'well | iCloud: signed in'
say reminders '{"due":0,"titles":[]}'
shows 5 'well | iCloud: no reminders due today'

# ---- iCloud Drive and Photos, asked as the card opens ----------------------------------------------------------
ago() { date -u -d "@$(($(now) - $1))" +%Y-%m-%dT%H:%M:%SZ; }
drive() { # sync last-sync-or-null problem-or-null
  jq -cn --arg sync "$1" --argjson last "$2" --argjson problem "$3" \
    '{sync: $sync, starts_at_login: true, signed_in: true, folder: "/home/alex/<b>iCloud Drive</b>", files: 93, folders: 19, last_sync: $last, problem: $problem, not_synced: [{path: "Taxes/<i>2025</i>.pdf", reason: "a name iCloud does not take"}]}'
}
photos() { # last-sync-unix-or-null
  jq -cn --argjson last "$1" '{signed_in: true, sign_in_error: null, assets: 1200, albums: 4, last_sync_unix: $last, library_dir: "/home/alex/Pictures/<b>iCloud</b>", left: null}'
}
head='iCloud | NO REMINDERS DUE TODAY | Reminders | (green)'
tail='Notes | (green) | Find My | (green)'
install icloud-drive icloud-photos icloud-findmy
# The sync ran a moment ago: in step, which needs no word. Nor does when Photos, which syncs when it is opened, last did.
answers icloud-drive "$(drive on "\"$(ago 10)\"" null)"
answers icloud-photos "$(photos $(($(now) - 7300)))"
open_card
reads 5 "$head | iCloud Drive | (green) | Photos | (green) | $tail"
ask 'click iCloud Drive'
ran 5 "bash '$there/open.sh' drive"
ask 'click Photos'
ran 5 "bash '$there/open.sh' photos"
ask 'click Find My'
ran 5 "bash '$there/open.sh' findmy"
# A pass that has been going for ten minutes, and one that never finished yet.
answers icloud-drive "$(drive on "\"$(ago 600)\"" null)"
answers icloud-photos "$(photos null)"
open_card
reads 5 "$head | iCloud Drive | (yellow) | syncing | Photos | (yellow) | not synced yet | $tail"
answers icloud-drive "$(drive on null null)"
answers icloud-photos "$(photos $(($(now) - 30)))"
open_card
reads 5 "$head | iCloud Drive | (yellow) | syncing | Photos | (green) | $tail"
# Off, with when it last was in step.
answers icloud-drive "$(drive off "\"$(ago 11000)\"" null)"
answers icloud-photos "$(photos $(($(now) - 3 * 86400 - 60)))"
open_card
reads 5 "$head | iCloud Drive | (red) | sync is off | last synced 3 hours ago | Photos | (green) | $tail"
answers icloud-drive "$(drive off null null)"
answers icloud-photos "$(photos $(($(now) - 2705)))"
open_card
reads 5 "$head | iCloud Drive | (red) | sync is off | Photos | (green) | $tail"
# What holds it up, in a word; the message, which may name a file, is never shown.
answers icloud-drive "$(drive on "\"$(ago 3700)\"" '{"code":"sign_in_required","message":"sign in to iCloud required","hint":null}')"
open_card
reads 5 "$head | iCloud Drive | (yellow) | waiting for sign-in | last synced 1 hour ago | Photos | (green) | $tail"
answers icloud-drive "$(drive on "\"$(ago 200000)\"" '{"code":"offline","message":"no network","hint":null}')"
open_card
reads 5 "$head | iCloud Drive | (yellow) | offline | last synced 2 days ago | Photos | (green) | $tail"
answers icloud-drive "$(drive on "\"$(ago 120)\"" '{"code":"too_many_deletions","message":"<b>Taxes</b> and 40 more would be deleted","hint":"<img src=x>"}')"
open_card
reads 5 "$head | iCloud Drive | (red) | a problem | last synced 2 minutes ago | Photos | (green) | $tail"
# Left iCloud for Omacloud on this computer: no longer needed here, and off the card.
answers icloud-drive '{"sync":"off","left":{"at":"2026-10-01T00:00:00Z","folder":"/home/alex/iCloud Drive"},"folder":"/home/alex/iCloud Drive"}'
answers icloud-photos "$(jq -c '.left = {at: 1, folder: "/home/alex/Pictures"}' <<<"$(photos null)")"
open_card
reads 5 "$head | $tail"
# No answer, one that is no status, one too long to be one, a time that is no time: a problem, or no time.
for answer in '' 'half a li' '"on"' "{\"sync\":\"on\",\"pad\":\"$(head -c 70000 /dev/zero | tr '\0' x)\"}"; do
  answers icloud-drive "$answer"
  answers icloud-photos "$answer"
  open_card
  reads 5 "$head | iCloud Drive | (red) | a problem | Photos | (red) | a problem | $tail"
  answers icloud-drive "$(drive on '"<b>yesterday</b>"' null)"
  answers icloud-photos "$(photos '"<b>yesterday</b>"')"
  open_card
  reads 5 "$head | iCloud Drive | (yellow) | syncing | Photos | (yellow) | not synced yet | $tail"
done
plain

# ---- any subset of the apps -----------------------------------------------------------------------------------
uninstall icloud-reminders icloud-photos icloud-notes
answers icloud-drive "$(drive on "\"$(ago 10)\"" null)"
open_card
reads 5 'iCloud | SIGNED IN | iCloud Drive | (green) | Find My | (green)'
uninstall icloud-drive icloud-findmy icloud-session
open_card
shows 5 'none dim | iCloud: not installed'
reads 5 "iCloud | NOT INSTALLED | This widget shows what iCloud for Omarchy's apps do. None of them is installed. | How to install"
install icloud-session icloud-reminders icloud-notes
say reminders '{"due":1,"titles":["Call Dana"]}'
open_card
shows 5 'due lit [1] | iCloud: 1 reminder due today'

# Everything the widget ran by itself, from the first moment: the four status commands, each with its fixed
# arguments, and never the sign-in.
ran_all=$(sort -u "$work/calls")
[ "$ran_all" = 'icloud-drive --quiet status
icloud-notes --quiet status
icloud-photos --quiet status
icloud-session --quiet status' ] || fail "the widget ran: $ran_all"
[ ! -e "$work/pwned" ] || fail "a reminder's title was run"

# The words come from the catalog, and follow it as it changes.
jq '.["summary.in"] = "all is well" | .tooltip = "iCloud says: %1"' "$plugin/i18n/en.json" \
  >"$work/shell/plugin/i18n/en.json.part"
mv "$work/shell/plugin/i18n/en.json.part" "$work/shell/plugin/i18n/en.json"
rm "$work/run/icloud/reminders.json"
shows 5 'well | iCloud says: all is well'

# With an Omarchy installed, once more on the shell's own components in place of the stand-ins: the widget and its
# card have to load on them without an error and read the same, a title shaped like markup too. This is the
# nearest thing to the bar itself that needs no display, and it is what tells of a shell that changed under us.
# (The shell's own button and popup ask more of a bar than the test has, so nothing is clicked or opened here.)
real=${OMARCHY_SHELL_DIR:-/usr/share/omarchy/shell}
if [ -d "$real/Ui" ] && [ -d "$real/Commons" ]; then
  kill "$shell" 2>/dev/null || true
  wait "$shell" 2>/dev/null || true
  rm -rf "$work/shell" "$work/run/icloud" "$work/log" "$work/calls"
  mkdir -p "$work/shell"
  for part in "$real"/*; do
    [ "$(basename "$part")" = shell.qml ] || ln -s "$part" "$work/shell/$(basename "$part")"
  done
  cp "$here/plugin/shell.qml" "$work/shell/"
  cp -r "$plugin" "$work/shell/plugin"
  uninstall icloud-session icloud-reminders icloud-notes
  start
  shows 15 'none dim | iCloud: not installed'
  for _ in $(seq 100); do
    [ -d "$work/run/icloud" ] && break
    sleep 0.1
  done
  sleep 0.5
  reads 8 "iCloud | NOT INSTALLED | This widget shows what iCloud for Omarchy's apps do. None of them is installed. | How to install"
  kill "$shell" 2>/dev/null || true
  wait "$shell" 2>/dev/null || true
  rm -f "$work/log"
  install icloud-session icloud-reminders icloud-drive icloud-photos icloud-notes icloud-findmy
  answers icloud-session "$(signed_out 'Apple ended the iCloud session')"
  answers icloud-drive "$(drive on "\"$(ago 10)\"" null)"
  answers icloud-photos "$(photos $(($(now) - 7300)))"
  say reminders '{"due":7,"titles":["Call Dana","<img src=x>","<b>Bold</b>","Water the plants","Renew the passport"]}'
  start
  shows 15 'again lit [7] | iCloud: sign in again · 7 reminders'
  sleep 0.5
  ask 'apps'
  reads 8 'iCloud | SIGN IN AGAIN · 7 REMINDERS | Call Dana | <img src=x> | <b>Bold</b> | Water the plants | Renew the passport | and 2 more | Reminders | (red) | iCloud Drive | (red) | Photos | (red) | Notes | (red) | Find My | (red) | Sign in'
  say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
  shows 8 'due lit [7] | iCloud: 7 reminders due today'
  say reminders '{"due":0,"titles":[]}'
  shows 8 'well | iCloud: no reminders due today'
  reads 8 'iCloud | NO REMINDERS DUE TODAY | Reminders | (green) | iCloud Drive | (green) | Photos | (green) | Notes | (green) | Find My | (green)'
  plain
  if grep -E 'Failed to load|is not installed|unavailable|TypeError|ReferenceError|is not a type|Unable to assign|non-existent property' "$work/log"; then
    fail "the widget did not load cleanly on the Omarchy shell at $real"
  fi
  echo "plugin: also passed on the Omarchy shell at $real"
else
  echo "plugin: no Omarchy shell at $real, so only the stand-ins were tried"
fi

echo "plugin: passed"
