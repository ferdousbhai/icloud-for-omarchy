#!/bin/bash
# Install the iCloud apps for Omarchy (or any Arch Linux) from their signed
# package repository, and keep them updating with the system:
#
#   sudo bash install.sh                  # every app
#   sudo bash install.sh icloud-photos    # just one app
#
# The README gives the command that runs it: one root shell downloads a
# release's copy of this file to a file of its own, checks its SHA-256 against
# the one written there, and runs that same file.
#
# With no arguments it installs DEFAULT_PACKAGES below: every app
# (icloud-notes, icloud-photos, icloud-findmy, icloud-drive, icloud-reminders,
# icloud-mail, icloud-contacts, icloud-calendar). Name packages to install only those; icloud (the one command
# line, with Mail, Calendar and Contacts, and the Apple sign-in every app shares) can be
# named alone, and comes in with every app anyway. Each release also carries
# an installer for each app (install-notes.sh, install-photos.sh, ...
# install-mail.sh, install-contacts.sh, install-calendar.sh): this script with DEFAULT_PACKAGES set to that one
# app (bin/make-installers writes them).
#
# Every step is idempotent, so re-running is safe. It trusts the
# package-signing key from this release (checked against the fingerprint pinned
# below), adds the one [icloud-for-omarchy] repository that holds every package,
# installs an Omarchy hook that restores it after `omarchy refresh pacman`
# rewrites /etc/pacman.conf, removes the [icloud-notes] repository earlier
# Notes releases used, installs the packages from this release's signed
# repository, and then points the repository at signed latest releases so
# `omarchy update` brings future versions (pass `--pin-release` to stay on this
# release). Coding-agent skill registration is opt-in (`--with-skill`, or run
# `icloud skill install`).
set -euo pipefail

TMPFILES=()
cleanup() {
  local f
  for f in ${TMPFILES[@]+"${TMPFILES[@]}"}; do
    [[ -n $f && ( -e $f || -L $f ) ]] || continue
    rm -f "$f" 2>/dev/null || { (( EUID != 0 )) && sudo rm -f "$f" 2>/dev/null; } || true
  done
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

REPO=icloud-for-omarchy
RELEASE_TAG=v0.23.1
PINNED_RELEASES=https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/$RELEASE_TAG
UPDATES_RELEASES=https://github.com/ferdousbhai/icloud-for-omarchy/releases/latest/download
RELEASES=${ICLOUD_RELEASES:-$PINNED_RELEASES}
SIGNING_KEY_FINGERPRINT=52130299581DAD685226900CA89CA1A6A1E74251
PACKAGES=(icloud icloud-notes icloud-photos icloud-findmy icloud-drive icloud-reminders icloud-mail icloud-contacts icloud-calendar)
# What a run with no arguments installs: every app, which is all but
# icloud. bin/make-installers rewrites this one line for the
# per-app installers.
DEFAULT_PACKAGES=("${PACKAGES[@]:1}")
# Repositories of earlier releases: Notes had one of its own.
OLD_REPOS=(icloud-notes)

# --- add_signed_repo (shared) ---
# Trust a project's package-signing key (checked against the pinned
# fingerprint), add its signed pacman repository, and keep the repository
# across `omarchy refresh pacman`, which rewrites /etc/pacman.conf from
# Omarchy's defaults and then runs the user's pre-refresh-pacman hooks.
# Works as root (`sudo bash`) or as a desktop user (sudo inside). Other
# installers carry copies, each pinned by its repository's test; a copy
# is only as safe as its last port, so carry a change to every one.
write_signed_repo_conf() {
  local name="$1" release="$2"
  local conf="/etc/pacman.d/$name.conf" sudo='' conf_tmp
  (( EUID == 0 )) || sudo=sudo
  conf_tmp="$($sudo mktemp "$conf.XXXXXX")"
  TMPFILES+=("$conf_tmp")
  printf '[%s]\nSigLevel = Required DatabaseRequired\nServer = %s\n' "$name" "$release" | $sudo tee "$conf_tmp" >/dev/null
  $sudo chmod 644 "$conf_tmp"
  $sudo mv -f "$conf_tmp" "$conf"
}

add_signed_repo() {
  local name="$1" release="$2" fingerprint="$3"
  local include="Include = /etc/pacman.d/$name.conf"
  local sudo='' key user home uid='' hook_dir
  local -a as_user=()
  (( EUID == 0 )) || sudo=sudo
  key="$(mktemp)"
  TMPFILES+=("$key")
  if ! curl -fsSL "$release/$name-signing-key.asc" -o "$key"; then
    rm -f "$key"
    echo "Could not download the package-signing key from $release." >&2
    return 1
  fi
  # Exactly one primary key, and it is the pinned one: a subkey with the
  # pinned fingerprint, or a second primary bundled alongside, is refused.
  if ! gpg --batch --with-colons --show-keys "$key" 2>/dev/null | awk -F: -v pin="$fingerprint" '
    $1 == "fpr" && after_pub { primary = $10 }
    { after_pub = 0 }
    $1 == "pub" { pubs++; after_pub = 1 }
    END { exit !(pubs == 1 && primary == pin) }
  '; then
    rm -f "$key"
    echo "The downloaded key does not match the pinned fingerprint $fingerprint; nothing was changed." >&2
    return 1
  fi
  $sudo pacman-key --add "$key"
  $sudo pacman-key --lsign-key "$fingerprint"
  rm -f "$key"
  write_signed_repo_conf "$name" "$release"
  # ARM updates replace [omarchy] and everything below its header up to
  # the next section. Keep our Include before repository sections so it
  # cannot be mistaken for part of [omarchy], even on an existing install.
  # Runs in a subshell so its EXIT trap is self-contained when serialized into
  # the hook and never replaces the installer's own trap.
  restore_repo_include() (
    local repo_include=$1 temporary='' new='' run_sudo=''
    (( EUID == 0 )) || run_sudo=sudo
    trap '[[ -z $temporary ]] || rm -f "$temporary" 2>/dev/null || true; [[ -z $new || ( ! -e $new && ! -L $new ) ]] || $run_sudo rm -f "$new" 2>/dev/null || true' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    temporary=$(mktemp)
    awk -v repo_include="$repo_include" '
      $0 == repo_include { next }
      !added && /^[[:space:]]*\[/ && !/^[[:space:]]*\[options\]/ {
        print repo_include
        added = 1
      }
      { print }
      END { if (!added) print repo_include }
    ' /etc/pacman.conf > "$temporary"
    if ! cmp -s "$temporary" /etc/pacman.conf; then
      # Whole or not at all: a new file beside it, preserving ownership and
      # permissions, renamed over it. A symlink (a managed dotfile) or a
      # bind-mounted pacman.conf is written in place instead.
      if [[ ! -L /etc/pacman.conf ]] && new="$($run_sudo mktemp /etc/pacman.conf.XXXXXX 2>/dev/null)"; then
        if $run_sudo tee "$new" < "$temporary" >/dev/null 2>&1 \
          && $run_sudo chown --reference=/etc/pacman.conf "$new" 2>/dev/null \
          && $run_sudo chmod --reference=/etc/pacman.conf "$new" 2>/dev/null \
          && $run_sudo mv -f "$new" /etc/pacman.conf 2>/dev/null; then
          exit 0
        fi
        $run_sudo rm -f "$new" 2>/dev/null || true
      fi
      $run_sudo tee /etc/pacman.conf < "$temporary" >/dev/null
    fi
  )
  restore_repo_include "$include"
  user="${SUDO_USER:-${USER:-$(id -un)}}"
  home="$(getent passwd -- "$user" | cut -d: -f6)" || home=''   # no such account: no hook
  if [[ -n $home && -d $home/.config/omarchy ]]; then
    # The home is the user's: write there as them, so a symlink in it cannot
    # turn root's write onto a system file.
    if (( EUID == 0 )); then
      uid="$(id -u -- "$user" 2>/dev/null)" || uid=''
      [[ -z $uid || $uid == 0 ]] || as_user=(runuser -u "$user" --)
    fi
    if (( EUID != 0 )) || [[ -n $uid ]]; then
      hook_dir="$home/.config/omarchy/hooks/pre-refresh-pacman.d"
      "${as_user[@]}" mkdir -p "$hook_dir"
      # The user's shell reads the pipe it inherits (root's pipe cannot be
      # reopened by path once runuser drops privileges), and mv replaces the
      # hook file, never writing through a link there.
      {
        printf '%s\n' '#!/bin/bash' 'set -euo pipefail' \
          "# Restore the [$name] repository before Omarchy's ARM source rewrite."
        declare -f restore_repo_include
        printf 'restore_repo_include %q\n' "$include"
      } | "${as_user[@]}" bash -c 'set -euo pipefail; umask 022; t=$(mktemp "$1.XXXXXX"); trap '\''rm -f "$t"'\'' EXIT; cat >"$t" && chmod 755 "$t" && mv -fT "$t" "$1"' _ "$hook_dir/$name"
    fi
  fi
  $sudo pacman -Sy
}
# --- end add_signed_repo ---

# Earlier releases of Notes came from a repository of its own,
# [icloud-notes], with its own /etc/pacman.d/<name>.conf, Include line and
# Omarchy hook. Its packages now come from [icloud-for-omarchy], so the old
# entries go: pacman would otherwise keep syncing them, and a repository
# listed first wins for a package in both.
remove_old_repos() {
  local sudo='' name conf include user home hook rest uid=''
  (( EUID == 0 )) || sudo=sudo
  user="${SUDO_USER:-${USER:-$(id -un)}}"
  home="$(getent passwd -- "$user" | cut -d: -f6)" || home=''
  for name in "${OLD_REPOS[@]}"; do
    conf="/etc/pacman.d/$name.conf"
    include="Include = $conf"
    hook=''
    [[ -n $home ]] && hook="$home/.config/omarchy/hooks/pre-refresh-pacman.d/$name"
    if [[ ! -e $conf && ! ( -n $hook && -e $hook ) ]] && ! grep -qxF "$include" /etc/pacman.conf; then
      continue
    fi
    echo "Removing the old [$name] repository"
    if grep -qxF "$include" /etc/pacman.conf; then
      # Rewritten in place (not sed -i), so the file keeps its owner and mode.
      rest="$(grep -vxF "$include" /etc/pacman.conf || true)"
      printf '%s\n' "$rest" | $sudo tee /etc/pacman.conf >/dev/null
    fi
    $sudo rm -f "$conf"
    if [[ -n $hook ]]; then
      # The hook is in the user's home: remove it as them under sudo.
      if (( EUID == 0 )); then
        uid="$(id -u -- "$user" 2>/dev/null)" || uid=''
      fi
      if (( EUID == 0 )) && [[ -n $uid && $uid != 0 ]]; then
        runuser -u "$user" -- rm -f "$hook"
      else
        rm -f "$hook"
      fi
    fi
  done
}

# The apps' systemd user timers: Notes' background sync (every minute
# while Notes is closed: edits there within a minute, a full sync every 15)
# and the notifications of Reminders and Calendar (every minute). Each
# package enables its timer for every user from their next login; this
# starts it now in the desktop user's systemd, not root's.
# Usage: start_timer <timer> <what> <is on, ...>
start_timer() {
  local timer=$1 what=$2 on=$3 user uid
  local start_cmd="systemctl --user daemon-reload && systemctl --user start $timer"
  user="${SUDO_USER:-${USER:-$(id -un)}}"
  uid="$(id -u -- "$user" 2>/dev/null)" || return 0
  if (( uid == 0 )) || [[ ! -S /run/user/$uid/bus ]]; then
    echo "$what starts at your next login (or now: $start_cmd)."
    return 0
  fi
  local ctl=(env "XDG_RUNTIME_DIR=/run/user/$uid" "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$uid/bus" systemctl --user)
  (( EUID == 0 )) && ctl=(runuser -u "$user" -- "${ctl[@]}")
  if "${ctl[@]}" daemon-reload && "${ctl[@]}" start "$timer"; then
    echo "$what is on ($on)."
  else
    echo "Could not start $what now; it starts at your next login." >&2
  fi
}

# Everything runs from main, called on the last line, so a file cut short
# runs nothing at all.
main() {
  local pkg sudo='' user home uid='' with_skill=0 pin_release=0
  local -a wanted=()
  (( EUID == 0 )) || sudo=sudo
  if ! command -v pacman >/dev/null; then
    echo "pacman not found: this installer is for Omarchy and other Arch Linux systems." >&2
    exit 1
  fi

  while (( $# )); do
    case $1 in
      --with-skill) with_skill=1; shift ;;
      --pin-release) pin_release=1; shift ;;
      --) shift; wanted+=("$@"); break ;;
      -*) echo "Unknown option '$1'. Usage: install.sh [--with-skill] [--pin-release] [packages...]" >&2; exit 1 ;;
      *) wanted+=("$1"); shift ;;
    esac
  done

  (( ${#wanted[@]} )) || wanted=("${DEFAULT_PACKAGES[@]}")
  for pkg in "${wanted[@]}"; do
    if [[ " ${PACKAGES[*]} " != *" $pkg "* ]]; then
      # Exit 1, as every failure of Omarchy's command lines does.
      echo "Unknown package '$pkg'. Choose from: ${PACKAGES[*]}" >&2
      exit 1
    fi
  done

  # Keep the existing x86 repository name; ARM needs a separate database.
  case "$(uname -m)" in
    x86_64) ;;
    aarch64)
      OLD_REPOS+=("$REPO")
      REPO+=-aarch64
      ;;
    *) echo "Unsupported architecture: $(uname -m)" >&2; exit 1 ;;
  esac

  remove_old_repos

  echo "Adding the [$REPO] repository"
  add_signed_repo "$REPO" "$RELEASES" "$SIGNING_KEY_FINGERPRINT"

  # icloud takes over from icloud-session (the sign-in, whose commands are now `icloud auth`). It replaces
  # it, which `omarchy update` carries out, but an install answers pacman's own "Remove icloud-session?"
  # with no when nobody is asked, and fails. So it goes first. -dd: the apps that need icloud-session get
  # icloud, which provides it, in the install that follows. What they kept on this computer stays. The
  # Contacts window of releases 0.11 to 0.12, icloud-contacts, is not in the way: it upgrades to this one.
  # pacman -Q answers for a package that provides the name too (icloud provides icloud-session), and
  # pacman -R takes only a package's own name, so only a package of that very name is removed.
  local old superseded=()
  for old in icloud-session; do
    if [[ $(pacman -Qq "$old" 2>/dev/null) == "$old" ]]; then
      superseded+=("$old")
    fi
  done
  if (( ${#superseded[@]} )); then
    echo "Removing what icloud replaces: ${superseded[*]}"
    $sudo pacman -Rdd --noconfirm "${superseded[@]}"
  fi

  echo "Installing ${wanted[*]}"
  if command -v omarchy-pkg-add >/dev/null; then
    # Omarchy's pacman hook aborts a direct `pacman -Syu` (system upgrades go
    # through `omarchy update`), so install the way Omarchy installs its own
    # apps; the next `omarchy update` brings everything current.
    omarchy-pkg-add "${wanted[@]}"
    # omarchy-pkg-add only adds what is missing. An app that was already
    # installed is brought to this repository's version, and icloud
    # with it (each app needs one at least as new as itself); nothing is done
    # where it is current.
    $sudo pacman -S --needed --noconfirm "${wanted[@]}"
  else
    # Upgrade and install in one transaction. add_signed_repo has just synced
    # every repository's database, and installing from those without upgrading
    # is Arch's unsupported partial upgrade: a new dependency can need newer
    # libraries than the ones installed.
    $sudo pacman -Syu --needed --noconfirm "${wanted[@]}"
  fi

  # Initial installation used this release's pinned repository; now point future
  # `omarchy update` runs at signed latest releases unless `--pin-release` was asked.
  if (( ! pin_release )) && [[ -z ${ICLOUD_RELEASES:-} && $RELEASES == "$PINNED_RELEASES" ]]; then
    write_signed_repo_conf "$REPO" "$UPDATES_RELEASES"
  fi

  if [[ " ${wanted[*]} " == *" icloud-notes "* ]]; then
    start_timer icloud-notes-background.timer "Background sync" "every minute while Notes is closed"
  fi
  if [[ " ${wanted[*]} " == *" icloud-reminders "* ]]; then
    start_timer icloud-reminders-background.timer "Reminder notifications" "checked every minute"
  fi
  if [[ " ${wanted[*]} " == *" icloud-calendar "* ]]; then
    start_timer icloud-calendar-background.timer "Event notifications" "at each event's alerts"
  fi

  # Coding-agent skill registration is opt-in (--with-skill), written for and
  # as the desktop user. A skill of that name icloud did not install is left alone.
  local as_user=() skill_note=''
  user="${SUDO_USER:-${USER:-$(id -un)}}"
  home="$(getent passwd -- "$user" | cut -d: -f6)" || home=''
  if (( EUID == 0 )) && [[ -n $home ]]; then
    uid="$(id -u -- "$user" 2>/dev/null)" || uid=''
    [[ -z $uid || $uid == 0 ]] || as_user=(runuser -u "$user" --)
  fi
  if (( with_skill )); then
    if [[ -n $home ]] && "${as_user[@]}" env HOME="$home" PATH="$PATH:/usr/bin" icloud skill install >/dev/null 2>&1; then
      skill_note='Coding agents have the icloud skill (take it out with: icloud skill remove)'
    else
      skill_note='The agent skill was not installed. To see why: icloud skill install'
    fi
  elif [[ -z $home ]] || ! "${as_user[@]}" test -f "$home/.agents/skills/icloud/SKILL.md" 2>/dev/null; then
    skill_note='Optional coding-agent skill: icloud skill install'
  fi

  echo
  echo "Done."
  for pkg in "${wanted[@]}"; do
    case $pkg in
      icloud-notes) echo 'Launch "Notes" from the app launcher (Super + Space).' ;;
      icloud-photos) echo 'Launch "Photos" from the app launcher (Super + Space).' ;;
      icloud-findmy) echo 'Launch "Find My" from the app launcher (Super + Space).' ;;
      icloud-reminders) echo 'Launch "Reminders" from the app launcher (Super + Space).' ;;
      icloud-mail) echo 'Launch "Mail" from the app launcher (Super + Space).' ;;
      icloud-contacts) echo 'Launch "Contacts" from the app launcher (Super + Space).' ;;
      icloud-calendar) echo 'Launch "Calendar" from the app launcher (Super + Space).' ;;
      icloud-drive) echo 'Turn on iCloud Drive (it syncs ~/iCloud Drive, downloading your whole Drive first): icloud drive start' ;;
    esac
  done
  echo 'Every app, and iCloud Mail, Calendar and Contacts, from a terminal: icloud --help'
  [[ -z $skill_note ]] || printf '%s\n' "$skill_note"
  cat <<EOT
If you have not signed in to iCloud yet, each app offers Apple's sign-in page
(or, from a terminal: icloud auth sign-in). One sign-in serves every app.
Updates arrive with the rest of the system through: omarchy update
EOT
}

main "$@"
