#!/bin/sh
# Installs or upgrades kutup-home-books on Linux with systemd. Run as root.
#
# The latest release (a static binary and the web UI, checked against its SHA-256):
#   curl -fsSL https://raw.githubusercontent.com/kutup-project/kutup-home-books/main/install.sh | sudo sh
#
# From a clone (builds the checked-out commit in Docker):
#   git clone https://github.com/kutup-project/kutup-home-books
#   cd kutup-home-books
#   sudo ./install.sh
#
# Options:
#   --release [TAG]   download a release even inside a clone (default: the latest; e.g. v0.1.0)
#   -h, --help        this text
#
# It also installs poppler-utils (for PDFs) with apt-get when that is available, and creates
# the service user kutup-home-books and, if missing, the library folder (/srv/books).
# An existing configuration and systemd unit are never overwritten. An upgrade stops the
# service (requests in progress finish first), backs up the database to
# /var/backups/kutup-home-books, replaces the program and the web UI, and starts it again.
set -eu

REPO=kutup-project/kutup-home-books
SERVICE=kutup-home-books
BIN=/usr/local/bin/kutup-home-books
SHARE=/usr/local/share/kutup-home-books
ETC=/etc/kutup-home-books
CONFIG=$ETC/config.toml
UNIT=/etc/systemd/system/$SERVICE.service
SVC_USER=kutup-home-books
BACKUPS=/var/backups/kutup-home-books

say() { printf '%s\n' "$*"; }
die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }

usage() { sed -n '2,21s/^# \{0,1\}//p' "$0" 2>/dev/null || say "see the comment at the top of install.sh"; }

# ---------------------------------------------------------------- arguments

mode=auto
tag=
while [ $# -gt 0 ]; do
  case $1 in
    --release)
      mode=release
      case ${2:-} in v*) tag=$2; shift ;; esac
      ;;
    -h | --help) usage; exit 0 ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
  shift
done

[ "$(id -u)" = 0 ] || die "run as root (sudo)"
[ "$(uname -s)" = Linux ] || die "Linux only"
command -v systemctl >/dev/null 2>&1 || die "systemd is required"

# A clone: install.sh sits next to the server's Cargo.toml. Piped into sh, $0 is the shell.
here=
case $0 in
  */install.sh | install.sh)
    d=$(cd "$(dirname "$0")" && pwd)
    if [ -f "$d/Cargo.toml" ] && grep -q '^name = "kutup-home-books"' "$d/Cargo.toml"; then here=$d; fi
    ;;
esac
[ "$mode" = auto ] && { [ -n "$here" ] && mode=source || mode=release; }

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
pkg=$stage/pkg

# ---------------------------------------------------------------- get the files

fetch() { # URL FILE
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --proto '=https' --tlsv1.2 -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$2" "$1"
  else
    die "curl or wget is required"
  fi
}

if [ "$mode" = release ]; then
  case $(uname -m) in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) die "no release for $(uname -m); build from a clone instead" ;;
  esac
  command -v sha256sum >/dev/null 2>&1 || die "sha256sum is required"
  asset=kutup-home-books-linux-$arch.tar.gz
  if [ -n "$tag" ]; then base=https://github.com/$REPO/releases/download/$tag
  else base=https://github.com/$REPO/releases/latest/download; fi
  say "Downloading $asset (${tag:-latest release})"
  fetch "$base/$asset" "$stage/$asset" || die "download failed: $base/$asset"
  fetch "$base/$asset.sha256" "$stage/$asset.sha256" || die "download failed: $base/$asset.sha256"
  (cd "$stage" && sha256sum -c --quiet "$asset.sha256") || die "checksum mismatch: $asset"
  tar -xzf "$stage/$asset" -C "$stage"
  mv "$stage/kutup-home-books" "$pkg"
else
  command -v docker >/dev/null 2>&1 || die "building needs Docker; or install a release: sudo ./install.sh --release"
  git() { command git -c safe.directory="$here" -C "$here" "$@"; }
  [ -z "$(git status --porcelain --untracked-files=no)" ] \
    || say "Note: uncommitted changes are not included; the build is of commit $(git rev-parse --short HEAD)."
  say "Building commit $(git rev-parse --short HEAD) in Docker (a few minutes)"
  mkdir "$stage/src"
  git archive HEAD | tar -x -C "$stage/src"
  sh "$stage/src/scripts/build-dist.sh" "$stage/src" "$pkg"
fi

[ -x "$pkg/kutup-home-books" ] && [ -d "$pkg/web" ] || die "the package is incomplete"
new=$("$pkg/kutup-home-books" --version | awk '{print $2}')

# ---------------------------------------------------------------- what it needs

# pdfinfo and pdftoppm read PDF metadata and render the covers; without them PDFs get no cover.
if ! command -v pdfinfo >/dev/null 2>&1 || ! command -v pdftoppm >/dev/null 2>&1; then
  if command -v apt-get >/dev/null 2>&1; then
    say "Installing poppler-utils (pdfinfo, pdftoppm)"
    export DEBIAN_FRONTEND=noninteractive
    apt-get install -y -qq --no-install-recommends poppler-utils >/dev/null 2>&1 \
      || { apt-get update -qq && apt-get install -y -qq --no-install-recommends poppler-utils >/dev/null; } \
      || say "Note: installing poppler-utils failed; PDFs get no cover and no metadata until it is installed."
  else
    say "Note: install poppler-utils (pdfinfo, pdftoppm) with your package manager; without it PDFs get no cover and no metadata."
  fi
fi

if ! id -u "$SVC_USER" >/dev/null 2>&1; then
  command -v useradd >/dev/null 2>&1 || die "useradd is required to create the user $SVC_USER"
  useradd --system --no-create-home --shell /usr/sbin/nologin "$SVC_USER"
  say "Created the system user $SVC_USER"
fi

# ---------------------------------------------------------------- install

# A setting from the configuration (a quoted string), or the default.
setting() { # NAME DEFAULT
  v=
  [ -f "$CONFIG" ] && v=$(sed -n "s/^[[:space:]]*$1[[:space:]]*=[[:space:]]*\"\([^\"]*\)\".*/\1/p" "$CONFIG" | head -n 1)
  printf '%s\n' "${v:-$2}"
}

old=
[ -x "$BIN" ] && old=$("$BIN" --version 2>/dev/null | awk '{print $2}')
was_active=
systemctl is-active --quiet "$SERVICE" && was_active=1

if [ -n "$was_active" ]; then
  say "Stopping $SERVICE (requests in progress finish first)"
  systemctl stop "$SERVICE"
fi

db=$(setting data_dir /var/lib/kutup-home-books)/kutup-home-books.db
if [ -f "$db" ]; then
  install -d -m 700 "$BACKUPS"
  b=$BACKUPS/kutup-home-books-${old:-unknown}-$(date +%Y%m%d-%H%M%S).db
  cp -a "$db" "$b"
  for x in -wal -shm; do [ -f "$db$x" ] && cp -a "$db$x" "$b$x"; done
  say "Database backed up to $b"
fi

install -m 755 "$pkg/kutup-home-books" "$BIN.new"
mv -f "$BIN.new" "$BIN"

web=$(setting static_dir "$SHARE/web")
install -d "$(dirname "$web")"
rm -rf "$web.new" "$web.old"
cp -r "$pkg/web" "$web.new"
chown -R root:root "$web.new"
chmod -R u=rwX,go=rX "$web.new"
[ -d "$web" ] && mv "$web" "$web.old"
mv "$web.new" "$web"
rm -rf "$web.old"

# The shipped example and unit, for comparison after an upgrade.
install -d "$SHARE"
install -m 644 "$pkg/config.example.toml" "$pkg/kutup-home-books.service" "$pkg/LICENSE" \
  "$pkg/THIRD-PARTY-LICENSES.txt" "$SHARE/"

first=
if [ ! -e "$CONFIG" ]; then
  install -d "$ETC"
  install -m 640 -o root -g "$SVC_USER" "$pkg/config.example.toml" "$CONFIG"
  first=1
fi
if [ ! -e "$UNIT" ]; then
  install -m 644 "$pkg/kutup-home-books.service" "$UNIT"
elif ! cmp -s "$pkg/kutup-home-books.service" "$UNIT"; then
  say "Note: $UNIT differs from the shipped unit; kept as is. Compare: diff $UNIT $SHARE/kutup-home-books.service"
fi
systemctl daemon-reload

# The library: the service reads every book and writes in the folder (database copies in
# .kutup-home-books/, edited book files). The unit's ReadWritePaths= must name it.
lib=$(setting library_dir /srv/books)
if [ ! -e "$lib" ]; then
  install -d -m 750 -o "$SVC_USER" -g "$SVC_USER" "$lib"
  say "Created the library folder $lib (empty)"
elif command -v runuser >/dev/null 2>&1 \
  && ! runuser -u "$SVC_USER" -- sh -c 'test -r "$1" && test -w "$1" && test -x "$1"' sh "$lib"; then
  say "Note: $SVC_USER cannot read and write $lib. Give it access: make it the owner, or add it to"
  say "      the folder's group (usermod -aG GROUP $SVC_USER) and make the folder group-writable."
fi
sed -n 's/^ReadWritePaths=//p' "$UNIT" | tr ' ' '\n' | sed 's/^-//' | grep -qxF "$lib" \
  || say "Note: ReadWritePaths= in $UNIT does not name $lib; the service cannot write there until it does."

if [ -n "$first" ]; then
  systemctl enable --quiet "$SERVICE"
  say ""
  say "kutup-home-books $new installed. Next:"
  say "  1. Edit $CONFIG: at least allowed_origins. The books go into $lib;"
  say "     for another folder set library_dir there and ReadWritePaths= in $UNIT."
  say "  2. systemctl start $SERVICE"
  say "  3. sudo -u $SVC_USER $BIN create-user NAME --admin     (asks for a passphrase)"
  say "  4. Put koru (https://github.com/koru-project/koru) in front for HTTPS, then open the web UI."
  exit 0
fi

if [ -n "$was_active" ]; then
  systemctl start "$SERVICE"
  sleep 2
  if ! systemctl is-active --quiet "$SERVICE"; then
    journalctl -u "$SERVICE" -n 20 --no-pager >&2 || true
    die "$SERVICE did not start; the previous database is in $BACKUPS"
  fi
fi
say "kutup-home-books ${old:-?} -> $new installed.${was_active:+ The service is running.}"
[ -n "$was_active" ] || say "The service is not running: systemctl start $SERVICE"
