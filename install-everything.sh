#!/bin/bash
# iCloud on Omarchy in one go: Mail, Calendar, Contacts, Reminders, Notes,
# Photos, Find My and iCloud Drive, then one iCloud sign in for all of them.
#
#   sudo bash install-everything.sh                    # once its SHA-256 is checked: README.md, Install
#   sudo bash install-everything.sh icloud cloudmail   # just these
#   sudo bash install-everything.sh --all              # with the optional extras
#   sudo bash install-everything.sh --yes              # no questions
#
# Each app is installed by its own installer: the install.sh of one release
# of that app, downloaded from that release and run only if it is the file
# whose SHA-256 is written below. Anything else is not run, and that app is
# reported as not installed. Each installer adds its app's signed package
# repository, so `omarchy update` keeps everything current. Last, as you and
# not root: one iCloud sign in, on Apple's own page, which every app shares,
# and each app is linked to it. Every step is safe to run again. At a
# terminal it asks one thing: whether to add each optional extra. Without a
# terminal (an agent, a script) nothing is asked: the apps install and the
# sign in commands are printed instead.
set -euo pipefail

# What it installs:
#   product <id> <name> <what it's for> <command it provides>
#           <its installer: one release's install.sh> <the SHA-256 that file must have>
#           <links iCloud> <said once it is installed> <the question, if optional>
# An installer's address names its release, never `latest`, so the file there
# stays the one pinned. tests/install_test.sh holds the icloud line to this
# tree's install.sh; AGENTS.md says when the other lines move.
IDS=()
declare -A NAME NEED CLI FROM SHA256 LINK HINT OFFER
product() {
  IDS+=("$1")
  NAME[$1]=$2 NEED[$1]=$3 CLI[$1]=$4 FROM[$1]=$5 SHA256[$1]=$6 LINK[$1]=$7 HINT[$1]=$8 OFFER[$1]=$9
}
# --- products ---
product cloudmail 'Cloudmail' 'Email on your own domains, with Gmail, iCloud Mail and HEY alongside' cloudmail \
  https://github.com/ferdousbhai/cloud-mail/releases/download/v0.8.3/install.sh \
  fccfd14360cee9308338b1f4c4e1739008370827ffe2a152dce7dd74c8ce99cb \
  'cloudmail account add icloud' 'Cloudmail: Gmail, HEY and mail on your own domains are added with: cloudmail init' ''
product cloud-calendar 'Cloud Calendar' 'iCloud, Google and HEY calendars together, with event notifications' cloud-calendar \
  https://github.com/ferdousbhai/cloud-calendar/releases/download/v0.3.3/install.sh \
  841711102bac05ac28100557231c406206e5a42c0869effc262017fb652965d0 \
  'cloud-calendar account add icloud' '' ''
product cloud-contacts 'Cloud Contacts' 'iCloud and Google contacts together, optionally mirrored between them' cloud-contacts \
  https://github.com/ferdousbhai/cloud-contacts/releases/download/v0.5.3/install.sh \
  e9ee0af84afe7edc85dc25941c86f59f3f0a22202d9eecca0e71f48ff2d4ceda \
  'cloud-contacts account add icloud' '' ''
product icloud 'iCloud for Omarchy' 'Apple Notes, Reminders, Photos and Find My as native apps, iCloud Drive as a synced folder, and Mail, Calendar and Contacts as commands, on one iCloud sign in' icloud-session \
  https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.17.0/install.sh \
  97c04ebbffc280d890f359247160e5ef1690d4f7112b26c6948297d5d0970858 \
  '' '' ''
product recall 'Recall' 'Search your documents, screenshots, photos, recordings and code by meaning, locally' recall \
  https://github.com/ferdousbhai/recall-for-omarchy/releases/download/v0.7.2/install.sh \
  dc0de2c3fe21d3ebdc2e38be77c77d0c4991b16fbdc042228d5a987ae7137781 \
  '' '' 'Add Recall? It adds search by meaning to these apps and to your files (about 865 MB of models).'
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

# One app, by its own installer, run only when it is the pinned file. That
# installer's first-setup questions are held back (Cloudmail's; the iCloud
# sign in comes last here), and it gets no input.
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
  CLOUDMAIL_NO_INIT=1 bash "$script" </dev/null || { rm -f "$script"; return 1; }
  rm -f "$script"
  # Omarchy's package helper skips a package it cannot find without failing.
  PATH="$PATH:/usr/bin" command -v "${CLI[$id]}" >/dev/null
}

signed_in() {
  as_user icloud-session status --quiet 2>/dev/null </dev/null | grep -q '"signed_in": *true'
}

# The sign in and each app's link to it, for the apps that installed. Done at
# a terminal; printed as commands otherwise.
set_up() {
  local id words later=() interactive=0 apple=0
  at_terminal && as_user true </dev/null 2>/dev/null && interactive=1

  for id in "$@"; do [[ -n ${LINK[$id]} || $id == icloud ]] && apple=1; done
  if (( apple )) && ! PATH="$PATH:/usr/bin" command -v icloud-session >/dev/null; then
    echo
    echo "To see your iCloud account in these apps, run this again with iCloud for Omarchy: it brings the iCloud sign in."
  elif (( apple )); then
    if (( interactive )) && ! signed_in; then
      echo
      echo "Sign in to iCloud: a window opens with Apple's own sign in page. Every app shares this one sign in."
      as_user icloud-session sign-in >/dev/null || true
    fi
    if (( interactive )) && signed_in; then
      echo "Signed in to iCloud."
      for id in "$@"; do
        [[ -n ${LINK[$id]} ]] || continue
        read -ra words <<<"${LINK[$id]}"
        # Fails when it is linked already, which is fine.
        if as_user "${words[@]}" </dev/null >/dev/null 2>&1; then
          echo "${NAME[$id]} now shows your iCloud account."
        fi
      done
    else
      later+=("icloud-session sign-in")
      for id in "$@"; do [[ -z ${LINK[$id]} ]] || later+=("${LINK[$id]}"); done
    fi
  fi

  if (( ${#later[@]} )); then
    echo
    echo "Left to do, as yourself (not root):"
    printf '  %s\n' "${later[@]}"
  fi
}

# Everything runs from main, called on the last line, so a file cut short
# runs nothing at all.
main() {
  local arg id all=0 yes=0 wanted=() installed=() failed=()
  for arg in "$@"; do
    case $arg in
      --all) all=1 ;;
      -y|--yes) yes=1 ;;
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
      elif (( ! yes )) && at_terminal && ! PATH="$PATH:/usr/bin" command -v "${CLI[$id]}" >/dev/null && offered "$id"; then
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

  (( ! ${#installed[@]} )) || set_up "${installed[@]}"

  echo
  if (( ${#installed[@]} )); then
    echo "Installed: $(for id in "${installed[@]}"; do printf '%s, ' "${NAME[$id]}"; done | sed 's/, $//')"
    for id in "${installed[@]}"; do [[ -z ${HINT[$id]} ]] || echo "  ${HINT[$id]}"; done
    echo "The apps are in the launcher (Super + Space). Updates arrive with the rest of the system: omarchy update"
  fi
  if (( ${#failed[@]} )); then
    echo "Did not install: $(for id in "${failed[@]}"; do printf '%s, ' "${NAME[$id]}"; done | sed 's/, $//')" >&2
    echo "Run this again to retry." >&2
    exit 1
  fi
}

main "$@"
