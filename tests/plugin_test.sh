#!/usr/bin/env bash
# The bar widget (manifest.json, plugin/) is linted, then run in a Quickshell of its own, with no display, on
# stand-ins for the types it takes from the Omarchy shell (tests/plugin/qs/Ui) and the ones it reads its words and
# sizes through (tests/plugin/qs/Commons). It is handed the status files as icloud-sessiond and Reminders' timer
# write them, and stand-ins for the commands it runs, and every state has to read as it should: in the bar (lit,
# dimmed, the count, the tooltip) and in the card a click drops from it, whose every text, box and picture is read
# back, with what its rows, its boxes and its buttons run.
#
# What it reads is not trusted: a title or a name shaped like markup has to stay the text it is, a long one is
# cut, a list is capped, a number is clamped, an id not written as one is not used, a picture is drawn only from
# Photos' own cache, and nothing read may reach a line a shell reads. The commands it runs by itself are the ones
# that read what the apps keep on this computer, each with the same fixed arguments; what goes to iCloud is a
# reminder's box (done, undone) and a missing preview (thumb), each with an id as one argument; the sign-in is
# only ever started by its button, in a terminal; and without `icloud`, the install page is only ever opened by its
# button, handed to the browser as one argument.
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
  printf 'app.%s\n' reminders calendar drive photos notes findmy
  printf 'fact.%s\n' reminders drive photos notes findmy
  printf 'tick.%s\n' done failed unfailed
  printf 'device.%s\n' online offline battery charging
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
# are to be had, which only a click on "Install iCloud for Omarchy…" hands to the browser, fixed as it is written.
if grep -nE 'XMLHttpRequest|WebSocket|fetch\(|curl|wget' "$plugin"/*.qml "$plugin"/*.sh; then
  fail "the plugin reaches for the network"
fi
urls=$(grep -ohE 'https?://[^" ]+' "$plugin"/*.qml "$plugin"/*.sh | sort -u)
[ "$urls" = "https://github.com/ferdousbhai/icloud-for-omarchy#install" ] || fail "an address that is not the install page: $urls"
grep -qxF '  readonly property string installPage: "https://github.com/ferdousbhai/icloud-for-omarchy#install"' "$plugin/Widget.qml" \
  || fail "the install page is not a fixed address"
# The only programs the widget starts by itself, with these arguments and no others: the ones that read what the
# apps keep here, then the two that go to iCloud, each with one id that the widget has checked.
# What the ones that read print, and the status files, reach the shell through `head`, cut at 64 KiB and a byte
# (capped, capRead).
commands=$(grep -ohE 'command: (root\.(capped|capRead)\()?(\[[^]]*\]|"[^"]*")\)?' "$plugin/Widget.qml" | LC_ALL=C sort)
expected=$(LC_ALL=C sort <<'EOF'
command: root.capped(["icloud", "auth", "--quiet", "status"])
command: root.capped(["icloud", "bar", "--quiet"])
command: ["icloud", "photos", "--quiet", "export", "--thumb", root.thumbing]
command: ["icloud", "reminders", "--quiet", "edit", root.ticking ? root.ticking.id : "", root.ticking && root.ticking.back ? "--undone" : "--done"]
command: root.capRead("reminders.json")
command: root.capRead("session.json")
command: root.capRead("widget-thumbs.json")
EOF
)
[ "$commands" = "$expected" ] || fail "the widget runs something else: $commands"
# capped runs its fixed arguments with what they print cut by head; capRead reads one status file the same way.
grep -qxF '  function capped(args) { return ["sh", "-c", '"'"'cap=$1; shift; "$@" | head -c "$cap"'"'"', "sh", root.answerCap].concat(args) }' "$plugin/Widget.qml" \
  || fail "capped is not the one that cuts what a command prints"
grep -qxF '  function capRead(name) { return ["sh", "-c", '"'"'exec head -c "$1" -- "$2" 2>/dev/null'"'"', "sh", root.answerCap, root.folder + "/" + name] }' "$plugin/Widget.qml" \
  || fail "capRead is not the one that reads a file through head"
grep -qxF '  readonly property string answerCap: String(root.answerLength + 1)' "$plugin/Widget.qml" \
  || fail "head does not stop a byte past the most read"
# No command is set anywhere else, and the programs started with no shell between are open.sh, with an app's fixed
# word and one id, and the browser, with the install page.
if grep -nE '\.command *=|\.exec\(' "$plugin"/*.qml; then
  fail "a command that is not written where the list above reads it"
fi
detached=$(grep -ohE '(execDetached|launch)\(.*' "$plugin"/*.qml | LC_ALL=C sort)
[ "$detached" = 'execDetached(argv)
launch(["bash", here + "/open.sh", key, id])
launch(["xdg-open", root.installPage])
launch(argv) {' ] || fail "the widget starts something else: $detached"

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
for stub in omarchy-launch-or-focus uwsm-app xdg-open setsid icloud; do
  printf '#!/bin/sh\necho "%s $*"\n' "$stub" >"$work/stubs/$stub"
  chmod +x "$work/stubs/$stub"
done
# One that says each argument apart, to tell one id from two words.
printf '#!/bin/sh\nprintf "uwsm-app"; for a in "$@"; do printf " <%%s>" "$a"; done; echo\n' >"$work/stubs/uwsm-app"
opens() { # path home expected-output arguments...
  local path=$1 home=$2 expected=$3 got
  shift 3
  got=$(HOME="$home" PATH="$path" /bin/bash "$plugin/open.sh" "$@" 2>&1) || true
  [ "$got" = "$expected" ] || fail "open.sh $* gives '$got', expected '$expected'"
}
mkdir -p "$work/bare" "$work/none" "$work/home/iCloud Drive"
for tool in setsid icloud xdg-open; do ln -s "$work/stubs/$tool" "$work/bare/$tool"; done
ln -s "$work/stubs/setsid" "$work/none/setsid"
for app in reminders calendar photos notes findmy; do
  opens "$work/stubs" "$work/home" "omarchy-launch-or-focus icloud-$app uwsm-app -- icloud $app open" "$app"
done
# With an id: the app's own `open ID`, the id one argument whatever is in it, for an id written as that app's are.
opens "$work/stubs" "$work/home" 'uwsm-app <--> <icloud> <reminders> <open> <1F2E3D4C-0000-4000-8000-000000000000>' reminders 1F2E3D4C-0000-4000-8000-000000000000
opens "$work/stubs" "$work/home" 'uwsm-app <--> <icloud> <findmy> <open> <aVBo+/x_y~z.w:v-u==>' findmy 'aVBo+/x_y~z.w:v-u=='
opens "$work/stubs" "$work/home" 'uwsm-app <--> <icloud> <photos> <open> <AB12-CD34>' photos AB12-CD34
tricky="Notes/It's \$(touch $work/pwned) \`touch $work/pwned\`; touch $work/pwned.md"
opens "$work/stubs" "$work/home" "uwsm-app <--> <icloud> <notes> <open> <$tricky>" notes "$tricky"
opens "$work/bare" "$work/home" 'setsid icloud notes open Notes/Groceries.md' notes Notes/Groceries.md
# What is not written as an id of that app's opens nothing: no option, no second line, no step up or hidden, no
# other characters, nothing empty and nothing beyond one id.
refused() { # app id...
  local app=$1
  shift
  opens "$work/stubs" "$work/home" "open.sh: that is no id of icloud $app's" "$app" "$@"
}
for id in '' '-REM' '--help' 'two words' 'REM;x' "REM'x" 'Reminder/REM' "$(printf 'x%.0s' $(seq 65))"; do refused reminders "$id"; done
for id in '' '-x' 'two words' 'a;b' 'a$b' "$(printf 'x%.0s' $(seq 257))"; do refused findmy "$id"; done
for id in '' '-x' 'two words' 'a;b' "$(printf 'x%.0s' $(seq 129))"; do refused photos "$id"; done
for id in '' '.md' '-x.md' 'Notes/x' 'Notes/x.txt' '../x.md' 'Notes/../x.md' 'Notes/.git/x.md' '.hidden.md' '/x.md' 'Notes//x.md' 'Notes/x.md/' "$(printf 'a\nb.md')" "$(printf 'x%.0s' $(seq 1030)).md"; do
  refused notes "$id"
done
# The card names no event, so Calendar takes none.
refused calendar home/dentist
opens "$work/stubs" "$work/home" 'open.sh: one id, not 2' reminders REM-1 REM-2
# Without Omarchy's launcher: the app's own command.
opens "$work/bare" "$work/home" 'setsid icloud notes open' notes
opens "$work/none" "$work/home" 'open.sh: icloud is not installed' photos
opens "$work/stubs" "$work/home" "xdg-open $work/home/iCloud Drive" drive
opens "$work/stubs" "$work/off" "open.sh: no $work/off/iCloud Drive yet; turn the sync on with: icloud drive start" drive
# Any other word is refused, and none is run.
opens "$work/stubs" "$work/home" "open.sh: reminders, calendar, drive, photos, notes or findmy, not 'x; touch $work/pwned'" "x; touch $work/pwned"
opens "$work/stubs" "$work/home" "open.sh: reminders, calendar, drive, photos, notes or findmy, not ''"
[ ! -e "$work/pwned" ] || fail "open.sh ran its argument"

# "Sign in" (plugin/signin.sh) runs the apps' own sign-in command and nothing else: never the real one here.
mv "$work/stubs/icloud" "$work/stubs/icloud.open"
printf '#!/bin/sh\necho "icloud $*" >>"%s/signin-calls"\nexit "$(cat "%s/signin-exit")"\n' "$work" "$work" >"$work/stubs/icloud"
chmod +x "$work/stubs/icloud"
echo 0 >"$work/signin-exit"
PATH="$work/stubs:$work/sys:/usr/bin" /bin/bash "$plugin/signin.sh" >"$work/signin-out" || fail "signin.sh failed on a sign-in that worked"
echo 1 >"$work/signin-exit"
if PATH="$work/stubs:$work/sys:/usr/bin" /bin/bash "$plugin/signin.sh" >>"$work/signin-out"; then
  fail "signin.sh passed a sign-in that failed"
fi
[ "$(cat "$work/signin-calls")" = 'icloud auth sign-in
icloud auth sign-in' ] || fail "signin.sh ran: $(cat "$work/signin-calls")"
grep -q 'Not signed in' "$work/signin-out" || fail "signin.sh did not say the sign-in failed"
if PATH="$work/off" /bin/bash "$plugin/signin.sh" >"$work/signin-out"; then
  fail "signin.sh passed with no icloud"
fi
grep -q 'icloud is not installed' "$work/signin-out" || fail "signin.sh did not say what is missing"
mv "$work/stubs/icloud.open" "$work/stubs/icloud"

# The widget asks which apps are installed by the commands on the path (`icloud`, each window's) and iCloud Drive's
# service: the path it runs with here holds what it needs for that and, in bin, only the stand-ins the test puts
# there. The stand-in for `icloud` says what the test left for it in said/, and notes how it was called.
# open.sh runs there too, for an item the card opens: with bash and setsid, and no Omarchy launcher.
for tool in sh mkdir cat head bash setsid jq; do ln -s "$(command -v "$tool")" "$work/sys/$tool"; done
# The one stand-in for `icloud` answers `<app> --quiet status` with said/icloud-<app> (`auth`: said/icloud),
# `list --limit N` with said/icloud-<app>.list and `list --cached` with said/icloud-<app>.devices (a status, while
# said/icloud-<app>.endless is there, with a line said over and over that never ends), and fails an
# `edit` while said/icloud-<app>.fails is there. An app is there as its package leaves it: its window's command
# (an empty stand-in), or for iCloud Drive its service (a stand-in for systemctl that knows it), and `icloud`,
# which every app's package brings.
icloud_stand_in() {
  {
    printf '#!/bin/sh\necho "icloud $*" >>"%s/calls"\n' "$work"
    printf 'part() { [ -s "$1" ] && jq -c . "$1" 2>/dev/null || echo null; }\n'
    printf 'if [ "$1" = "bar" ] && [ "$2" = "--quiet" ]; then\n'
    printf '  [ ! -e "%s/said/icloud-bar.endless" ] || exec %s %s/endless\n' "$work" "$(command -v yes)" "$work"
    printf '  if [ -e "%s/said/icloud-bar.raw" ]; then cat "%s/said/icloud-bar.raw"; exit 0; fi\n' "$work" "$work"
    printf '  printf '\''{"drive":%%s,"photos":%%s,"recent_photos":%%s,"notes":%%s,"recent_notes":%%s,"findmy":%%s}\\n'\'' \\\n'
    printf '    "$(part "%s/said/icloud-drive")" "$(part "%s/said/icloud-photos")" "$(part "%s/said/icloud-photos.list")" \\\n' "$work" "$work" "$work"
    printf '    "$(part "%s/said/icloud-notes")" "$(part "%s/said/icloud-notes.list")" "$(part "%s/said/icloud-findmy.devices")"\n' "$work" "$work" "$work"
    printf '  exit 0\nfi\n'
    printf 'case $1 in auth) said=icloud ;; *) said=icloud-$1 ;; esac\nshift\n'
    printf 'case "$*" in\n'
    printf '  "--quiet status") [ ! -e "%s/said/$said.endless" ] || exec %s %s/endless; cat "%s/said/$said" 2>/dev/null ;;\n' "$work" "$(command -v yes)" "$work" "$work"
    printf '  "--quiet edit "*) [ ! -e "%s/said/$said.fails" ] || exit 1 ;;\n' "$work"
    printf 'esac\nexit 0\n'
  } >"$work/bin/.icloud"
  chmod +x "$work/bin/.icloud"
  # Moved over the one there, which the widget may be starting: a program being started cannot be written (ETXTBSY).
  mv "$work/bin/.icloud" "$work/bin/icloud"
}
install() { # icloud | icloud-<app>...
  local tool
  for tool in "$@"; do
    icloud_stand_in
    case $tool in
      icloud) ;;
      icloud-drive) printf '#!/bin/sh\n[ "$*" = "--user cat icloud-drive.service" ]\n' >"$work/bin/.systemctl" \
        && chmod +x "$work/bin/.systemctl" && mv "$work/bin/.systemctl" "$work/bin/systemctl" ;;
      *) printf '#!/bin/sh\n' >"$work/bin/$tool-app" && chmod +x "$work/bin/$tool-app" ;;
    esac
  done
}
uninstall() { # icloud | icloud-<app>...
  local tool
  for tool in "$@"; do
    case $tool in
      icloud) rm -f "$work/bin/icloud" ;;
      icloud-drive) rm -f "$work/bin/systemctl" ;;
      *) rm -f "$work/bin/$tool-app" ;;
    esac
  done
}
answers() { printf '%s' "$2" >"$work/said/$1"; } # icloud|icloud-<app>[.list|.devices] what-it-prints
# The browser, which the install page is handed to: it notes each argument apart, to tell one address from two words.
printf '#!/bin/sh\n{ printf "xdg-open"; for a in "$@"; do printf " <%%s>" "$a"; done; echo; } >>"%s/opened"\n' "$work" \
  >"$work/bin/xdg-open"
chmod +x "$work/bin/xdg-open"
# What the browser was handed has to become this within the seconds given.
opened() { # seconds expected
  for _ in $(seq $(($1 * 50))); do
    [ "$(cat "$work/opened" 2>/dev/null)" = "$2" ] && return
    sleep 0.02
  done
  fail "the browser was handed '$(cat "$work/opened" 2>/dev/null)', expected '$2'"
}
called() { grep -c "^$1 " "$work/calls" 2>/dev/null || true; }
# A program the widget started with no shell between has to have been called so, within the seconds given.
calls() { # seconds line
  for _ in $(seq $(($1 * 50))); do
    grep -qxF -- "$2" "$work/calls" 2>/dev/null && return
    sleep 0.02
  done
  echo "plugin: nothing called '$2'; the calls were:" >&2
  cat "$work/calls" >&2
  cat "$work/log" >&2
  exit 1
}

# A Quickshell built with GTK (Omarchy's, from 0.3.2.r7) exits where GTK finds no display, offscreen or not: it
# gets a broadway display of its own, which nothing shows. Pick a display number per PID so concurrent runs do not
# collide on the same TCP port.
gdk=()
if command -v broadwayd >/dev/null; then
  bdisp=$(( 100 + ($$ % 4000) ))
  XDG_RUNTIME_DIR="$work/run" broadwayd ":$bdisp" >/dev/null 2>&1 &
  broadway=$!
  gdk=(GDK_BACKEND=broadway "BROADWAY_DISPLAY=:$bdisp")
fi
start() { # extra environment...
  rm -f "$work/run/icloud-test"
  : >"$work/log"
  env -u WAYLAND_DISPLAY -u DISPLAY HOME="$work/home" XDG_RUNTIME_DIR="$work/run" XDG_CACHE_HOME="$work/home/cache" \
    XDG_CONFIG_HOME="$work/home/config" XDG_STATE_HOME="$work/home/state" XDG_DATA_HOME="$work/home/data" \
    PATH="$work/bin:$work/sys" ICLOUD_TEST_RECEIPT_MS=1600 "$@" \
    "${gdk[@]}" QT_QPA_PLATFORM=offscreen "$qs" --no-color --log-rules 'quickshell.io.fileview.debug=true' \
    -p "$work/shell" >"$work/log" 2>&1 &
  shell=$!
}
start ICLOUD_TEST_BAR=1

now() { date +%s; }
# FileView reads only the test shell's own file (tests/plugin/shell.qml), which shows that its reads are logged:
# the widget's status files it watches and writes, and `head` reads them.
read_by_head() {
  grep -q 'Reader started for .*/icloud-test"' "$work/log" || fail "FileView's reads are not in the log"
  if grep -E '(Reader started|Starting async load) for .*/icloud/[^/]*"' "$work/log"; then
    fail "FileView read a status file whole"
  fi
}
# A status file as its writer leaves it: whole beside the file, then moved over it.
say() { # session|reminders fields-json [age-in-seconds]
  mkdir -p "$work/run/icloud"
  jq -c --argjson at $(($(now) - ${3:-0})) '. + {at: $at}' <<<"$2" >"$work/run/icloud/.$1.part"
  mv "$work/run/icloud/.$1.part" "$work/run/icloud/$1.json"
}
# What the widget last said has to become `standing | tooltip` within the seconds given.
last() { # what seconds expected
  local got=
  for _ in $(seq $(($2 * 50))); do
    [ -f "$work/log" ] && got=$(sed -n "s/.*$1: //p" "$work/log" | tail -n 1)
    [ "$got" = "$3" ] && return
    kill -0 "$shell" 2>/dev/null || break
    sleep 0.02
  done
  echo "plugin: expected $1 '$3', the widget says '$got'" >&2
  cat "$work/log" >&2
  exit 1
}
shows() { last standing "$1" "$2"; }
reads() { last card "$1" "$2"; }
ran() { last ran "$1" "$2"; }
# Asks the shell the widget runs in to do something (tests/plugin/shell.qml),
# waiting for its ack so rapid asks are never lost or executed twice.
asks=0
ask() {
  asks=$((asks + 1))
  printf '%s:%s\n' "$asks" "$1" >"$work/run/icloud-test.part"
  mv "$work/run/icloud-test.part" "$work/run/icloud-test"
  last ack 10 "$asks"
}
# Opens the card as a click on the widget does: it looks again for the installed apps and asks how they stand.
open_card() {
  ask "reopen"
}
# A text the card would read as markup fails, whenever it was shown.
plain() {
  if grep -n 'RICH(' "$work/log"; then
    fail "the card reads a title as markup"
  fi
}
there=$work/shell/plugin
# The bar and the card without `icloud`.
missing="none dim | iCloud for Omarchy isn't installed"
offered="iCloud | iCloud for Omarchy isn't installed | Install iCloud for Omarchy…"
signin="omarchy-launch-floating-terminal-with-presentation 'bash '\\''$there/signin.sh'\\'''"

# ---- nothing is installed ------------------------------------------------------------------------------------
shows 10 "$missing"
for _ in $(seq 500); do
  [ -d "$work/run/icloud" ] && break
  sleep 0.02
done
[ -d "$work/run/icloud" ] || fail "the widget did not make the folder it watches"
[ "$(stat -c %a "$work/run/icloud")" = 700 ] || fail "the folder the widget made is not the owner's alone"
# so that the watches are set before the first file, as they are long before a daemon's
sleep 0.15
reads 5 "$offered"
# Its button hands the browser the install page, as one argument, with no shell or terminal between.
ask 'click Install iCloud for Omarchy…'
opened 5 'xdg-open <https://github.com/ferdousbhai/icloud-for-omarchy#install>'
! grep 'ran: ' "$work/log" || fail "the install page went through a line a shell reads"
[ ! -e "$work/calls" ] || fail "the widget ran something with nothing installed: $(cat "$work/calls")"

# ---- the sign-in, as the status command tells it (a daemon that writes no file, or none yet) -----------------
in_a_month=$(($(now) + 30 * 86400))
signed_in="{\"signed_in\":true,\"apple_id\":\"alex@example.com\",\"full_name\":\"Alex Example\",\"dsid\":\"1000\",\"expires_at\":$in_a_month,\"signing_in\":false,\"find_my_authorized\":false,\"find_my_password_stored\":false,\"sign_out_reason\":null}"
signed_out() { jq -c --arg why "$1" '.signed_in = false | .apple_id = null | .expires_at = null | .sign_out_reason = (if $why == "" then null else $why end)' <<<"$signed_in"; }
install icloud icloud-notes
# Notes as its status has it: a vault that is set up, with its sync engine, and nothing to settle.
notes() { # cloned [conflicts-json]
  jq -cn --argjson cloned "$1" --argjson conflict "${2:-[]}" \
    '{vault: "/home/alex/<b>Notes</b>", cloned: $cloned, left_icloud: false, sync_tool: true, signed_in: true, apple_id: "alex@example.com", notes: 97, folders: 11, flagged: (if ($conflict | length) > 0 then {conflict: $conflict} else {} end)}'
}
answers icloud-notes "$(notes true)"
answers icloud "$signed_in"
open_card
shows 5 'well | iCloud: signed in'
# In step, Notes says how many notes it holds, beside its dot.
reads 5 'iCloud | SIGNED IN | Notes | (green) | 97 notes'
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
# A sync problem shows a red dot and when it last synced cleanly; the error message (which may name a note) is never shown.
answers icloud-notes "$(notes true | jq -c --arg last "$(date -u -d "@$(($(now) - 120))" +%Y-%m-%dT%H:%M:%SZ)" '.last_sync = $last | .problem = {code: "push_rejected", message: "<b>Secret.md</b>: server rejected"}')"
open_card
reads 5 'iCloud | SIGNED IN | Notes | (red) | a problem | last synced 2 minutes ago'
# Offline or waiting for sign-in shows yellow, with when it last synced cleanly.
answers icloud-notes "$(notes true | jq -c --arg last "$(date -u -d "@$(($(now) - 200000))" +%Y-%m-%dT%H:%M:%SZ)" '.last_sync = $last | .problem = {code: "offline", message: "no network"}')"
open_card
reads 5 'iCloud | SIGNED IN | Notes | (yellow) | offline | last synced 2 days ago'
answers icloud-notes "$(notes true | jq -c --arg last "$(date -u -d "@$(($(now) - 3700))" +%Y-%m-%dT%H:%M:%SZ)" '.last_sync = $last | .problem = {code: "sign_in_required", message: "sign in"}')"
open_card
reads 5 'iCloud | SIGNED IN | Notes | (yellow) | waiting for sign-in | last synced 1 hour ago'
answers icloud-notes ''
open_card
reads 5 'iCloud | SIGNED IN | Notes | (red) | a problem'
answers icloud-notes "$(notes true | jq -c '.left_icloud = true')"
open_card
reads 5 'iCloud | SIGNED IN'
answers icloud-notes "$(notes true)"
open_card
reads 5 'iCloud | SIGNED IN | Notes | (green) | 97 notes'
# Nobody has signed in yet: quiet, with the way to.
answers icloud "$(signed_out '')"
open_card
shows 5 'out dim | iCloud: not signed in'
reads 5 'iCloud | NOT SIGNED IN | Notes | (yellow) | Sign in'
ask 'click Sign in'
ran 5 "$signin"
# Signed out because the owner asked: as quiet as before anyone signed in.
answers icloud "$(signed_out 'Signed out of iCloud')"
open_card
ask 'click Notes'
ran 5 "bash '$there/open.sh' notes"
shows 5 'out dim | iCloud: not signed in'
# Apple ended the session: that is the one to make again, and it lights the bar. The reason, which is the
# daemon's to word, is not shown.
answers icloud "$(signed_out 'Apple ended the iCloud session (<b>it expired</b>)')"
open_card
shows 5 'again lit | iCloud: sign in again'
reads 5 'iCloud | SIGN IN AGAIN | Notes | (red) | Sign in'
ask 'click Sign in'
ran 5 "$signin"
# A sign-in that has run out reads the same, whatever else the answer says.
answers icloud "$(jq -c --argjson then $(($(now) - 60)) '.expires_at = $then' <<<"$signed_in")"
open_card
ask 'click Notes'
ran 5 "bash '$there/open.sh' notes"
shows 5 'again lit | iCloud: sign in again'
reads 5 'iCloud | SIGN IN AGAIN | Notes | (red) | Sign in'
# The window is open while signed out: apps stay held (yellow), and Sign in stays hidden.
answers icloud "$(jq -c '.signing_in = true' <<<"$(signed_out '')")"
open_card
reads 5 'iCloud | SIGNING IN | Notes | (yellow)'
# The window is open while already signed in (e.g. Find My password re-auth): apps stay green.
answers icloud "$(jq -c '.signing_in = true' <<<"$signed_in")"
open_card
reads 5 'iCloud | SIGNING IN | Notes | (green) | 97 notes'
# No answer (the daemon cannot be reached), or one that is no status: unknown, quiet, and nothing to click that
# would not help.
for answer in '' 'half a li' '[1,2]' '{"signed_in":"<b>yes</b>"}' "{\"signed_in\":true,\"pad\":\"$(head -c 70000 /dev/zero | tr '\0' x)\"}"; do
  answers icloud "$signed_in"
  open_card
  shows 5 'well | iCloud: signed in'
  answers icloud "$answer"
  open_card
  shows 5 'unknown dim | iCloud: sign-in unknown'
  reads 5 'iCloud | SIGN-IN UNKNOWN | Notes | (green) | 97 notes'
done
# An answer that never ends is read no further than one too long, and what printed it is stopped with it.
answers icloud "$signed_in"
open_card
shows 5 'well | iCloud: signed in'
touch "$work/said/icloud.endless"
open_card
shows 5 'unknown dim | iCloud: sign-in unknown'
rm "$work/said/icloud.endless"
endless="$(command -v yes) $work/endless"
for _ in $(seq 250); do
  pgrep -fx "$endless" >/dev/null || break
  sleep 0.02
done
! pgrep -fx "$endless" >/dev/null || fail "an answer that never ends is still being printed"

# ---- the sign-in, as icloud-sessiond writes it ----------------------------------------------------------------
# The file is followed as it changes, within seconds and with nothing asked.
asked=$(called "icloud auth")
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
shows 5 'well | iCloud: signed in'
say session '{"signed_in":false,"signing_in":false,"expires_at":0,"signed_out":true}'
shows 5 'again lit | iCloud: sign in again'
say session '{"signed_in":false,"signing_in":false,"expires_at":0,"signed_out":false}'
shows 5 'out dim | iCloud: not signed in'
say session '{"signed_in":false,"signing_in":true,"expires_at":0,"signed_out":false}'
shows 5 'well | iCloud: signing in'
# Entering the 3-day warning window: lights the bar and offers Sign in while keeping apps green.
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$(($(now) + 3 * 86400 + 3)),\"signed_out\":false}"
shows 5 'well | iCloud: signed in'
shows 8 'soon lit | iCloud: sign-in expires in 3 days'
open_card
reads 5 'iCloud | SIGN-IN EXPIRES IN 3 DAYS | Notes | (green) | 97 notes | Sign in'
# One that runs out in three seconds: warns at once, then flips to sign in again with nothing written.
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$(($(now) + 3)),\"signed_out\":false}"
shows 5 'soon lit | iCloud: sign-in expires in 1 day'
shows 8 'again lit | iCloud: sign in again'
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
shows 5 'well | iCloud: signed in'
# While the file tells of the sign-in, opening the card asks nothing of the session.
answers icloud "$(signed_out '')"
open_card
ask 'click Notes'
ran 5 "bash '$there/open.sh' notes"
shows 5 'well | iCloud: signed in'
[ "$(called "icloud auth")" = "$asked" ] || fail "the widget asked for the sign-in although its file was there"
# A file that is no status says nothing: the daemon is asked instead.
printf 'half a li' >"$work/run/icloud/session.json"
shows 5 'out dim | iCloud: not signed in'
[ "$(called "icloud auth")" -gt "$asked" ] || fail "the widget did not ask for the sign-in when its file no longer read"
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
shows 5 'well | iCloud: signed in'
# Nor does one too long to be a status, of which no more than an answer is read: 2 MiB of it here.
asked=$(called "icloud auth")
{
  printf '{"signed_in":true,"signing_in":false,"expires_at":%s,"signed_out":false,"pad":"' "$in_a_month"
  head -c 2097152 /dev/zero | tr '\0' x
  printf '"}'
} >"$work/run/icloud/.session.part"
mv "$work/run/icloud/.session.part" "$work/run/icloud/session.json"
shows 5 'out dim | iCloud: not signed in'
[ "$(called "icloud auth")" -gt "$asked" ] || fail "the widget did not ask for the sign-in when its file was too long"
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
shows 5 'well | iCloud: signed in'

# ---- Reminders, as its timer writes each minute ----------------------------------------------------------------
# A file without the app is not shown.
say reminders '{"due":2,"titles":["Call Dana","Water the plants"]}'
sleep 0.4
shows 5 'well | iCloud: signed in'
install icloud-reminders
open_card
shows 5 'due lit [2] | iCloud: 2 reminders due today'
reads 5 'iCloud | 2 REMINDERS DUE TODAY | Call Dana | Water the plants | Reminders | (green) | Notes | (green) | 97 notes'
# A click on a title opens Reminders, and no title is part of what runs.
ask 'click Water the plants'
ran 5 "bash '$there/open.sh' reminders"
# Nothing due reads as that, not as nothing known.
say reminders '{"due":0,"titles":[]}'
shows 5 'well | iCloud: no reminders due today'
reads 5 'iCloud | NO REMINDERS DUE TODAY | Reminders | (green) | Notes | (green) | 97 notes'
say reminders '{"due":1,"titles":["Renew the passport"]}'
shows 5 'due lit [1] | iCloud: 1 reminder due today'
# More than the card names: the first five, and how many more.
say reminders "$(jq -cn '{due: 12, titles: [range(1;9) | "Errand \(.)"]}')"
shows 5 'due lit [12] | iCloud: 12 reminders due today'
reads 5 'iCloud | 12 REMINDERS DUE TODAY | Errand 1 | Errand 2 | Errand 3 | Errand 4 | Errand 5 | and 7 more | Reminders | (green) | Notes | (green) | 97 notes'
# A count alone, from a file that names none.
say reminders '{"due":3}'
reads 5 'iCloud | 3 REMINDERS DUE TODAY | Reminders | (green) | Notes | (green) | 97 notes'
# A title is anything that was typed: markup stays the text it is, a quote ends nothing, a long one is cut, one
# of several lines is one line, and what is no title is passed over. Clicking one runs what any other does.
long=$(printf 'x%.0s' $(seq 300))
say reminders "$(jq -cn --arg long "$long" --arg quote "'; touch $work/pwned; '" \
  '{due: 4, titles: ["<b>Bold</b> <img src=\"file:///etc/passwd\">", null, 7, {name: "x"}, "", $quote, $long, "two\nlines"]}')"
reads 5 "iCloud | 4 REMINDERS DUE TODAY | <b>Bold</b> <img src=\"file:///etc/passwd\"> | '; touch $work/pwned; ' | ${long:0:80} | two lines | Reminders | (green) | Notes | (green) | 97 notes"
ask "click '; touch $work/pwned; '"
ran 5 "bash '$there/open.sh' reminders"
ask 'click <b>Bold</b> <img src="file:///etc/passwd">'
ran 5 "bash '$there/open.sh' reminders"
plain
# A count that is no count is none, and one beyond belief is capped.
say reminders '{"due":"<b>9</b>","titles":["Call Dana"]}'
shows 5 'well | iCloud: no reminders due today'
say reminders '{"due":-4,"titles":"Call Dana"}'
reads 5 'iCloud | NO REMINDERS DUE TODAY | Reminders | (green) | Notes | (green) | 97 notes'
say reminders '{"due":123456789012,"titles":["Call Dana"]}'
shows 5 'due lit [9999] | iCloud: 9999 reminders due today'
reads 5 'iCloud | 9999 REMINDERS DUE TODAY | Call Dana | and 9998 more | Reminders | (green) | Notes | (green) | 97 notes'
# The sign-in comes first, and the reminders still count.
say reminders '{"due":2,"titles":["Call Dana","Water the plants"]}'
say session '{"signed_in":false,"signing_in":false,"expires_at":0,"signed_out":true}'
shows 5 'again lit [2] | iCloud: sign in again · 2 reminders'
reads 5 'iCloud | SIGN IN AGAIN · 2 REMINDERS | Call Dana | Water the plants | Reminders | (red) | Notes | (red) | Sign in'
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$(($(now) + 2 * 86400 - 60)),\"signed_out\":false}"
shows 5 'soon lit [2] | iCloud: sign-in expires in 2 days · 2 reminders'
reads 5 'iCloud | SIGN-IN EXPIRES IN 2 DAYS · 2 REMINDERS | Call Dana | Water the plants | Reminders | (green) | Notes | (green) | 97 notes | Sign in'
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
shows 5 'due lit [2] | iCloud: 2 reminders due today'
# A timer that stopped: its last line is two seconds from old, and nothing more is written. The reminders are
# then not known, which is not the same as none due.
say reminders '{"due":2,"titles":["Call Dana","Water the plants"]}' 298
shows 5 'due lit [2] | iCloud: 2 reminders due today'
shows 6 'well | iCloud: signed in'
reads 5 'iCloud | SIGNED IN | Reminders | (red) | not running | Notes | (green) | 97 notes'
# One that comes back is believed at once, and a line that is no JSON reads as no line.
say reminders '{"due":1,"titles":["Call Dana"]}'
shows 5 'due lit [1] | iCloud: 1 reminder due today'
printf 'half a li' >"$work/run/icloud/reminders.json"
shows 5 'well | iCloud: signed in'
say reminders '{"due":0,"titles":[]}'
shows 5 'well | iCloud: no reminders due today'

# ---- a due reminder with its id: opened, completed, and that taken back ---------------------------------------
# The file as Reminders writes it now: each due reminder's id beside its title, and how many are open at all,
# which the row says beside its dot. Each has a box.
say reminders '{"due":2,"open":12,"items":[{"id":"REM-1","title":"Call Dana"},{"id":"REM-2","title":"Water the plants"}]}'
shows 5 'due lit [2] | iCloud: 2 reminders due today'
reads 5 'iCloud | 2 REMINDERS DUE TODAY | Call Dana | [ ] | Water the plants | [ ] | Reminders | (green) | 12 open | Notes | (green) | 97 notes'
# A click on the title opens that reminder: the app's own `open ID`, started with no shell between.
ask 'click Water the plants'
calls 5 'icloud reminders open REM-2'
open_card
# The box completes it: off the card and out of the bar's count at once, with one command and the way back.
ask 'tick Call Dana'
calls 5 'icloud reminders --quiet edit REM-1 --done'
shows 5 'due lit [1] | iCloud: 1 reminder due today'
reads 5 'iCloud | 1 REMINDER DUE TODAY | Water the plants | [ ] | Done: Call Dana | Undo | Reminders | (green) | 11 open | Notes | (green) | 97 notes'
# The command leaves the file without it; the line goes after a few seconds, and nothing comes back.
say reminders '{"due":1,"open":11,"items":[{"id":"REM-2","title":"Water the plants"}]}'
reads 9 'iCloud | 1 REMINDER DUE TODAY | Water the plants | [ ] | Reminders | (green) | 11 open | Notes | (green) | 97 notes'
[ "$(called "icloud reminders")" = 2 ] || fail "the widget ran Reminders more than asked: $(grep '^icloud reminders ' "$work/calls")"
# The last one: the section stays for its line, and Undo reopens it by the same id.
ask 'tick Water the plants'
calls 5 'icloud reminders --quiet edit REM-2 --done'
shows 5 'well | iCloud: no reminders due today'
reads 5 'iCloud | NO REMINDERS DUE TODAY | Done: Water the plants | Undo | Reminders | (green) | 10 open | Notes | (green) | 97 notes'
say reminders '{"due":0,"open":10,"items":[]}'
ask 'click Undo'
calls 5 'icloud reminders --quiet edit REM-2 --undone'
say reminders '{"due":1,"open":11,"items":[{"id":"REM-2","title":"Water the plants"}]}'
shows 5 'due lit [1] | iCloud: 1 reminder due today'
reads 5 'iCloud | 1 REMINDER DUE TODAY | Water the plants | [ ] | Reminders | (green) | 11 open | Notes | (green) | 97 notes'
# A command that fails: the row is back, and the card says so until the line goes.
: >"$work/said/icloud-reminders.fails"
ask 'tick Water the plants'
reads 5 'iCloud | 1 REMINDER DUE TODAY | Water the plants | [ ] | Not completed, try again: Water the plants | Reminders | (green) | 11 open | Notes | (green) | 97 notes'
reads 9 'iCloud | 1 REMINDER DUE TODAY | Water the plants | [ ] | Reminders | (green) | 11 open | Notes | (green) | 97 notes'
# An undo that fails: the reminder is still completed, and that is said.
rm "$work/said/icloud-reminders.fails"
ask 'tick Water the plants'
reads 5 'iCloud | NO REMINDERS DUE TODAY | Done: Water the plants | Undo | Reminders | (green) | 10 open | Notes | (green) | 97 notes'
say reminders '{"due":0,"open":10,"items":[]}'
: >"$work/said/icloud-reminders.fails"
ask 'click Undo'
reads 5 'iCloud | NO REMINDERS DUE TODAY | Still completed, could not undo: Water the plants | Reminders | (green) | 10 open | Notes | (green) | 97 notes'
reads 9 'iCloud | NO REMINDERS DUE TODAY | Reminders | (green) | 10 open | Notes | (green) | 97 notes'
rm "$work/said/icloud-reminders.fails"
# Two boxes one after the other, the second before the first one's line has gone. What each took off the card
# is off until the file says otherwise, and no longer: a file that leaves both out, then one that names the
# first again (reopened on a phone), shows it, with its box, and counts it.
say reminders '{"due":2,"open":12,"items":[{"id":"REM-1","title":"Call Dana"},{"id":"REM-2","title":"Water the plants"}]}'
reads 5 'iCloud | 2 REMINDERS DUE TODAY | Call Dana | [ ] | Water the plants | [ ] | Reminders | (green) | 12 open | Notes | (green) | 97 notes'
ask 'tick Call Dana'
reads 5 'iCloud | 1 REMINDER DUE TODAY | Water the plants | [ ] | Done: Call Dana | Undo | Reminders | (green) | 11 open | Notes | (green) | 97 notes'
ask 'tick Water the plants'
calls 5 'icloud reminders --quiet edit REM-2 --done'
reads 5 'iCloud | NO REMINDERS DUE TODAY | Done: Water the plants | Undo | Reminders | (green) | 10 open | Notes | (green) | 97 notes'
say reminders '{"due":0,"open":10,"items":[]}'
say reminders '{"due":1,"open":11,"items":[{"id":"REM-1","title":"Call Dana"}]}'
shows 3 'due lit [1] | iCloud: 1 reminder due today'
reads 3 'iCloud | 1 REMINDER DUE TODAY | Call Dana | [ ] | Done: Water the plants | Undo | Reminders | (green) | 11 open | Notes | (green) | 97 notes'
reads 9 'iCloud | 1 REMINDER DUE TODAY | Call Dana | [ ] | Reminders | (green) | 11 open | Notes | (green) | 97 notes'
# And a file written after the boxes that names both still (neither write reached iCloud's list) is believed at
# once: both rows are back and counted, and no line says one of them is done.
say reminders '{"due":2,"open":12,"items":[{"id":"REM-1","title":"Call Dana"},{"id":"REM-2","title":"Water the plants"}]}'
reads 5 'iCloud | 2 REMINDERS DUE TODAY | Call Dana | [ ] | Water the plants | [ ] | Reminders | (green) | 12 open | Notes | (green) | 97 notes'
ask 'tick Call Dana'
reads 5 'iCloud | 1 REMINDER DUE TODAY | Water the plants | [ ] | Done: Call Dana | Undo | Reminders | (green) | 11 open | Notes | (green) | 97 notes'
ask 'tick Water the plants'
calls 5 'icloud reminders --quiet edit REM-2 --done'
reads 5 'iCloud | NO REMINDERS DUE TODAY | Done: Water the plants | Undo | Reminders | (green) | 10 open | Notes | (green) | 97 notes'
sleep 1.1
say reminders '{"due":2,"open":12,"items":[{"id":"REM-1","title":"Call Dana"},{"id":"REM-2","title":"Water the plants"}]}'
shows 3 'due lit [2] | iCloud: 2 reminders due today'
reads 3 'iCloud | 2 REMINDERS DUE TODAY | Call Dana | [ ] | Water the plants | [ ] | Reminders | (green) | 12 open | Notes | (green) | 97 notes'
say reminders '{"due":0,"open":10,"items":[]}'
reads 5 'iCloud | NO REMINDERS DUE TODAY | Reminders | (green) | 10 open | Notes | (green) | 97 notes'
# An id is anything a file holds: one not written as a reminder's is not used. Its title has no box and opens the
# app, as a title from a file of before does, and nothing of it is run.
ran_reminders=$(called "icloud reminders")
say reminders "$(jq -cn --arg bad "x; touch $work/pwned" --arg long "$(printf 'x%.0s' $(seq 65))" \
  '{due: 6, open: "<b>many</b>", items: [{id: $bad, title: "Shell"}, {id: "-rf", title: "Option"}, {id: $long, title: "Long"}, {id: 7, title: "Number"}, {title: "<b>None</b>"}, {id: "REM-9", title: "Good"}, {id: "REM-10", title: "Sixth"}]}')"
reads 5 'iCloud | 6 REMINDERS DUE TODAY | Shell | Option | Long | Number | <b>None</b> | and 1 more | Reminders | (green) | Notes | (green) | 97 notes'
ask 'tick Shell'
ran 5 'no box beside Shell'
ask 'click Shell'
ran 5 "bash '$there/open.sh' reminders"
open_card
ask 'click Option'
ran 5 "bash '$there/open.sh' reminders"
[ "$(called "icloud reminders")" = "$ran_reminders" ] || fail "an id that is none reached Reminders: $(grep '^icloud reminders ' "$work/calls")"
[ ! -e "$work/pwned" ] || fail "a reminder's id was run"
plain
say reminders '{"due":0,"titles":[]}'
shows 5 'well | iCloud: no reminders due today'

# ---- iCloud Drive and Photos, asked as the card opens ----------------------------------------------------------
ago() { date -u -d "@$(($(now) - $1))" +%Y-%m-%dT%H:%M:%SZ; }
drive() { # sync last-sync-or-null problem-or-null
  jq -cn --arg sync "$1" --argjson last "$2" --argjson problem "$3" \
    '{sync: $sync, starts_at_login: true, signed_in: true, folder: "/home/alex/<b>iCloud Drive</b>", files: 93, folders: 19, last_sync: $last, problem: $problem, not_synced: [{path: "Taxes/<i>2025</i>.pdf", reason: "a name iCloud does not take"}]}'
}
photos() { # last-sync-unix-or-null
  jq -cn --argjson last "$1" '{signed_in: true, sign_in_error: null, assets: 412, albums: 4, last_sync_unix: $last, library_dir: "/home/alex/Pictures/<b>iCloud</b>", left: null}'
}
head='iCloud | NO REMINDERS DUE TODAY | Reminders | (green)'
tail='Notes | (green) | 97 notes | Find My | (green)'
install icloud-drive icloud-photos icloud-findmy
# The sync ran a moment ago: in step, which needs no word. Nor does when Photos, which syncs when it is opened, last did.
answers icloud-drive "$(drive on "\"$(ago 10)\"" null)"
answers icloud-photos "$(photos $(($(now) - 7300)))"
open_card
reads 5 "$head | iCloud Drive | (green) | 93 files | Photos | (green) | 412 items | $tail"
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
reads 5 "$head | iCloud Drive | (yellow) | syncing | Photos | (green) | 412 items | $tail"
# Off, with when it last was in step.
answers icloud-drive "$(drive off "\"$(ago 11000)\"" null)"
answers icloud-photos "$(photos $(($(now) - 3 * 86400 - 60)))"
open_card
reads 5 "$head | iCloud Drive | (red) | sync is off | last synced 3 hours ago | Photos | (green) | 412 items | $tail"
answers icloud-drive "$(drive off null null)"
answers icloud-photos "$(photos $(($(now) - 2705)))"
open_card
reads 5 "$head | iCloud Drive | (red) | sync is off | Photos | (green) | 412 items | $tail"
# What holds it up, in a word; the message, which may name a file, is never shown.
answers icloud-drive "$(drive on "\"$(ago 3700)\"" '{"code":"sign_in_required","message":"sign in to iCloud required","hint":null}')"
open_card
reads 5 "$head | iCloud Drive | (yellow) | waiting for sign-in | last synced 1 hour ago | Photos | (green) | 412 items | $tail"
answers icloud-drive "$(drive on "\"$(ago 200000)\"" '{"code":"offline","message":"no network","hint":null}')"
open_card
reads 5 "$head | iCloud Drive | (yellow) | offline | last synced 2 days ago | Photos | (green) | 412 items | $tail"
answers icloud-drive "$(drive on "\"$(ago 120)\"" '{"code":"too_many_deletions","message":"<b>Taxes</b> and 40 more would be deleted","hint":"<img src=x>"}')"
open_card
reads 5 "$head | iCloud Drive | (red) | a problem | last synced 2 minutes ago | Photos | (green) | 412 items | $tail"
# Left iCloud for Omacloud on this computer: no longer needed here, and off the card.
answers icloud-drive '{"sync":"off","left":{"at":"2026-10-01T00:00:00Z","folder":"/home/alex/iCloud Drive"},"folder":"/home/alex/iCloud Drive"}'
answers icloud-photos "$(jq -c '.left = {at: 1, folder: "/home/alex/Pictures"}' <<<"$(photos null)")"
open_card
reads 5 "$head | $tail"
# No answer, one that is no status, a time that is no time: a problem, or no time.
for answer in '' 'half a li' '"on"'; do
  answers icloud-drive "$answer"
  answers icloud-photos "$answer"
  open_card
  reads 5 "$head | iCloud Drive | (red) | a problem | Photos | (red) | a problem | $tail"
  answers icloud-drive "$(drive on '"<b>yesterday</b>"' null)"
  answers icloud-photos "$(photos '"<b>yesterday</b>"')"
  open_card
  reads 5 "$head | iCloud Drive | (yellow) | syncing | Photos | (yellow) | not synced yet | $tail"
done
# An entire bar snapshot that is too long (>64 KiB) or truncated is dropped cleanly: every app shows a problem.
printf '{"drive":{"sync":"on"},"pad":"%s"}' "$(head -c 70000 /dev/zero | tr '\0' x)" >"$work/said/icloud-bar.raw"
open_card
reads 5 "$head | iCloud Drive | (red) | a problem | Photos | (red) | a problem | Notes | (red) | a problem | Find My | (green)"
rm -f "$work/said/icloud-bar.raw"
plain

# ---- the devices, the notes changed last and the newest photos --------------------------------------------------
# Read as the card opens from what the apps keep on this computer, and shown between the reminders and the apps.
answers icloud-drive "$(drive on "\"$(ago 10)\"" null)"
answers icloud-photos "$(photos $(($(now) - 30)))"
top='iCloud | NO REMINDERS DUE TODAY'
apps="Reminders | (green) | iCloud Drive | (green) | 93 files | Photos | (green) | 412 items | Notes | (green) | 97 notes"
device() { # id name battery-or-null charging online
  jq -cn --arg id "$1" --arg name "$2" --argjson battery "$3" --argjson charging "$4" --argjson online "$5" --argjson then $(($(now) - 7300)) \
    '{id: $id, name: $name, model: "<b>Model</b>", class: "iphone", battery_percent: $battery, charging: $charging, online: $online, lost_mode: false, last_fix: {timestamp_ms: 1, lat: 60.17, lon: 24.94}, as_of: "<i>then</i>", as_of_unix: $then}'
}
# Find My as it last heard: a name, whether it was online, the battery, marked under a fifth unless it charges,
# and how long ago that was. Five at most, then how many more. The row's fact is how many there are.
answers icloud-findmy.devices "[$(device aVBo+/x== "Alex's iPhone" 82 false true),$(device TWFj== 'Alex <b>MacBook</b>' 100 true true),$(device V2F0== 'Watch' 12 false false),$(device QWly== 'AirPods' null false false),$(device aVBh== 'iPad' 9 true true),$(device a== 'Sixth' 50 false true),$(device b== 'Seventh' 50 false true)]"
open_card
devices="Devices | 2 hours ago | Alex's iPhone | online · 82% | Alex <b>MacBook</b> | online · 100%, charging | Watch | offline | 12% | (low) | AirPods | offline | iPad | online · 9%, charging | and 2 more"
reads 5 "$top | $devices | $apps | Find My | (green) | 7 devices"
# A click opens Find My at that device, by its id as one argument.
ask "click Alex's iPhone"
calls 5 'icloud findmy open aVBo+/x=='
# What is no list of devices, or holds none with a name, shows none; an id that is none opens the app; a battery
# beyond belief is not said; a name is one short line of plain text.
long_name=$(printf 'n%.0s' $(seq 90))
answers icloud-findmy.devices "$(jq -cn --arg long "$long_name" --arg bad "x; touch $work/pwned" \
  '[null, 7, "x", {id: "a=="}, {id: "a==", name: ""}, {id: $bad, name: "Bad\nid", battery_percent: 400, online: "yes"}, {id: "ok==", name: $long, battery_percent: "<b>9</b>", charging: 1, online: true, as_of_unix: "<b>now</b>"}]')"
open_card
reads 5 "$top | Devices | Bad id | offline | ${long_name:0:40} | online | $apps | Find My | (green) | 2 devices"
ask 'click Bad id'
ran 5 "bash '$there/open.sh' findmy"
for answer in '' 'half a li' '{"id":"a==","name":"One"}' '[]'; do
  answers icloud-findmy.devices "$answer"
  open_card
  reads 5 "$top | $apps | Find My | (green)"
done
[ ! -e "$work/pwned" ] || fail "a device's id was run"

# The three notes changed last, by title, with how long ago; a click opens Notes at that note, whose id is its
# path in the vault: any characters, one argument.
note() { # path title seconds-ago
  jq -cn --arg path "$1" --arg title "$2" --argjson ms $((($(now) - $3) * 1000)) \
    '{path: $path, folder: "Notes", file: "x.md", title: $title, snippet: "<b>the note itself, which the card never shows</b>", modified: "x", modified_ms: $ms, id: "abc", flags: []}'
}
tricky="Notes/It's \$(touch $work/pwned) \`touch $work/pwned\`; touch $work/pwned.md"
answers icloud-notes.list "[$(note "$tricky" 'Groceries <b>list</b>' 400),$(note Work/Plan.md 'Quarterly plan' 7300),$(note '../../etc/passwd.md' 'Up and away' 200000),$(note Notes/Fourth.md 'Fourth' 300000)]"
open_card
notes="Recent notes | Groceries <b>list</b> | 6 minutes ago | Quarterly plan | 2 hours ago | Up and away | 2 days ago"
reads 5 "$top | $notes | $apps | Find My | (green)"
ask 'click Groceries <b>list</b>'
calls 5 "icloud notes open $tricky"
before_782=$(called 'icloud bar')
open_card
# A path that leaves the vault is no note's id: the title opens Notes.
ask 'click Up and away'
ran 5 "bash '$there/open.sh' notes"
[ "$(grep -c '^icloud notes open ' "$work/calls")" = 1 ] || fail "a path out of the vault reached Notes"
[ ! -e "$work/pwned" ] || fail "a note's path was run"
# Wait for the open_card above's background bar snapshot to finish before counting the next round.
for _ in $(seq 250); do
  [ "$(called 'icloud bar')" -gt "$before_782" ] && break
  sleep 0.02
done

# The newest photos, five at most: each one's preview where Photos' cache has it, a plain tile where not. A
# preview is a file straight in that cache and nothing else; an id that is none is no photo.
thumbs=$work/home/cache/icloud-photos/thumbs
mkdir -p "$thumbs"
photo() { # id thumb-path-or-empty
  jq -cn --arg id "$1" --arg thumb "$2" \
    '{id: $id, filename: "<b>IMG</b>.HEIC", created_unix: 1, kind: "photo", local_path: null, thumb_path: (if $thumb == "" then null else $thumb end), latitude: 60.17, longitude: 24.94}'
}
answers icloud-photos.list "[$(photo P-1 "$thumbs/P-1.jpg"),$(photo P-2 ''),$(photo 'x; touch pwned' "$thumbs/x.jpg"),$(photo P-3 /etc/passwd),$(photo P-4 "$thumbs/../../../../etc/passwd.jpg"),$(photo P-5 "$thumbs/sub/P-5.jpg"),$(photo P-6 "$thumbs/P-6.jpg"),$(photo P-7 "$thumbs/P-7.jpg")]"
thumbed=$(called 'icloud photos --quiet export --thumb')
listed=$(called 'icloud bar')
open_card
reads 5 "$top | $notes | Recent photos | [photo] | [tile] | [tile] | [tile] | [tile] | $apps | Find My | (green)"
# The four without a preview are fetched in the background, one after another, each once; then the bar snapshot is
# read once more.
for id in P-2 P-3 P-4 P-5; do calls 8 "icloud photos --quiet export --thumb $id"; done
for _ in $(seq 250); do
  [ "$(called 'icloud bar')" -ge $((listed + 2)) ] && break
  sleep 0.02
done
[ "$(called 'icloud bar')" = $((listed + 2)) ] || fail "the bar snapshot was not read once more after the previews: $(called 'icloud bar')"
[ "$(called 'icloud photos --quiet export --thumb')" = $((thumbed + 4)) ] || fail "the previews fetched: $(grep '^icloud photos --quiet export --thumb' "$work/calls")"
# A click opens the photo in the desktop's viewer, by Photos' own command.
ask 'photo 2'
calls 5 'icloud photos open P-2'
# Another photo without a preview, moments later: no round starts within ten minutes of the last, and none is
# ever asked for twice.
answers icloud-photos.list "[$(photo P-9 ''),$(photo P-2 '')]"
open_card
reads 5 "$top | $notes | Recent photos | [tile] | [tile] | $apps | Find My | (green)"
sleep 0.4
[ "$(called 'icloud photos --quiet export --thumb')" = $((thumbed + 4)) ] || fail "previews fetched again within ten minutes: $(grep '^icloud photos --quiet export --thumb' "$work/calls")"
plain

# With the sign-in to make again, or nobody signed in, the card is about that: none of the three is shown, and
# no preview is fetched. They are back with the sign-in.
say session '{"signed_in":false,"signing_in":false,"expires_at":0,"signed_out":true}'
open_card
reads 5 'iCloud | SIGN IN AGAIN | Reminders | (red) | iCloud Drive | (red) | Photos | (red) | Notes | (red) | Find My | (red) | Sign in'
say session '{"signed_in":false,"signing_in":false,"expires_at":0,"signed_out":false}'
reads 5 'iCloud | NOT SIGNED IN | Reminders | (yellow) | iCloud Drive | (yellow) | Photos | (yellow) | Notes | (yellow) | Find My | (yellow) | Sign in'
say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
reads 5 "$top | $notes | Recent photos | [tile] | [tile] | $apps | Find My | (green)"
[ "$(called 'icloud photos --quiet export --thumb')" = $((thumbed + 4)) ] || fail "previews fetched while signed out"
# An app that left iCloud for Omacloud shows nothing of its own here.
answers icloud-photos "$(jq -c '.left = {at: 1, folder: "/home/alex/Pictures"}' <<<"$(photos null)")"
answers icloud-notes "$(notes true | jq -c '.left_icloud = true')"
open_card
reads 5 "$top | Reminders | (green) | iCloud Drive | (green) | 93 files | Find My | (green)"
answers icloud-photos "$(photos $(($(now) - 30)))"
answers icloud-notes "$(notes true)"
answers icloud-notes.list ''
answers icloud-photos.list ''
open_card
reads 5 "$top | $apps | Find My | (green)"

# ---- any subset of the apps -----------------------------------------------------------------------------------
uninstall icloud-reminders icloud-photos icloud-notes
answers icloud-drive "$(drive on "\"$(ago 10)\"" null)"
open_card
reads 5 'iCloud | SIGNED IN | iCloud Drive | (green) | 93 files | Find My | (green)'
# Without `icloud`, an app's service or window left behind is no app here: the card offers the install page.
uninstall icloud
open_card
shows 5 "$missing"
reads 5 "$offered"
uninstall icloud-drive icloud-findmy
open_card
shows 5 "$missing"
reads 5 "$offered"
install icloud icloud-reminders icloud-notes
say reminders '{"due":1,"titles":["Call Dana"]}'
open_card
shows 5 'due lit [1] | iCloud: 1 reminder due today'

# Everything that ran, from the first moment: the commands that read what the apps keep here, each with its fixed
# arguments, then only what a click or a missing preview asked for above, each with an id the widget took. Never
# the sign-in, and never a refresh of anything.
ran_all=$(LC_ALL=C sort -u "$work/calls")
expected=$(LC_ALL=C sort <<EOF
icloud bar --quiet
icloud findmy open aVBo+/x==
icloud notes open $tricky
icloud photos --quiet export --thumb P-2
icloud photos --quiet export --thumb P-3
icloud photos --quiet export --thumb P-4
icloud photos --quiet export --thumb P-5
icloud photos open P-2
icloud reminders --quiet edit REM-1 --done
icloud reminders --quiet edit REM-2 --done
icloud reminders --quiet edit REM-2 --undone
icloud reminders open REM-2
icloud auth --quiet status
EOF
)
[ "$ran_all" = "$expected" ] || fail "the widget ran: $ran_all"
[ ! -e "$work/pwned" ] || fail "something read was run"

# ---- a shell or a plugin loaded again, and the packages of 0.15.5 -----------------------------------------------
# When the last round of previews started and what it asked for are kept beside the status files, so a shell
# that starts again starts no round early and asks for nothing twice.
kept=$work/run/icloud/widget-thumbs.json
again() { # what the bar says once the shell is back
  read_by_head
  kill "$shell" 2>/dev/null || true
  wait "$shell" 2>/dev/null || true
  start ICLOUD_TEST_BAR=1
  shows 15 "$1"
  open_card
}
thumbs_ran() { grep '^icloud photos --quiet export --thumb ' "$work/calls" | tr '\n' ' '; }
install icloud-drive icloud-photos icloud-findmy
answers icloud-findmy.devices ''
due='due lit [1] | iCloud: 1 reminder due today'
rows='Reminders | (green) | iCloud Drive | (green) | 93 files | Photos | (green) | 412 items | Notes | (green) | 97 notes | Find My | (green)'
card="iCloud | 1 REMINDER DUE TODAY | Call Dana | Recent photos | [tile] | [tile] | $rows"
jq -e '(.at | type) == "number" and (.tried | sort) == ["P-2", "P-3", "P-4", "P-5"]' "$kept" >/dev/null || fail "the round kept: $(cat "$kept")"
answers icloud-photos.list "[$(photo P-9 ''),$(photo P-2 '')]"
before=$(thumbs_ran)
again "$due"
reads 8 "$card"
sleep 0.4
[ "$(thumbs_ran)" = "$before" ] || fail "a shell started again fetched previews within ten minutes of the last round: $(thumbs_ran)"
# Ten minutes on, the next shell fetches the one never asked for, and not the one that was.
jq -c '.at = (.at - 601)' "$kept" >"$kept.part" && mv "$kept.part" "$kept"
again "$due"
calls 8 'icloud photos --quiet export --thumb P-9'
reads 8 "$card"
sleep 0.4
[ "$(thumbs_ran)" = "${before}icloud photos --quiet export --thumb P-9 " ] || fail "a shell started again asked for a preview twice: $(thumbs_ran)"
jq -e '(.tried | sort) == ["P-2", "P-3", "P-4", "P-5", "P-9"]' "$kept" >/dev/null || fail "the round kept: $(cat "$kept")"
# The file is anything that was written there. A time that is to come starts no round, and is not believed
# beyond ten minutes; an id that is none is not kept; and what is no JSON reads as no file.
answers icloud-photos.list "[$(photo P-9 ''),$(photo P-10 '')]"
jq -cn --arg bad "x; touch $work/pwned" '{at: 4000000000, tried: [7, null, $bad, "-rf", "P-9"]}' >"$kept"
again "$due"
reads 8 "$card"
sleep 0.4
[ "$(thumbs_ran)" = "${before}icloud photos --quiet export --thumb P-9 " ] || fail "a time to come started a round: $(thumbs_ran)"
printf 'half a li' >"$kept"
again "$due"
calls 8 'icloud photos --quiet export --thumb P-9'
calls 8 'icloud photos --quiet export --thumb P-10'
jq -e '(.at | type) == "number" and .at <= now and (.tried | sort) == ["P-10", "P-9"]' "$kept" >/dev/null || fail "the round kept: $(cat "$kept")"
[ ! -e "$work/pwned" ] || fail "something kept was run"

# The plugin updates apart from the packages. With those of 0.15.5: Photos lists no item's preview, so there is
# no photo to draw and none is fetched; Notes takes no `--limit` and Find My no `--cached`, and each says so in
# place of a list; the reminders file names titles alone. The card is what it was then, and nothing is broken.
rm "$kept"
answers icloud-photos.list '[{"id":"O-1","filename":"IMG_1.HEIC","created":"2026-10-09T10:00:00Z","created_unix":1,"kind":"photo","width":4032,"height":3024,"size":1,"local_path":null,"live_path":null},{"id":"O-2","filename":"IMG_2.HEIC","created":"2026-10-09T10:00:00Z","created_unix":1,"kind":"photo","width":4032,"height":3024,"size":1,"local_path":null,"live_path":null}]'
answers icloud-notes.list '{"ok":false,"error":{"code":"usage","message":"unknown option --limit","hint":"run `icloud notes --help`"}}'
answers icloud-findmy.devices '{"ok":false,"error":{"code":"usage","message":"unexpected argument '\''--cached'\'' found","hint":"run `icloud findmy --help`"}}'
before=$(thumbs_ran)
again "$due"
reads 8 "iCloud | 1 REMINDER DUE TODAY | Call Dana | $rows"
sleep 0.4
[ "$(thumbs_ran)" = "$before" ] || fail "previews fetched that no listing could show: $(thumbs_ran)"
[ ! -e "$kept" ] || fail "a round was noted that never ran: $(cat "$kept")"
ask 'click Call Dana'
ran 5 "bash '$there/open.sh' reminders"
plain
if grep -E 'TypeError|ReferenceError|Unable to assign|non-existent property' "$work/log"; then
  fail "the card broke on the answers of 0.15.5"
fi
uninstall icloud-drive icloud-photos icloud-findmy
open_card
reads 5 'iCloud | 1 REMINDER DUE TODAY | Call Dana | Reminders | (green) | Notes | (green) | 97 notes'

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
read_by_head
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
  uninstall icloud icloud-reminders icloud-notes
  start
  shows 15 "$missing"
  for _ in $(seq 500); do
    [ -d "$work/run/icloud" ] && break
    sleep 0.02
  done
  sleep 0.15
  reads 8 "$offered"
  kill "$shell" 2>/dev/null || true
  wait "$shell" 2>/dev/null || true
  rm -f "$work/log"
  install icloud icloud-reminders icloud-drive icloud-photos icloud-notes icloud-findmy
  answers icloud "$(signed_out 'Apple ended the iCloud session')"
  answers icloud-drive "$(drive on "\"$(ago 10)\"" null)"
  answers icloud-photos "$(photos $(($(now) - 7300)))"
  say reminders '{"due":7,"titles":["Call Dana","<img src=x>","<b>Bold</b>","Water the plants","Renew the passport"]}'
  start
  shows 15 'again lit [7] | iCloud: sign in again · 7 reminders'
  sleep 0.15
  ask 'apps'
  reads 8 'iCloud | SIGN IN AGAIN · 7 REMINDERS | Call Dana | <img src=x> | <b>Bold</b> | Water the plants | Renew the passport | and 2 more | Reminders | (red) | iCloud Drive | (red) | Photos | (red) | Notes | (red) | Find My | (red) | Sign in'
  say session "{\"signed_in\":true,\"signing_in\":false,\"expires_at\":$in_a_month,\"signed_out\":false}"
  shows 8 'due lit [7] | iCloud: 7 reminders due today'
  say reminders '{"due":0,"titles":[]}'
  shows 8 'well | iCloud: no reminders due today'
  reads 8 'iCloud | NO REMINDERS DUE TODAY | Reminders | (green) | iCloud Drive | (green) | 93 files | Photos | (green) | 412 items | Notes | (green) | 97 notes | Find My | (green)'
  plain
  read_by_head
  if grep -E 'Failed to load|is not installed|unavailable|TypeError|ReferenceError|is not a type|Unable to assign|non-existent property' "$work/log"; then
    fail "the widget did not load cleanly on the Omarchy shell at $real"
  fi
  echo "plugin: also passed on the Omarchy shell at $real"
else
  echo "plugin: no Omarchy shell at $real, so only the stand-ins were tried"
fi

echo "plugin: passed"
