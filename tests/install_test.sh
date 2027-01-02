#!/usr/bin/env bash
# Run install.sh and the generated per-app installers for real, with
# pacman, pacman-key, curl and gpg stubbed, inside a user and mount
# namespace where /etc/pacman.conf, /etc/pacman.d and /root are scratch
# copies: nothing on this machine changes. Covers the default package
# lists, named packages, an unknown name, re-running (which brings installed
# apps up to date), the agent skill for the desktop user, a key whose pin is
# not its one primary, hook writes under sudo, a truncated download, the
# migration from the old [icloud-notes] repository, and
# install-everything.sh handing over to this tree's install.sh. First,
# outside the namespace, checks the syntax of every shell script and the
# add_signed_repo hash of install.sh and every generated installer, that
# the pages' install commands check install.sh and install-everything.sh
# before running them, and install-everything.sh on stand-ins for the
# installers it downloads (which change nothing, so they need no
# namespace); only the runs of install.sh itself are skipped where unprivileged
# namespaces are off.
set -euo pipefail
cd "$(dirname "$0")/.."
root="$PWD"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0
pipes_into_a_shell() { grep -nE '\|[[:space:]]*(sudo[[:space:]]+)?(ba|z)?sh([^[:alnum:]_-]|$)' "$1"; }
check() { # check <description> <command...>
  local what=$1
  shift
  if "$@"; then echo "ok $what"; else echo "FAIL $what"; fail=1; fi
}
not() { ! "$@"; }

if [[ ${ICLOUD_INSTALL_TEST_INNER:-} != 1 ]]; then
  # One file per call: `bash -n a b` parses only a and passes b to it as $1.
  for f in install.sh install-everything.sh packaging/PKGBUILD bin/build bin/build-packages bin/arch-run bin/check bin/collect-packages bin/dev-install bin/dev-uninstall bin/make-installers bin/qa bin/release bin/verify-release .githooks/pre-push; do
    bash -n "$f"
  done
  # Generated installers must preserve the reviewed repository setup.
  bin/make-installers "$work/dist" >/dev/null
  hash_of() { sed -n '/^# --- add_signed_repo (shared) ---$/,/^# --- end add_signed_repo ---$/p' "$1" | sed '1d;$d' | sha256sum | cut -d' ' -f1; }
  for f in install.sh "$work"/dist/install-*.sh; do
    check "add_signed_repo hash in $(basename "$f")" [ "$(hash_of "$f")" = "$(cat tests/add_signed_repo.sha256)" ]
  done
  if ((fail)); then
    echo "add_signed_repo drifted from its pinned hash: review the change and update tests/add_signed_repo.sha256" >&2
    exit 1
  fi
  # The install commands on every page run an installer only after checking it, as root and on bytes no one else
  # can touch: root downloads one release's install.sh (or install-everything.sh) into a file of its own, checks
  # the SHA-256 it must have (v<version>'s file when tagged, else this tree's; bin/release refuses a tag whose file
  # is another), and runs that same file. No page pipes a download into a shell, downloads an installer any other
  # way, or checks a file in the user's own folder that root then runs.
  sha=$(sha256sum install.sh | cut -d' ' -f1)
  everything_sha=$(sha256sum install-everything.sh | cut -d' ' -f1)
  pkg_version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
  has_git=0
  shallow=0
  if command -v git >/dev/null 2>&1 && [[ "$(git rev-parse --show-toplevel 2>/dev/null || true)" == "$PWD" ]]; then
    has_git=1
    [[ "$(git rev-parse --is-shallow-repository)" != true ]] || shallow=1
  fi
  semver_gt() {
    local -a a b
    local IFS=. i
    read -ra a <<< "$1"
    read -ra b <<< "$2"
    for ((i = 0; i < 3; i++)); do
      (( 10#${a[i]:-0} > 10#${b[i]:-0} )) && return 0
      (( 10#${a[i]:-0} < 10#${b[i]:-0} )) && return 1
    done
    return 1
  }
  expected_sha_for() {
    local file=$1 version=$2
    if (( has_git )) && git rev-parse -q --verify "refs/tags/v$version" >/dev/null 2>&1; then
      git show "v$version:$file" | sha256sum | cut -d' ' -f1
    elif (( has_git && ! shallow )) || { [[ -n $pkg_version ]] && semver_gt "$version" "$pkg_version"; }; then
      sha256sum "$file" | cut -d' ' -f1
    fi
  }
  release='^  curl -fsSLo "\$f" https://github\.com/ferdousbhai/icloud-for-omarchy/releases/download/v[0-9]+\.[0-9]+\.[0-9]+'
  download="$release/install\\.sh &&\$"
  download_everything="$release/install-everything\\.sh &&\$"
  unchecked_download() { grep -E 'curl.*install[a-z-]*\.sh' "$1" | grep -vE "$download|$download_everything"; }
  # Every download line is the middle of the one command that alone runs it: a root shell's file of its own before
  # it, and the check of the expected file, then that file run, after it.
  every_download_is_checked() { # <page> <file> <download line> <versions...>
    local page=$1 file=$2 dl=$3 v want
    shift 3
    for v; do
      want=$(expected_sha_for "$file" "$v")
      if [[ -n $want ]]; then
        download=$dl before="sudo bash -c 'f=\$(mktemp) && trap \"rm -f \$f\" EXIT &&" \
          check="  echo \"$want  \$f\" | sha256sum -c && bash \"\$f\"" awk '
          wanted { if ((index($0, ENVIRON["check"]) != 1) || $0 !~ /\x27$/ || (length($0) > length(ENVIRON["check"]) + 1 && substr($0, length(ENVIRON["check"]) + 1, 1) != " ")) bad = 1; wanted = 0 }
          $0 ~ ENVIRON["download"] { wanted = 1; if (last != ENVIRON["before"]) bad = 1 }
          { last = $0 }
          END { exit bad || wanted }' "$page" || return 1
      else
        download=$dl before="sudo bash -c 'f=\$(mktemp) && trap \"rm -f \$f\" EXIT &&" awk '
          wanted { if ($0 !~ /^  echo "[0-9a-f]{64}  \$f" \| sha256sum -c && bash "\$f"/) bad = 1; wanted = 0 }
          $0 ~ ENVIRON["download"] { wanted = 1; if (last != ENVIRON["before"]) bad = 1 }
          { last = $0 }
          END { exit bad || wanted }' "$page" || return 1
      fi
    done
  }
  named_in() { grep -E "$2" "$1" | sed 's|.*/download/v||; s|/install[a-z-]*\.sh &&$||' || true; }
  versions='' everything_versions=''
  for page in README.md ./*/README.md docs/*.md docs/skills/*/SKILL.md; do
    page_versions=$(named_in "$page" "$download")
    page_everything=$(named_in "$page" "$download_everything")
    check "$page pipes no download into a shell" not pipes_into_a_shell "$page"
    check "$page downloads no installer but a release's install.sh or install-everything.sh" not unchecked_download "$page"
    check "$page checks install.sh against its release SHA-256 before running it" every_download_is_checked "$page" install.sh "$download" $page_versions
    check "$page checks install-everything.sh against its release SHA-256 before running it" every_download_is_checked "$page" install-everything.sh "$download_everything" $page_everything
    versions+=$page_versions$'\n'
    everything_versions+=$page_everything$'\n'
  done
  # Nor does anything a command prints: the Rust sources (a full run; a crate's change alone does not run this).
  check "no Rust source pipes a download into a shell" not grep -rnE --include='*.rs' --exclude-dir=target --exclude-dir=dist --exclude-dir=.git \
    '\|[[:space:]]*(sudo[[:space:]]+)?(ba|z)?sh([^[:alnum:]_-]|$)' .
  for page in README.md docs/skills/icloud/SKILL.md; do
    check "$page has the checked install command" grep -qE "$download" "$page"
  done
  check "README.md has the checked command for install-everything.sh" grep -qE "$download_everything" README.md
  check "every page installs from the same release" [ "$(sort -u <<<"$versions" | grep -c .)" = 1 ]
  check "every page takes install-everything.sh from the same release" [ "$(sort -u <<<"$everything_versions" | grep -c .)" = 1 ]
  # Nor do the installers themselves, in a comment or in what they print.
  for f in install.sh "$work"/dist/install-*.sh bin/make-installers; do
    check "$(basename "$f") shows no download piped into a shell" not pipes_into_a_shell "$f"
  done
  if ((fail)); then
    echo "an install command is not, in one root shell: download a release's install.sh ($sha) or install-everything.sh ($everything_sha) to a file of its own, check that SHA-256, then run that file" >&2
    exit 1
  fi

  # install-everything.sh runs other installers as root, so each is one release's install.sh, held to
  # a SHA-256 written in the script. Its own icloud line matches the release the pages give.
  products() { sed -n '/^# --- products ---$/,/^# --- end products ---$/p' "$1" | sed '1d;$d'; }
  listed=()
  declare -A from pinned
  product() { listed+=("$1"); from[$1]=$5 pinned[$1]=$6; }
  eval "$(products install-everything.sh)"
  icloud_ver=$(sort -u <<<"$versions" | grep .)
  expected_icloud_pin=$(expected_sha_for install.sh "$icloud_ver")
  check "install-everything.sh lists the two products" [ "${listed[*]}" = "icloud recall" ]
  for id in "${listed[@]}"; do
    check "install-everything.sh takes $id's installer from one release, never the latest" \
      grep -qxE 'https://github\.com/ferdousbhai/[a-z0-9-]+/releases/download/v[0-9]+\.[0-9]+\.[0-9]+/install\.sh' <<<"${from[$id]}"
    check "install-everything.sh pins a SHA-256 for $id's installer" grep -qxE '[0-9a-f]{64}' <<<"${pinned[$id]}"
  done
  if [[ -n $expected_icloud_pin ]]; then
    check "its icloud line matches v$icloud_ver's install.sh" [ "${pinned[icloud]}" = "$expected_icloud_pin" ]
  fi
  check "its icloud line is the release the pages install from" \
    [ "${from[icloud]}" = "https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v$icloud_ver/install.sh" ]
  check "install-everything.sh downloads in one place" [ "$(grep -v '^ *#' install-everything.sh | grep -c 'curl')" = 1 ]
  check "install-everything.sh runs a script in one place" [ "$(grep -v '^ *#' install-everything.sh | grep -cE '(^|[[:space:];|&(])(bash|sh|source|eval) ')" = 1 ]
  check "install-everything.sh pipes no download into a shell" not pipes_into_a_shell install-everything.sh

  # The same script on a table of stand-ins: each "installer" says it ran and leaves its command on
  # PATH, and curl hands out whatever $served holds. Nothing here touches the system.
  e="$work/everything"
  served="$e/served"
  mkdir -p "$e/bin" "$e/cli" "$served"
  export EVERYTHING_LOG="$e/log" EVERYTHING_CLI="$e/cli" EVERYTHING_SERVED="$served"
  cat >"$e/bin/curl" <<'STUB'
#!/bin/sh
# curl -fsSL <address> -o <file>
echo "curl $2" >>"$EVERYTHING_LOG"
id=${2#https://stand-in.invalid/}
cp "$EVERYTHING_SERVED/${id%/install.sh}.sh" "$4" 2>/dev/null || exit 22
STUB
  printf '#!/bin/sh\nexit 0\n' >"$e/bin/pacman"
  # Every command a stand-in leaves behind says how it was called. icloud is signed in once
  # `auth sign-in` ran.
  cat >"$e/command" <<'STUB'
#!/bin/sh
echo "$(basename "$0") $*" >>"$EVERYTHING_LOG"
case "$(basename "$0") $1 $2" in
  'icloud auth sign-in') touch "$EVERYTHING_CLI/.signed-in" ;;
  'icloud auth status') [ -e "$EVERYTHING_CLI/.signed-in" ] && echo '{"signed_in": true}' || echo '{"signed_in": false}' ;;
esac
STUB
  chmod 755 "$e/bin/"* "$e/command"
  serve() { # the stand-in installers, as first published
    local id
    for id in icloud recall; do
      cat >"$served/$id.sh" <<STUB
#!/bin/bash
[ -t 0 ] && input=terminal || input=none
if [ \$# -gt 0 ]; then
  echo "ran $id input=\$input args=\$*" >>"\$EVERYTHING_LOG"
else
  echo "ran $id input=\$input" >>"\$EVERYTHING_LOG"
fi
[[ \${STAND_IN_LEAVES_NOTHING:-} == $id ]] || cp "$e/command" "\$EVERYTHING_CLI/$([[ $id == icloud ]] && echo icloud || echo "stand-in-$id")"
STUB
    done
  }
  # install-everything.sh with the stand-ins as its products, pinned to what serve wrote.
  stand_in_copy() {
    local id
    serve
    {
      sed '/^# --- products ---$/q' install-everything.sh
      for id in icloud recall; do
        printf 'product %s %q %q %s %s %q %q\n' "$id" "Stand-in $id" "what $id is for" \
          "$([[ $id == icloud ]] && echo icloud || echo "stand-in-$id")" "https://stand-in.invalid/$id/install.sh" \
          "$([[ $id == "${UNPINNED:-}" ]] || sha256sum <"$served/$id.sh" | cut -d' ' -f1)" \
          "$([[ $id != recall ]] || echo 'Add the stand-in extra?')"
      done
      sed -n '/^# --- end products ---$/,$p' install-everything.sh
    } >"$e/install-everything.sh"
    rm -rf "$EVERYTHING_LOG" "$e/cli" "$e/tmp"
    mkdir "$e/cli" "$e/tmp"
  }
  # Run it with no terminal: its status in $status, everything it said in $e/out.
  everything() {
    status=0
    TMPDIR="$e/tmp" PATH="$e/cli:$e/bin:$PATH" bash "$e/install-everything.sh" "$@" </dev/null >"$e/out" 2>&1 || status=$?
  }
  ran() { grep -o '^ran [a-z-]*' "$EVERYTHING_LOG" 2>/dev/null | cut -d' ' -f2 | tr '\n' ' ' | sed 's/ $//'; }

  stand_in_copy
  everything
  check "everything: without a terminal it installs every app, and no optional extra" [ "$(ran)" = "icloud" ]
  check "everything: it succeeds" [ "$status" = 0 ]
  check "everything: without a terminal nothing is asked" not grep -q 'Add the stand-in extra' "$e/out"
  check "everything: without a terminal nobody is signed in" not grep -q '^icloud auth sign-in' "$EVERYTHING_LOG"
  check "everything: the sign in is left as a command" grep -qx '  icloud auth sign-in' "$e/out"
  check "everything: an installer gets no input" [ "$(grep -c '^ran .* input=none$' "$EVERYTHING_LOG")" = 1 ]
  check "everything: every download is one pinned address" [ "$(grep -c '^curl https://stand-in.invalid/[a-z-]*/install.sh$' "$EVERYTHING_LOG")" = "$(grep -c '^curl' "$EVERYTHING_LOG")" ]

  # Another file at a pinned address is not run: that app stops there, and says so; the rest go on.
  stand_in_copy
  echo 'echo "changed since it was pinned"' >>"$served/icloud.sh"
  everything --all
  check "a wrong hash: that installer is not run" [ "$(ran)" = "recall" ]
  check "a wrong hash: it says which file and why" grep -qxF 'https://stand-in.invalid/icloud/install.sh is not the file expected (its SHA-256 differs); not running it.' "$e/out"
  check "a wrong hash: it names the app that did not install" grep -qx 'Did not install: Stand-in icloud' "$e/out"
  check "a wrong hash: the app is not counted as installed" not grep -q '^Installed: .*icloud' "$e/out"
  check "a wrong hash: no sign in is offered" not grep -q 'icloud auth sign-in' "$e/out"
  check "a wrong hash: the run fails" [ "$status" = 1 ]
  check "a wrong hash: the download is not left behind" [ -z "$(ls -A "$e/tmp")" ]

  # Fail closed: a product with no SHA-256 is not even downloaded.
  UNPINNED=recall stand_in_copy
  everything --all
  check "no pin: nothing is downloaded for that app" not grep -q '^curl https://stand-in.invalid/recall/' "$EVERYTHING_LOG"
  check "no pin: that installer is not run" [ "$(ran)" = "icloud" ]
  check "no pin: the run fails" [ "$status" = 1 ]

  stand_in_copy
  rm "$served/recall.sh"
  everything --all
  check "a failed download: that app did not install, the rest did" [ "$status $(ran)" = "1 icloud" ]
  check "a failed download: it says so" grep -qxF 'Could not download https://stand-in.invalid/recall/install.sh' "$e/out"

  # Omarchy's package helper passes over a package it cannot find: an installer that ran is not enough.
  stand_in_copy
  STAND_IN_LEAVES_NOTHING=recall everything --all
  check "an installer that leaves no command: the app did not install" grep -qx 'Did not install: Stand-in recall' "$e/out"

  stand_in_copy
  everything recall
  check "everything: named apps alone are installed" [ "$status $(ran)" = "0 recall" ]
  check "everything: without iCloud for Omarchy no sign in is asked for" not grep -q 'icloud auth sign-in' "$e/out"
  stand_in_copy
  everything --all
  check "everything: --all adds the optional extras" [ "$status $(ran)" = "0 icloud recall" ]
  stand_in_copy
  everything --with-skill --pin-release icloud
  check "everything: --with-skill and --pin-release pass through" grep -qx 'ran icloud input=none args=--with-skill --pin-release' "$EVERYTHING_LOG"
  stand_in_copy
  everything icloud nope
  check "everything: an unknown app exits 1 and installs nothing" [ "$status $(ran)" = "1 " ]
  everything --nope
  check "everything: an unknown option exits 1 and installs nothing" [ "$status $(ran)" = "1 " ]
  check "everything: neither downloaded anything" [ ! -e "$EVERYTHING_LOG" ]

  # A file cut short runs nothing.
  stand_in_copy
  sed -i '/^main "\$@"$/d' "$e/install-everything.sh"
  everything
  check "a truncated install-everything.sh runs nothing" [ ! -e "$EVERYTHING_LOG" ]

  # At a terminal (a pseudo-terminal of `script`), as the desktop user: the extra is asked about, then
  # one sign in. Not as root, where the commands would be the desktop
  # user's own and not the stand-ins. gum would ask in its own way, so PATH holds only what is needed.
  if (( EUID != 0 )) && script=$(command -v script); then
    stand_in_copy
    mkdir -p "$e/tools"
    for tool in bash sh mktemp sha256sum cut rm sed id grep head ls cp cat basename touch tr; do
      ln -sf "$(command -v "$tool")" "$e/tools/$tool"
    done
    echo y | PATH="$e/cli:$e/bin:$e/tools" "$script" -qec "bash $e/install-everything.sh" /dev/null >"$e/out" 2>&1 || true
    check "at a terminal: the optional extra is asked about" grep -q 'Add the stand-in extra? \[y/N\]' "$e/out"
    check "at a terminal: a yes installs it" [ "$(ran)" = "icloud recall" ]
    check "at a terminal: one sign in" [ "$(grep -c '^icloud auth sign-in$' "$EVERYTHING_LOG")" = 1 ]
    check "at a terminal: it says it is signed in" grep -q '^Signed in to iCloud\.' "$e/out"
    check "at a terminal: nothing is left to do" not grep -q 'Left to do' "$e/out"
    stand_in_copy
    echo n | PATH="$e/cli:$e/bin:$e/tools" "$script" -qec "bash $e/install-everything.sh --yes" /dev/null >"$e/out" 2>&1 || true
    check "at a terminal: --yes asks nothing and leaves the extra out" [ "$(ran) $(grep -c 'Add the stand-in extra' "$e/out")" = "icloud 0" ]
    stand_in_copy
    mkdir -p "$e/home/.local/bin"
    printf '#!/bin/sh\nexit 0\n' >"$e/home/.local/bin/stand-in-recall"
    chmod +x "$e/home/.local/bin/stand-in-recall"
    echo y | HOME="$e/home" PATH="$e/cli:$e/bin:$e/tools" "$script" -qec "bash $e/install-everything.sh" /dev/null >"$e/out" 2>&1 || true
    check "at a terminal: recall in ~/.local/bin skips Add Recall prompt" [ "$(ran) $(grep -c 'Add the stand-in extra' "$e/out")" = "icloud 0" ]
  else
    echo "note install_test: no pseudo-terminal to run install-everything.sh at (script), or running as root" >&2
  fi
  if ((fail)); then
    echo "FAIL install_test: install-everything.sh" >&2
    exit 1
  fi
  if ! unshare -rm true 2>/dev/null; then
    echo "skip install_test: unprivileged user namespaces are unavailable" >&2
    exit 0
  fi
  rm -rf "$work"
  # With subordinate uids the namespace has a desktop user to switch to, so
  # the sudo case drops privileges for real.
  if unshare --map-auto --map-root-user -m true 2>/dev/null; then
    exec env ICLOUD_INSTALL_TEST_INNER=1 ICLOUD_INSTALL_TEST_UIDS=1 \
      unshare --map-auto --map-root-user -m "$root/tests/install_test.sh"
  fi
  echo "note install_test: no subordinate uids, so the sudo case runs as root" >&2
  exec env ICLOUD_INSTALL_TEST_INNER=1 unshare -rm "$root/tests/install_test.sh"
fi

# Ubuntu CI has no pacman mount targets. Prepare a scratch /etc inside the
# private mount namespace while preserving account lookups used by hooks.
if [[ ! -f /etc/pacman.conf || ! -d /etc/pacman.d ]]; then
  mkdir -p "$work/etc/pacman.d"
  for name in passwd group nsswitch.conf; do
    [[ ! -f /etc/$name ]] || cp "/etc/$name" "$work/etc/$name"
  done
  touch "$work/etc/pacman.conf"
  mount --bind "$work/etc" /etc
fi

# Stubs: pacman logs its arguments, curl "downloads" an empty key, gpg
# reports the pinned fingerprint for it.
mkdir -p "$work/bin"
cat >"$work/bin/pacman" <<'STUB'
#!/bin/sh
echo "pacman $*" >>"$PACMAN_LOG"
# An installed package, when a case sets one. Like pacman, a name another installed package provides
# (PACMAN_PROVIDES, "name=package" pairs) is answered with that package; -Qq says only its name.
case "$1" in
  -Q|-Qq)
      name=$2
      for pair in $PACMAN_PROVIDES; do
        if [ "${pair%%=*}" = "$2" ] && case " $PACMAN_INSTALLED " in *" ${pair#*=} "*) true ;; *) false ;; esac; then
          name=${pair#*=}
        fi
      done
      if [ -n "$PACMAN_INSTALLED" ]; then
        case " $PACMAN_INSTALLED " in *" $name "*) version=0.11.1-1 ;; *) exit 1 ;; esac
      else
        [ -n "$PACMAN_HAVE" ] && version=$PACMAN_HAVE || exit 1
      fi
      if [ "$1" = -Qq ]; then echo "$name"; else echo "$name $version"; fi ;;
esac
exit 0
STUB
# The command the packages bring, asked for its skill: it says how it was called and in whose home (where
# whoever runs it may write to the log), leaves the skill's folder in that home as the real one does, and
# refuses when a case says so (a skill of that name it did not install).
cat >"$work/bin/icloud" <<'STUB'
#!/bin/sh
echo "icloud $* HOME=$HOME" 2>/dev/null >>"$PACMAN_LOG" || true
[ -z "$SKILL_REFUSED" ] || exit 1
mkdir -p "$HOME/.agents/skills/icloud"
STUB
cat >"$work/bin/omarchy-pkg-add" <<'STUB'
#!/bin/sh
echo "omarchy-pkg-add $*" >>"$PACMAN_LOG"
STUB
cat >"$work/bin/pacman-key" <<'STUB'
#!/bin/sh
exit 0
STUB
# A release's install.sh is the file $SERVED_INSTALLER names; anything else (the key) is empty.
cat >"$work/bin/curl" <<'STUB'
#!/bin/sh
echo "curl $*" >>"$CURL_LOG"
from=/dev/null
for argument; do
  case $argument in */icloud-for-omarchy/releases/download/v*/install.sh) from=$SERVED_INSTALLER ;; esac
done
while [ $# -gt 0 ]; do [ "$1" = -o ] && cat "$from" >"$2"; shift; done
STUB
# Keep existing x86 regression cases deterministic on native ARM hosts.
cat >"$work/bin/uname" <<'STUB'
#!/bin/sh
echo x86_64
STUB
fingerprint=$(sed -n 's/^SIGNING_KEY_FINGERPRINT=//p' install.sh)
printf 'pub:u:255:22:A89CA1A6A1E74251:1:::::scESC::::::23::0:\nfpr:::::::::%s:\n' "$fingerprint" >"$work/key.colons"
# gpg lists whatever $GPG_COLONS holds: by default the pinned primary key.
printf '#!/bin/sh\ncat "$GPG_COLONS"\n' >"$work/bin/gpg"
chmod 755 "$work/bin/"*
# The home is the scratch /root: nothing here can reach the home of whoever runs the test.
export HOME=/root
export PATH="$work/bin:$PATH" PACMAN_LOG="$work/pacman.log" CURL_LOG="$work/curl.log" SUDO_USER=root GPG_COLONS="$work/key.colons"
bin/make-installers "$work/dist" >/dev/null

# A fresh scratch /etc and /root for each scenario.
setup() {
  local s="$work/scene"
  umount -q /etc/pacman.conf /etc/pacman.d /root 2>/dev/null || true
  rm -rf "$s" "$PACMAN_LOG" "$CURL_LOG"
  mkdir -p "$s/pacman.d" "$s/root/.config/omarchy/hooks/pre-refresh-pacman.d"
  printf '[options]\nArchitecture = auto\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n' >"$s/pacman.conf"
  mount --bind "$s/pacman.conf" /etc/pacman.conf
  mount --bind "$s/pacman.d" /etc/pacman.d
  mount --bind "$s/root" /root
  touch "$CURL_LOG"
}
hooks=/root/.config/omarchy/hooks/pre-refresh-pacman.d
# What the last install asked for, whichever way it installed (omarchy-pkg-add on Omarchy).
installed() { grep -E '^(pacman -Syu|omarchy-pkg-add) ' "$PACMAN_LOG" | tail -1 | sed -E 's/^(pacman -Syu --needed --noconfirm|omarchy-pkg-add) //'; }
count_include() { grep -cxF "Include = /etc/pacman.d/$1.conf" /etc/pacman.conf || true; }
# pacman.conf as ARM's update helper leaves it: without the [omarchy] block.
without_omarchy() { awk '/^[[:space:]]*\[/ { omit = ($0 ~ /^[[:space:]]*\[omarchy\][[:space:]]*(#.*)?$/) } !omit { print }' /etc/pacman.conf; }

release_tag=$(sed -n 's/^RELEASE_TAG=//p' install.sh)
setup
bash install.sh >"$work/out" 2>&1
check "install.sh with no arguments installs every app" [ "$(installed)" = "icloud-notes icloud-photos icloud-findmy icloud-drive icloud-reminders icloud-mail icloud-contacts icloud-calendar" ]
check "initial key fetch uses the pinned release" grep -q "releases/download/$release_tag/icloud-for-omarchy-signing-key.asc" "$CURL_LOG"
check "the repository config switches to latest for ongoing updates" grep -qx 'Server = https://github.com/ferdousbhai/icloud-for-omarchy/releases/latest/download' /etc/pacman.d/icloud-for-omarchy.conf
check "the Include line is added" [ "$(count_include icloud-for-omarchy)" = 1 ]
check "the Omarchy hook is installed" [ -x "$hooks/icloud-for-omarchy" ]
check "Notes' background sync is mentioned" grep -q 'Background sync' "$work/out"
check "Reminders' notifications are mentioned" grep -q 'Reminder notifications' "$work/out"
check "Contacts is said to be in the app launcher" grep -qx 'Launch "Contacts" from the app launcher (Super + Space).' "$work/out"
check "by default, the agent skill is not installed" not grep -q '^icloud skill install' "$PACMAN_LOG"
check "by default, the skill dir is not created" [ ! -d /root/.agents/skills/icloud ]
check "by default, the opt-in hint is printed" grep -qx 'Optional coding-agent skill: icloud skill install' "$work/out"
bash install.sh --with-skill >"$work/out" 2>&1
check "re-running keeps one Include line" [ "$(count_include icloud-for-omarchy)" = 1 ]
check "on Omarchy it installs with omarchy-pkg-add" grep -q '^omarchy-pkg-add icloud-notes' "$PACMAN_LOG"
check "on Omarchy it never runs pacman -Syu (Omarchy's update guard aborts it)" not grep -q '^pacman -Syu' "$PACMAN_LOG"
check "on Omarchy an app that was already installed is brought to the repository's version" [ "$(grep -A1 '^omarchy-pkg-add ' "$PACMAN_LOG" | tail -1)" = "pacman -S --needed --noconfirm icloud-notes icloud-photos icloud-findmy icloud-drive icloud-reminders icloud-mail icloud-contacts icloud-calendar" ]
check "--with-skill installs the agent skill once, in the desktop user's home" [ "$(grep -c '^icloud ' "$PACMAN_LOG")/$(grep -cx 'icloud skill install HOME=/root' "$PACMAN_LOG")" = 1/1 ]
check "the skill is in that home" [ -d /root/.agents/skills/icloud ]
check "and it says so, with the way to take it out" grep -qx 'Coding agents have the icloud skill (take it out with: icloud skill remove)' "$work/out"
setup
mkdir -p /root/.agents/skills/icloud
printf '# icloud skill\n' >/root/.agents/skills/icloud/SKILL.md
bash install.sh >"$work/out" 2>&1
check "with existing skill, opt-in hint is omitted" not grep -qx 'Optional coding-agent skill: icloud skill install' "$work/out"
setup
bash install.sh --pin-release icloud-notes >/dev/null 2>&1
check "--pin-release keeps the repository pinned to this release" grep -qx "Server = https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/$release_tag" /etc/pacman.d/icloud-for-omarchy.conf
setup
bash install.sh >"$work/out" 2>&1
check "nothing it prints pipes a download into a shell" not pipes_into_a_shell "$work/out"
check "the one command line is said, with its help" [ "$(grep -c 'from a terminal: icloud --help$' "$work/out")" = 1 ]
check "nothing sends anyone to Cloud Contacts: iCloud Contacts is this suite's again" not grep -q 'ferdousbhai/cloud-contacts' "$work/out"
check "where nothing icloud replaces is installed, nothing is removed" not grep -q '^pacman -R' "$PACMAN_LOG"
check "nor is the Contacts app said to be gone" not grep -q 'Contacts app' "$work/out"
# A machine of earlier releases: icloud-session, and the Contacts window of releases 0.11 to 0.12. pacman would answer
# its own "Remove icloud-session?" with no, so it goes first, before anything is installed. icloud-contacts is that
# window's package again: it stays, and is brought up to date with the rest.
setup
PACMAN_INSTALLED='icloud-session icloud-contacts icloud-notes' bash install.sh >"$work/out" 2>&1
check "what icloud replaces is removed first" [ "$(grep -m1 -E '^(pacman -R|pacman -S |omarchy-pkg-add)' "$PACMAN_LOG")" = "pacman -Rdd --noconfirm icloud-session" ]
check "and said" grep -qx 'Removing what icloud replaces: icloud-session' "$work/out"
check "the old Contacts window is not removed" not grep -qE '^pacman -R.*icloud-contacts' "$PACMAN_LOG"
check "then the apps install, Contacts with them" [ "$(installed)" = "icloud-notes icloud-photos icloud-findmy icloud-drive icloud-reminders icloud-mail icloud-contacts icloud-calendar" ]
check "nothing says the Contacts app is gone" not grep -q 'Contacts app' "$work/out"
setup
PACMAN_INSTALLED='icloud-session icloud-notes' bash install.sh icloud-notes >"$work/out" 2>&1
check "icloud-session alone is removed alone" grep -qx 'pacman -Rdd --noconfirm icloud-session' "$PACMAN_LOG"
# A machine of later releases: icloud is installed, and provides icloud-session. pacman -Q icloud-session
# answers with icloud, but there is no icloud-session to remove, and pacman -R icloud-session would fail.
setup
PACMAN_INSTALLED='icloud icloud-notes' PACMAN_PROVIDES='icloud-session=icloud' bash install.sh >"$work/out" 2>&1
check "icloud providing icloud-session is not taken for it" not grep -q '^pacman -R' "$PACMAN_LOG"
check "nor said to be replaced" not grep -q 'Removing what icloud replaces' "$work/out"
check "and the apps install" [ "$(installed)" = "icloud-notes icloud-photos icloud-findmy icloud-drive icloud-reminders icloud-mail icloud-contacts icloud-calendar" ]
PACMAN_HAVE=0.11.1-1 bash install.sh icloud-notes >"$work/out" 2>&1
check "named apps alone are brought up to date" [ "$(grep '^pacman -S ' "$PACMAN_LOG" | tail -1)" = "pacman -S --needed --noconfirm icloud-notes" ]
# A skill of that name icloud did not write is refused by it: said, and nothing stops.
status=0
SKILL_REFUSED=1 bash install.sh --with-skill icloud-notes >"$work/out" 2>&1 || status=$?
check "a refused skill does not fail the install" [ "$status $(installed)" = "0 icloud-notes" ]
check "a refused skill is said, with the command that says why" grep -qx 'The agent skill was not installed. To see why: icloud skill install' "$work/out"
check "a refused skill is not said to be installed" not grep -q 'Coding agents have' "$work/out"
status=0
bash install.sh icloud-tasks >/dev/null 2>&1 || status=$?
check "a package the suite does not have is refused" [ "$status" = 1 ]

# ARM's update helper removes the old [omarchy] block before appending
# a restricted replacement. A trailing Include must survive that rewrite.
setup
printf '\n[omarchy]\nServer = old\nInclude = /etc/pacman.d/icloud-for-omarchy.conf\n' >> /etc/pacman.conf
bash install.sh icloud-notes >/dev/null 2>&1
without_omarchy > "$work/arm.conf"
check "repository Include survives ARM source replacement" grep -qxF 'Include = /etc/pacman.d/icloud-for-omarchy.conf' "$work/arm.conf"
check "moving an existing Include keeps one copy" [ "$(count_include icloud-for-omarchy)" = 1 ]
# The installed hook must restore the same placement after a config reset.
printf '[options]\n[omarchy]\nServer = old\n' > /etc/pacman.conf
bash "$hooks/icloud-for-omarchy"
without_omarchy > "$work/arm.conf"
check "refresh hook Include survives ARM source replacement" grep -qxF 'Include = /etc/pacman.d/icloud-for-omarchy.conf' "$work/arm.conf"

# Plain Arch: no Omarchy commands anywhere on PATH, so one pacman -Syu transaction.
setup
mkdir -p "$work/plain"
cp "$work/bin/pacman" "$work/bin/pacman-key" "$work/bin/curl" "$work/bin/gpg" "$work/bin/uname" "$work/bin/icloud" "$work/plain/"
for tool in bash sh sed grep mktemp mkdir rm tee id getent cut install chown chmod mv cat env dirname basename tr sort head tail awk cmp; do
  ln -sf "$(command -v "$tool")" "$work/plain/$tool"
done
PATH="$work/plain" bash install.sh --with-skill >"$work/plain.out" 2>&1 || true
check "without Omarchy it installs in one pacman -Syu" grep -qx 'pacman -Syu --needed --noconfirm icloud-notes icloud-photos icloud-findmy icloud-drive icloud-reminders icloud-mail icloud-contacts icloud-calendar' "$PACMAN_LOG"
check "without Omarchy that one transaction is the only install" not grep -q '^pacman -S ' "$PACMAN_LOG"
check "without Omarchy --with-skill installs the agent skill too" grep -qx 'icloud skill install HOME=/root' "$PACMAN_LOG"

# Reminders last: the checks after the loop read its output.
for app in notes photos findmy drive mail contacts calendar reminders; do
  setup
  bash "$work/dist/install-$app.sh" >"$work/out" 2>&1
  check "install-$app.sh installs only icloud-$app" [ "$(installed)" = "icloud-$app" ]
  check "install-$app.sh brings only icloud-$app up to date" [ "$(grep '^pacman -S ' "$PACMAN_LOG")" = "pacman -S --needed --noconfirm icloud-$app" ]
  check "install-$app.sh leaves agent skill opt-in by default" not grep -q '^icloud skill install' "$PACMAN_LOG"
  check "install-$app.sh prints nothing piped into a shell" not pipes_into_a_shell "$work/out"
done
check "install-reminders.sh does not start Notes' sync" not grep -q 'Background sync' "$work/out"
check "install-reminders.sh starts its notifications" grep -q 'Reminder notifications' "$work/out"
setup
bash "$work/dist/install-findmy.sh" >"$work/out" 2>&1
check "install-findmy.sh starts neither timer" not grep -qE 'Background sync|Reminder notifications' "$work/out"
setup
bash "$work/dist/install-mail.sh" >"$work/out" 2>&1
check "install-mail.sh says where Mail is" grep -qx 'Launch "Mail" from the app launcher (Super + Space).' "$work/out"
check "install-mail.sh starts neither timer" not grep -qE 'Background sync|Reminder notifications' "$work/out"

setup
bash "$work/dist/install-photos.sh" icloud icloud-notes >/dev/null 2>&1
check "named packages override the default" [ "$(installed)" = "icloud icloud-notes" ]

setup
status=0
bash install.sh icloud-nope >/dev/null 2>&1 || status=$?
check "an unknown package exits 1" [ "$status" = 1 ]
check "an unknown package changes nothing" [ ! -e /etc/pacman.d/icloud-for-omarchy.conf ]

# The pin names the primary key: as a subkey's fingerprint, or next to a
# second primary key, it is refused before anything changes.
other=0123456789ABCDEF0123456789ABCDEF01234567
printf 'pub:u:255:22:89ABCDEF01234567:1:::::scESC::::::23::0:\nfpr:::::::::%s:\n' "$other" >"$work/other.colons"
printf 'sub:u:255:18:A89CA1A6A1E74251:1::::::e::::::23:\nfpr:::::::::%s:\n' "$fingerprint" >"$work/sub.colons"
cat "$work/other.colons" "$work/sub.colons" >"$work/subkey.colons"
cat "$work/key.colons" "$work/other.colons" >"$work/bundled.colons"
for listing in subkey bundled; do
  setup
  status=0
  GPG_COLONS="$work/$listing.colons" bash install.sh >"$work/out" 2>&1 || status=$?
  check "a key file with the pin as a $listing key is refused" [ "$status" != 0 ]
  check "a $listing key file changes nothing" [ ! -e /etc/pacman.d/icloud-for-omarchy.conf ]
done

# A link planted at the hook path is replaced, not written through.
setup
echo outside >"$work/outside"
ln -s "$work/outside" "$hooks/icloud-for-omarchy"
bash install.sh icloud-notes >/dev/null 2>&1
check "a planted hook symlink is not written through" [ "$(cat "$work/outside")" = outside ]
check "the hook replaces the planted symlink" not [ -L "$hooks/icloud-for-omarchy" ]
check "the replacement hook is executable" [ -x "$hooks/icloud-for-omarchy" ]

# Under sudo, everything in the desktop user's home happens as that user.
# The home sits under /root, the scenario's world-readable mount, so the
# user can reach it.
desk=/root/desk
desk_hooks="$desk/.config/omarchy/hooks/pre-refresh-pacman.d"
{ cat /etc/passwd; echo "desk:x:4242:4242::$desk:/bin/sh"; } >"$work/passwd"
mount --bind "$work/passwd" /etc/passwd
# Logs the call, then runs the command as the user where the namespace has
# uids to switch to, and as root where it has not.
cat >"$work/bin/runuser" <<'STUB'
#!/bin/sh
echo "runuser $*" >>"$PACMAN_LOG"
uid=$(id -u "$2")
shift 3
[ "${ICLOUD_INSTALL_TEST_UIDS:-}" = 1 ] || exec "$@"
exec setpriv --reuid="$uid" --regid="$uid" --clear-groups "$@"
STUB
chmod 755 "$work/bin/runuser"
# The user runs the stand-in for `icloud` from the test's own folder, never a command this machine has.
chmod 711 "$work"
for planted in file link; do
  setup
  chmod 755 /root
  mkdir -p "$desk_hooks"
  touch "$desk_hooks/icloud-notes"
  echo outside >"$work/outside"
  [[ $planted == file ]] || ln -s "$work/outside" "$desk_hooks/icloud-for-omarchy"
  [[ ${ICLOUD_INSTALL_TEST_UIDS:-} != 1 ]] || chown -R 4242:4242 "$desk"
  status=0
  SUDO_USER=desk bash install.sh --with-skill icloud-photos >"$work/out" 2>&1 || status=$?
  check "under sudo ($planted) the install succeeds" [ "$status" = 0 ]
  check "under sudo ($planted) the packages are installed" [ "$(installed)" = icloud-photos ]
  check "under sudo ($planted) the user's hook is in place" [ -x "$desk_hooks/icloud-for-omarchy" ]
  check "under sudo ($planted) the hook is a file, not a link" not [ -L "$desk_hooks/icloud-for-omarchy" ]
  check "under sudo ($planted) nothing is written through a link" [ "$(cat "$work/outside")" = outside ]
  check "under sudo ($planted) the user's old hook is removed" [ ! -e "$desk_hooks/icloud-notes" ]
  if [[ ${ICLOUD_INSTALL_TEST_UIDS:-} == 1 ]]; then
    check "under sudo ($planted) the hook belongs to the user" [ "$(stat -c %u "$desk_hooks/icloud-for-omarchy")" = 4242 ]
  fi
  check "under sudo ($planted) root makes the user's hook directory as the user" grep -qxF "runuser -u desk -- mkdir -p $desk_hooks" "$PACMAN_LOG"
  check "under sudo ($planted) root writes the user's hook as the user" grep -qF "runuser -u desk -- bash -c " "$PACMAN_LOG"
  check "under sudo ($planted) root removes the user's old hook as the user" grep -qxF "runuser -u desk -- rm -f $desk_hooks/icloud-notes" "$PACMAN_LOG"
  check "under sudo ($planted) root installs the agent skill as the user" grep -qE "^runuser -u desk -- env HOME=$desk PATH=[^ ]* icloud skill install\$" "$PACMAN_LOG"
  check "under sudo ($planted) the agent skill goes to the user's home, not root's" [ "$(ls -d /root/.agents/skills/icloud "$desk/.agents/skills/icloud" 2>/dev/null)" = "$desk/.agents/skills/icloud" ]
  if [[ ${ICLOUD_INSTALL_TEST_UIDS:-} == 1 ]]; then
    check "under sudo ($planted) the agent skill belongs to the user" [ "$(stat -c %u "$desk/.agents/skills/icloud")" = 4242 ]
  fi
done
rm "$work/bin/runuser"
umount /etc/passwd

# Migration: the released [icloud-notes] (conf, Include, hook).
setup
printf '[icloud-notes]\nServer = x\n' >/etc/pacman.d/icloud-notes.conf
printf '\nInclude = /etc/pacman.d/icloud-notes.conf\n' >>/etc/pacman.conf
touch "$hooks/icloud-notes" "$hooks/unrelated"
touch /etc/pacman.d/unrelated.conf
bash install.sh icloud-notes >"$work/out" 2>&1
check "migration: no [icloud-notes] Include left" [ "$(count_include icloud-notes)" = 0 ]
check "migration: no icloud-notes.conf left" [ ! -e /etc/pacman.d/icloud-notes.conf ]
check "migration: no icloud-notes hook left" [ ! -e "$hooks/icloud-notes" ]
check "migration: [icloud-for-omarchy] is in place" [ "$(count_include icloud-for-omarchy)" = 1 ]
check "migration: the new hook is in place" [ -x "$hooks/icloud-for-omarchy" ]
check "migration: other repositories and hooks are kept" grep -qxF 'Include = /etc/pacman.d/mirrorlist' /etc/pacman.conf
check "migration: unrelated pacman.d files are kept" [ -e /etc/pacman.d/unrelated.conf ]
check "migration: unrelated hooks are kept" [ -e "$hooks/unrelated" ]
check "migration: says what it removed" grep -q 'Removing the old \[icloud-notes\] repository' "$work/out"
check "migration: then installs" [ "$(installed)" = "icloud-notes" ]

# A file cut short anywhere runs nothing.
setup
sed '/^ *echo "Installing /,$d' install.sh >"$work/truncated.sh"
bash "$work/truncated.sh" >/dev/null 2>&1 || true
check "a truncated installer changes nothing" [ ! -e /etc/pacman.d/icloud-for-omarchy.conf ]
check "a truncated installer runs no pacman" [ ! -e "$PACMAN_LOG" ]

# install-everything.sh as it is, handing over to its pinned install.sh (vX's when tagged, else this tree's).
setup
icloud_pin_ver=$(sed -n 's|.*/icloud-for-omarchy/releases/download/v\([0-9.]*\)/install\.sh.*|\1|p' install-everything.sh | head -n 1)
served_icloud="$root/install.sh"
if git rev-parse -q --verify "refs/tags/v$icloud_pin_ver" >/dev/null 2>&1; then
  git show "v$icloud_pin_ver:install.sh" >"$work/served-icloud.sh"
  served_icloud="$work/served-icloud.sh"
fi
status=0
SERVED_INSTALLER="$served_icloud" bash install-everything.sh icloud </dev/null >"$work/out" 2>&1 || status=$?
check "install-everything.sh icloud runs its pinned install.sh" [ "$status $(installed)" = "0 icloud-notes icloud-photos icloud-findmy icloud-drive icloud-reminders icloud-mail icloud-contacts icloud-calendar" ]
check "and leaves the sign in as a command, with no terminal" grep -qx '  icloud auth sign-in' "$work/out"
setup
{ cat "$served_icloud"; echo 'echo changed'; } >"$work/changed.sh"
status=0
SERVED_INSTALLER="$work/changed.sh" bash install-everything.sh icloud </dev/null >"$work/out" 2>&1 || status=$?
check "another install.sh at that address is not run" [ "$status" = 1 ]
check "and changes nothing" [ ! -e /etc/pacman.d/icloud-for-omarchy.conf ]
check "and runs no pacman" [ ! -e "$PACMAN_LOG" ]
check "and says its SHA-256 differs" grep -q 'is not the file expected (its SHA-256 differs); not running it.' "$work/out"

umount -q /etc/pacman.conf /etc/pacman.d /root 2>/dev/null || true
if (( fail )); then
  echo "FAIL install_test" >&2
  exit 1
fi
echo "ok install_test"
