#!/bin/bash
# iCloud on Omarchy in one go: Notes, Reminders, Calendar, Photos, Find My,
# Mail, Contacts and iCloud Drive, then the one iCloud sign in they all
# share.
#
#   sudo bash install-everything.sh           # once its SHA-256 is checked: README.md, Install
#   sudo bash install-everything.sh icloud    # just these
#   sudo bash install-everything.sh --all     # with the optional extras
#   sudo bash install-everything.sh --yes     # no questions
#
# Each app is installed by its own installer: the install.sh of one release
# of that app, downloaded from that release and run only if it is the file
# whose SHA-256 is written below. Anything else is not run, and that app is
# reported as not installed. Each installer adds its app's signed package
# repository, so `omarchy update` keeps everything current. Last, as you and
# not root: one iCloud sign in, on Apple's own page, which every app shares.
# Every step is safe to run again. At a terminal it asks one thing: whether
# to add each optional extra. Without a terminal (an agent, a script) nothing
# is asked: the apps install and the sign in command is printed instead.
set -euo pipefail

# What it installs:
#   product <id> <name> <what it's for> <command it provides>
#           <its installer: one release's install.sh> <the SHA-256 that file must have>
#           <the question, if optional>
# An installer's address names its release, never `latest`, so the file there
# stays the one pinned. tests/install_test.sh holds the icloud line to this
# tree's install.sh; AGENTS.md says when the other lines move.
IDS=()
declare -A NAME NEED CLI FROM SHA256 OFFER
product() {
  IDS+=("$1")
  NAME[$1]=$2 NEED[$1]=$3 CLI[$1]=$4 FROM[$1]=$5 SHA256[$1]=$6 OFFER[$1]=$7
}
# --- products ---
product icloud 'iCloud for Omarchy' 'Apple Notes, Reminders, Calendar, Photos, Find My, Mail and Contacts as native apps and iCloud Drive as a synced folder, on one iCloud sign in' icloud \
  https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.23.1/install.sh \
  2240b11d90239bf7d1d59ccc5bef34621121b7e0dcfbee5adf3c4e93f16de217 \
  ''
product recall 'Recall' 'Search your documents, screenshots, photos, recordings and code by meaning, locally' recall \
  https://github.com/ferdousbhai/recall-for-omarchy/releases/download/v0.8.10/install.sh \
  e393c7b630f84bc7d06860f4557c26a0da7816203aa9ac155a262f0fb204df78 \
  'Add Recall? It adds search by meaning to these apps and to your files (about 865 MB of models).'
# --- end products ---

DESKTOP_USER="${SUDO_USER:-${USER:-$(id -un)}}"

# Someone is at a terminal to answer.
at_terminal() {
  [[ -t 0 && -t 1 ]]
}

# Run a command as the desktop user in their session, so sign-ins open on
# their screen and tokens land in their keyring. Fails when there is no such
# session (root's own login, or nobody logged in).
as_user() {
  if (( EUID != 0 )); then
    "$@"
    return
  fi
  local uid runtime wayland
  uid="$(id -u "$DESKTOP_USER" 2>/dev/null)" || return 1
  runtime="/run/user/$uid"
  (( uid != 0 )) && [[ -S $runtime/bus ]] || return 1
  wayland="${WAYLAND_DISPLAY:-}"
  [[ -n $wayland ]] || wayland="$(cd "$runtime" 2>/dev/null && ls -d wayland-[0-9] 2>/dev/null | head -n1)"
  # A login shell, for the PATH where the user's own tools live.
  sudo -u "$DESKTOP_USER" -i env XDG_RUNTIME_DIR="$runtime" DBUS_SESSION_BUS_ADDRESS="unix:path=$runtime/bus" \
    ${wayland:+WAYLAND_DISPLAY="$wayland"} ${DISPLAY:+DISPLAY="$DISPLAY"} "$@"
}

# An optional extra: asked at a terminal, left out otherwise.
cli_present() {
  local cli=$1 home=''
  PATH="$PATH:/usr/bin" command -v "$cli" >/dev/null && return 0
  if [[ -n ${HOME:-} && $EUID != 0 && -x $HOME/.local/bin/$cli ]]; then
    return 0
  fi
  home="$(getent passwd -- "$DESKTOP_USER" 2>/dev/null | cut -d: -f6)" || home=''
  if [[ -n $home ]]; then
    if (( EUID == 0 )) && [[ $DESKTOP_USER != root ]]; then
      runuser -u "$DESKTOP_USER" -- test -x "$home/.local/bin/$cli" 2>/dev/null && return 0
    else
      test -x "$home/.local/bin/$cli" 2>/dev/null && return 0
    fi
  fi
  return 1
}

offered() {
  local id=$1 answer
  if command -v gum >/dev/null; then
    gum confirm --default=false "${OFFER[$id]}"
    return
  fi
  printf '%s [y/N] ' "${OFFER[$id]}"
  read -r answer || answer=''
  [[ $answer == [yY]* ]]
}

# One app, by its own installer, run only when it is the pinned file. It gets
# no input (the iCloud sign in comes last here).
install_one() {
  local id=$1 script
  if [[ ! ${SHA256[$id]} =~ ^[0-9a-f]{64}$ ]]; then
    echo "No SHA-256 is written here for ${FROM[$id]}; not downloading it." >&2
    return 1
  fi
  script="$(mktemp)"
  if ! curl -fsSL "${FROM[$id]}" -o "$script"; then
    rm -f "$script"
    echo "Could not download ${FROM[$id]}" >&2
    return 1
  fi
  if [[ $(sha256sum <"$script" | cut -d' ' -f1) != "${SHA256[$id]}" ]]; then
    rm -f "$script"
    echo "${FROM[$id]} is not the file expected (its SHA-256 differs); not running it." >&2
    return 1
  fi
  bash "$script" "${INSTALLER_ARGS[@]}" </dev/null || { rm -f "$script"; return 1; }
  rm -f "$script"
  # Omarchy's package helper skips a package it cannot find without failing.
  cli_present "${CLI[$id]}"
}

signed_in() {
  as_user icloud auth status --quiet 2>/dev/null </dev/null | grep -q '"signed_in": *true'
}

# The one iCloud sign in, once iCloud for Omarchy is installed. Done at a
# terminal; printed as a command otherwise.
set_up() {
  cli_present icloud || return 0
  if at_terminal && as_user true </dev/null 2>/dev/null; then
    if ! signed_in; then
      echo
      echo "Sign in to iCloud: a window opens with Apple's own sign in page. Every app shares this one sign in."
      as_user icloud auth sign-in >/dev/null || true
    fi
    if signed_in; then
      echo "Signed in to iCloud."
      return
    fi
  fi
  echo
  echo "Left to do, as yourself (not root):"
  echo "  icloud auth sign-in"
}

# Everything runs from main, called on the last line, so a file cut short
# runs nothing at all.
main() {
  local arg id all=0 yes=0 wanted=() installed=() failed=()
  INSTALLER_ARGS=()
  for arg in "$@"; do
    case $arg in
      --all) all=1 ;;
      -y|--yes) yes=1 ;;
      --with-skill|--pin-release) INSTALLER_ARGS+=("$arg") ;;
      # Exit 1, as every failure of Omarchy's command lines does.
      -*) echo "Unknown option: $arg" >&2; exit 1 ;;
      *)
        if [[ -z ${NAME[$arg]:-} ]]; then
          echo "Unknown app '$arg'. Choose from: ${IDS[*]}" >&2
          exit 1
        fi
        wanted+=("$arg")
        ;;
    esac
  done
  if ! command -v pacman >/dev/null; then
    echo "pacman not found: this installer is for Omarchy and other Arch Linux systems." >&2
    exit 1
  fi

  if (( all )); then
    wanted=("${IDS[@]}")
  elif (( ! ${#wanted[@]} )); then
    for id in "${IDS[@]}"; do
      if [[ -z ${OFFER[$id]} ]]; then
        wanted+=("$id")
      elif (( ! yes )) && at_terminal && ! cli_present "${CLI[$id]}" && offered "$id"; then
        wanted+=("$id")
      fi
    done
  fi

  echo "Installing:"
  for id in "${wanted[@]}"; do echo "  ${NAME[$id]}: ${NEED[$id]}"; done
  echo "iCloud needs an Apple ID with Advanced Data Protection off and Access iCloud Data on the Web on."

  for id in "${wanted[@]}"; do
    echo
    echo "== ${NAME[$id]}"
    if install_one "$id"; then
      installed+=("$id")
    else
      failed+=("$id")
      echo "${NAME[$id]} did not install." >&2
    fi
  done

  [[ " ${installed[*]} " != *" icloud "* ]] || set_up

  echo
  if (( ${#installed[@]} )); then
    echo "Installed: $(for id in "${installed[@]}"; do printf '%s, ' "${NAME[$id]}"; done | sed 's/, $//')"
    echo "The apps are in the launcher (Super + Space). Updates arrive with the rest of the system: omarchy update"
  fi
  if (( ${#failed[@]} )); then
    echo "Did not install: $(for id in "${failed[@]}"; do printf '%s, ' "${NAME[$id]}"; done | sed 's/, $//')" >&2
    echo "Run this again to retry." >&2
    exit 1
  fi
}

main "$@"
