<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/books-dark.jpg" />
  <img src="docs/screenshots/books.jpg" alt="Kutup Home Books: the library" width="900" />
</picture>

# kutup-home-books

**Your EPUB, PDF and comic library in the browser, with a reader, OPDS for reader apps and KOReader sync.**

![Rust](https://img.shields.io/badge/Rust-1.94-000000?logo=rust) ![React](https://img.shields.io/badge/React-18-61DAFB?logo=react) ![TypeScript](https://img.shields.io/badge/TypeScript-7-3178C6?logo=typescript) ![SQLite](https://img.shields.io/badge/SQLite-embedded-003B57?logo=sqlite) ![License](https://img.shields.io/badge/License-AGPL--3.0--only-green)

</div>

---

A self-hosted book library with a web reader. It scans plain folders of EPUB, PDF and CBZ files
into a catalogue, lets you read in the browser, serves the library to reader apps over OPDS and
keeps KOReader's reading position in sync. It is part of **Kutup Home**, a set of self-hosted
apps by the author of [Kutup](https://github.com/kutup-project/kutup); each app is one server binary
plus a static web UI and can be used on its own. Signing in through
[kutup-home-account](#sign-in-with-kutup-optional) (one account for all the apps) is optional:
without it the app has its own users and passphrases.

> **Status:** 0.1, young software written for a home library. It works for its purpose, but
> expect rough edges, and config keys or the API may change between versions. The database is
> migrated automatically. It runs on Linux; other Unix systems are untested.

## What it does

- **Library from plain folders.** Drop files into the library folder (for example over a network
  share); the scanner picks them up. EPUB: metadata, cover, series. PDF: title, authors and the
  first page as cover. CBZ: title from the file name, first image as cover. A file that moves
  inside the library keeps its reading progress.
- **Web reader** built on [foliate-js](https://github.com/johnfactotum/foliate-js): paginated or
  scrolling, font size, light/sepia/dark, table of contents; the position is saved on the server
  per user.
- **OPDS 1.2 catalogue** at `/opds` for KOReader, Panels, Chunky, KyBook, Readest and other
  reader apps.
- **KOReader progress sync** at `/kosync`, compatible with koreader-sync-server. A position
  written by KOReader is returned exactly as it was sent.
- **Categories** are the library's top-level folders; their display names per interface language
  come from the config (`[category_names.en]`).
- **Metadata is corrected in the files.** When an admin edits a book's details (or bulk-fixes
  them with `apply-metadata`), title, authors, series, language and date are written into the
  EPUB or PDF itself, so every reader app shows the same thing.
- **Versions of a work** (EPUB and PDF, another edition or translation) are grouped.
- **App passwords** per device or app for OPDS and KOReader; the sign-in passphrase is only for
  the web UI.
- **App switcher** (with `[oidc]` and kutup-home-account): a menu next to the account menu
  with every app the signed-in person may open. The server asks kutup-home-account with this
  app's client secret, for users linked to an account that has signed in to this app at least
  once, however the current session began. A change there shows within a minute, on the next
  page load. When accounts cannot answer, the last list stays for up to 15 minutes, then the
  menu is empty; the app itself is unaffected.
- English and Turkish interface, several users with their own progress, a daily copy of the
  database into the library folder.

**Not implemented:** Kobo sync, uploading books through the web UI, shelves, highlights and
notes, OPDS 2. Books are added by putting files into the library folder.

More detail: [docs/design.md](docs/design.md) (how it works),
[docs/protocols.md](docs/protocols.md) (the OPDS and KOReader interfaces as implemented).

## Requirements

To build:

- Rust 1.94 or newer (`rust-version` in `Cargo.toml`; edition 2024) and a C compiler (SQLite is
  compiled in). The Docker command below needs neither on the host.
- Node.js 22 (20.19 or newer works) and pnpm 10 or newer for the web UI.

To run:

- `pdfinfo` and `pdftoppm` from **poppler-utils**, and `timeout` from coreutils, on the `PATH`
  of the service. They read PDF metadata and render the first page as the cover. Without them
  the server still runs: PDFs get their title from the file name, have no cover, and their
  metadata cannot be edited.
- The [koru](https://github.com/koru-project/koru) reverse proxy, which terminates TLS. The session cookie is `Secure` by
  default, so the web UI needs https.

## Build

`scripts/build-dist.sh . dist` builds both parts in Docker (static, musl) and collects
everything an installation needs in `dist/`; the release workflow and `install.sh` use it.
Step by step:

```sh
# web UI -> web/dist
pnpm -C web install --frozen-lockfile
pnpm -C web build

cargo test

# server -> target/release/kutup-home-books (linked against the build machine's libc)
cargo build --release

# or a static (musl) binary that runs on any Linux of the same architecture
# -> target-musl/release/kutup-home-books
docker run --rm -u $(id -u):$(id -g) -e CARGO_HOME=/cargo -v $HOME/.cargo/registry:/cargo/registry \
  -v $PWD:/src -w /src rust:1-alpine sh -c "cargo build --release --target-dir target-musl"
```

## Install

On Linux with systemd (x86-64 or ARM64), as root. The latest release, a static binary and the
web UI, checked against its SHA-256:

```sh
curl -fsSL https://raw.githubusercontent.com/kutup-project/kutup-home-books/main/install.sh | sudo sh
```

Or from a clone, which builds the checked-out commit in Docker (nothing else is needed):

```sh
git clone https://github.com/kutup-project/kutup-home-books
cd kutup-home-books
sudo ./install.sh                 # sudo ./install.sh --release   installs the latest release instead
```

A first install puts the files in place, installs poppler-utils with `apt-get` (on other
systems install it yourself), creates the system user `kutup-home-books` and, if it does not
exist yet, the library folder `/srv/books`, and enables the service without starting it. Then:

```sh
"${EDITOR:-vi}" /etc/kutup-home-books/config.toml     # at least allowed_origins
systemctl start kutup-home-books
sudo -u kutup-home-books kutup-home-books create-user alice --admin   # asks for a passphrase
```

If the books are somewhere else, set `library_dir` in the config and `ReadWritePaths=` in
`/etc/systemd/system/kutup-home-books.service` (see the notes below); the service user must be
able to read and write the folder, and the installer says so when it cannot.

Running the installer again upgrades: it stops the service (requests in progress finish
first), backs up the database to `/var/backups/kutup-home-books/`, replaces the program and
the web UI, and starts the service again. It never overwrites `config.toml` or the unit file;
the shipped versions are kept in `/usr/local/share/kutup-home-books/` for comparison. A
specific release: `... | sudo sh -s -- --release v0.1.0`.

By hand, with the binary from the [build](#build) step. The example keeps the books in
`/srv/books` and the database in `/var/lib/kutup-home-books` (the defaults).

```sh
# 1. program and web UI
install -m 755 target-musl/release/kutup-home-books /usr/local/bin/
mkdir -p /usr/local/share/kutup-home-books
cp -r web/dist /usr/local/share/kutup-home-books/web

# 2. a system user for the service; -G adds it to the group that owns the book files
useradd -r -M -s /usr/sbin/nologin -G books kutup-home-books

# 3. configuration, readable by root and the service's group only
install -D -m 640 -o root -g kutup-home-books config.example.toml /etc/kutup-home-books/config.toml
$EDITOR /etc/kutup-home-books/config.toml        # at least allowed_origins

# 4. service
install -m 644 deploy/kutup-home-books.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now kutup-home-books

# 5. the first user (asks for a passphrase of at least 12 characters)
sudo -u kutup-home-books kutup-home-books create-user NAME --admin
```

Notes on the steps:

- **The group in step 2** (`books` in the example) is whichever group owns your book folder.
  The service must be able to read every book, and to write in the library: it creates
  `.kutup-home-books/db-backup/` at the top of the library, and editing a book's metadata writes
  a new file next to the book and renames it over the old one, which needs write permission on
  the book's folder. If the folder belongs to the service user itself, leave `-G books` out. The
  unit runs with `UMask=0007`, so files it creates are readable and writable by that group and
  closed to others.
- **`ReadWritePaths=` in the unit must name your `library_dir`.** The unit makes the whole file
  system read-only for the service (`ProtectSystem=strict`) except its state directory
  `/var/lib/kutup-home-books`, which systemd creates, and the paths in `ReadWritePaths=`. If
  `library_dir` is not `/srv/books`, change that line; the folder has to exist when the service
  starts. `ProtectHome=yes` also hides `/home`, so a library below `/home` needs that line
  changed as well.
- **`data_dir` other than the default** needs a matching `ReadWritePaths=` entry too (or a
  changed `StateDirectory=`), and it must be on a local disk: SQLite does not work reliably on a
  network share.
- Put the service behind koru, forwarding to the `listen` address (default port 8097), and set
  `allowed_origins` to the public URL, for example `["https://books.example.com"]`:

  ```toml
  [[site]]
  hosts = ["books.example.com"]
  upstreams = ["http://127.0.0.1:8097"]
  ```
- In the web UI, **Devices & apps** creates app passwords and shows the OPDS and KOReader
  addresses.

Logs go to the journal (`journalctl -u kutup-home-books`); `RUST_LOG` in the unit sets the level.

**Health check:** `GET /healthz` answers `200` with the text `ok` and needs no sign-in.

### Docker

Images for linux/amd64 and linux/arm64 are published with each release:
`ghcr.io/kutup-project/kutup-home-books:<version>` (and `:latest`). They are based on Debian
slim with poppler-utils (for the PDFs) and run unprivileged, as user and group 65532. The
configuration is mounted at `/etc/kutup-home-books/config.toml`, the library at `/srv/books`,
and the database and cover caches live in the volume `/var/lib/kutup-home-books`. The paths
and the listen address in `config.example.toml` already fit the image.

The library must be readable and writable by 65532, as for the service user above: either
`chown -R 65532:65532` it, or keep its owner, make it group-writable and give the container
that group (`group_add` in the compose file). With
[`deploy/compose/compose.yaml`](deploy/compose/compose.yaml):

```sh
mkdir kutup-home-books && cd kutup-home-books
curl -fsSLO https://raw.githubusercontent.com/kutup-project/kutup-home-books/main/deploy/compose/compose.yaml
curl -fsSL -o config.toml https://raw.githubusercontent.com/kutup-project/kutup-home-books/main/config.example.toml
"${EDITOR:-vi}" config.toml        # allowed_origins
"${EDITOR:-vi}" compose.yaml       # the library folder, if it is not /srv/books
docker compose up -d
docker compose exec books kutup-home-books create-user alice --admin
```

`docker build -t kutup-home-books .` builds the same image from source.

## Configuration

A TOML file. Its path is the `CONFIG` argument if one is given, else the environment variable
`KUTUP_HOME_BOOKS_CONFIG`, else `/etc/kutup-home-books/config.toml`.
[config.example.toml](config.example.toml) has every key with comments. Unknown keys are
rejected at start.

| Key | Default | Meaning |
|---|---|---|
| `allowed_origins` | required | Origins (`https://host[:port]`, no trailing slash) allowed to make state-changing requests to the web API: the public URL of the web UI. At least one. |
| `listen` | `0.0.0.0:8097` | Address and port the server listens on. |
| `library_dir` | `/srv/books` | The library folder. See below for what is written to it. |
| `data_dir` | `/var/lib/kutup-home-books` | Database (`kutup-home-books.db`) and the cover caches (`covers/`, `thumbs/`). Local disk. |
| `static_dir` | none | Folder with the built web UI (`web/dist`). Without it only `/api`, `/opds`, `/kosync` and `/healthz` are served. |
| `public_url` | first allowed origin | Public base URL: used for the OPDS and KOReader addresses shown in the web UI and for the `[oidc]` redirect URI. |
| `cookie_secure` | `true` | Send the session cookie only over https. `false` is for testing over plain http. |
| `session_days` | `30` | Days a web session lasts without being used. |
| `scan_interval_secs` | `60` | Seconds between library scans (5 to 86400). |
| `db_backups_keep` | `7` | Number of daily database copies kept in `<library_dir>/.kutup-home-books/db-backup/`; `0` turns them off. |
| `[category_names.<lang>]` | none | Display names of the top-level folders for the interface language `<lang>` (`en`, `tr`), as `"Folder" = "Name"`. |
| `[oidc]` | none | "Sign in with Kutup", see below. |

**What the server writes into `library_dir`.** Two things only: the daily database copies in
`.kutup-home-books/db-backup/`, and a book file when an admin edits that book's metadata in the
web UI or with `apply-metadata` (EPUB and PDF; the file is replaced through a temporary file and
a rename). The scanner only reads. Files are never deleted or moved, and files and folders whose
names start with a dot are not scanned.

### Sign in with Kutup (optional)

With an `[oidc]` section the sign-in page gets a button that signs users in through
kutup-home-account, or any OpenID Connect provider that signs ID tokens with ES256 and offers
the authorization code flow with PKCE. Register this app there as a confidential client
(`client_secret_basic`) with the redirect URI `<public_url>/auth/kutup/callback` and the
post-logout redirect URI `<public_url>/` (with the trailing slash); it asks for the scopes
`openid profile email groups`. The sign-in itself is done by
[kutup-home-oidc-client](https://github.com/kutup-project/kutup-home-oidc-client), a library the
Kutup Home apps share.

| Key | Default | Meaning |
|---|---|---|
| `issuer` | required | The provider's issuer URL (`<issuer>/.well-known/openid-configuration` must exist). |
| `client_id` | required | This app's client id at the provider. |
| `client_secret_file` | required | File holding the client secret; must be readable by the service user. |
| `label` | `Kutup Home` | Text on the sign-in button ("Sign in with …"). |
| `password_login` | `true` | Keep the username + passphrase form as well. |
| `auto_create` | `true` | Create a local user at the first sign-in of an account that is not linked yet. |
| `admin_group` | `admins` | Members of this group at the provider are admins here and everyone else is not; set at every sign-in. `""` leaves admin rights as they are set here. |
| `allowed_groups` | `[]` | If not empty, only members of one of these groups may sign in. |
| `session_hours` | `24` | Hours after which a session that began with this sign-in ends, however active it is, so that changes at the provider (groups, a disabled account) reach this app. |
| `ca_file` | none | PEM file with the certificate of the CA that issued the provider's certificate, when that is a private CA (for example a reverse proxy's internal CA). The provider's certificate is checked against the public CAs built into the program; the system's certificate store is not read. Without this key a provider behind a private CA cannot be reached, and the log names the certificate as the reason. |

A provider account is tied to a local user by the provider's stable subject id, never by its
username. If a local user with the same username already exists, the sign-in is refused; that
user links the account once, signed in with the passphrase, under **Settings**, or an admin
links it by its subject id: in the user list under **Settings**, or with `link-oidc`. The
subject id is the account's stable ID at the provider (the `sub` claim); a refused sign-in
writes it to this app's log. Admins remove a link in the same list or with `unlink-oidc`; that
also ends the user's sessions that began with Kutup sign-in.

Signing out of a session that began with Kutup sign-in also signs out at the provider: the
browser is sent to the provider's sign-out address with the session's ID token
(`id_token_hint`) and comes back to `<public_url>/`. That return address must be registered at
the provider as a post-logout redirect URI; otherwise the browser stays on the provider's page
after signing out.

## Command line

`kutup-home-books [CONFIG]` runs the server. The other commands work on the same database and
library; run them as the service user, for example
`sudo -u kutup-home-books kutup-home-books create-user alice`. `CONFIG` is optional everywhere.

| Command | What it does |
|---|---|
| `create-user USERNAME [--admin] [CONFIG]` | Creates a user; asks for the passphrase twice (at least 12 characters). Usernames: 1 to 32 letters, digits, `.`, `_`, `-`. |
| `reset-password USERNAME [CONFIG]` | Sets a new passphrase and signs the user out everywhere. |
| `export-metadata [CONFIG]` | Prints a manifest (below) of the metadata inside every EPUB and PDF. |
| `apply-metadata MANIFEST.tsv [--dry-run] [--backup DIR] [CONFIG]` | Writes a manifest into the book files. `--dry-run` only shows what would change; `--backup DIR` first copies each file that is about to change to `DIR/<path>` (an existing copy is kept). |
| `link-versions PATH OTHER_PATH [CONFIG]` | Marks the book at `PATH` as another version of the book at `OTHER_PATH` (paths relative to `library_dir`), for versions the automatic match cannot see, such as a translation with another title. |
| `link-oidc USERNAME SUBJECT [CONFIG]` | Links a local user to a "Sign in with Kutup" account by its subject id. |
| `unlink-oidc USERNAME [CONFIG]` | Removes that link and ends the user's sessions that began with Kutup sign-in. |
| `--help` | Prints the usage. |
| `--version` | Prints the version. |

### Bulk metadata fixes

```sh
kutup-home-books export-metadata > books.tsv
# correct the wrong lines in books.tsv; delete the lines that are fine
kutup-home-books apply-metadata books.tsv --dry-run
kutup-home-books apply-metadata books.tsv --backup /srv/books/.kutup-home-books/meta-backup
```

The manifest is a text file with one book per line and seven tab-separated columns; lines
starting with `#` are comments:

```text
# path	title	authors	series	series_index	language	published
Edebiyat/Frank Herbert/Dune.epub	Dune	Frank Herbert	Dune	1	en	1965
```

- `path` is relative to `library_dir`. Several authors are separated by `; `.
- `published` is `YYYY`, `YYYY-MM` or `YYYY-MM-DD`; `language` is a code such as `tr` or `en-GB`.
- A line is the full desired state of those fields: an empty `series` or `published` removes it
  from the file, an empty `authors` removes the authors, an empty `language` leaves the file's
  language as it is. `title` must not be empty.
- A book whose file already says exactly this is skipped, so applying a manifest twice changes
  nothing the second time. Only EPUB and PDF files can be written.
- Restoring from `--backup` is copying the file back.

## Backup and restore

What to back up:

- **The library folder.** It holds the books and, in `.kutup-home-books/db-backup/`, the
  database copies described next.
- **The database.** Users, app passwords, reading progress and version links live only there.
  Once a day the server writes a consistent copy (SQLite `VACUUM INTO`) to
  `<library_dir>/.kutup-home-books/db-backup/kutup-home-books-YYYY-MM-DD.db` and keeps the
  newest `db_backups_keep` of them, so backing up the library folder also backs up the
  database. These copies contain the passphrase hashes and app-password hashes; anyone who can
  read the library folder can read them.
- The cover caches in `data_dir` can be rebuilt and need no backup.

To restore the database:

```sh
systemctl stop kutup-home-books
cd /var/lib/kutup-home-books
rm -f kutup-home-books.db-wal kutup-home-books.db-shm
install -m 640 -o kutup-home-books -g kutup-home-books \
  /srv/books/.kutup-home-books/db-backup/kutup-home-books-YYYY-MM-DD.db kutup-home-books.db
systemctl start kutup-home-books
```

Books added after that copy are found again by the next scan; reading progress made after it
is lost. If the cover caches were lost as well (a new `data_dir`), covers come back only for
files the scanner reads again; to make it read every file once, stop the service, run
`sqlite3 kutup-home-books.db "DELETE FROM meta WHERE key = 'parser_version'"` and start it.

## Upgrading

Run `install.sh` again (see [Install](#install)). By hand: build the new version, replace the
binary and the web folder, restart the service:

```sh
install -m 755 target-musl/release/kutup-home-books /usr/local/bin/
rm -rf /usr/local/share/kutup-home-books/web && cp -r web/dist /usr/local/share/kutup-home-books/web
systemctl restart kutup-home-books
```

Database migrations run at start. They only go forward: to return to an older version, restore
a database copy made by that version. Compare `config.example.toml` and
`deploy/kutup-home-books.service` with your installed copies after an upgrade.

Changes that need attention when coming from the first public commit:

- "Sign in with Kutup" no longer attaches a provider account to an existing local user with
  the same username. Users who had already signed in that way stay linked. Others see a message
  on the sign-in page and link their account once (see above).
- Failed passphrase sign-ins are limited per username (10 in 15 minutes) instead of for the
  whole server.
- A session that began with "Sign in with Kutup" now ends after `session_hours` (24 by
  default), however active it is. Sessions of users without a passphrase that exist at the
  upgrade end one day after it.
- Signing out of such a session also signs out at the provider. Register `<public_url>/` there
  as a post-logout redirect URI of this app (see above).

## Languages

The web interface ships English and Turkish and follows the browser until someone picks a
language in the language menu (the choice is kept per browser, in local storage and in the
`kutup-lang` cookie). These are the languages of the interface; a book's own language is
metadata and is not limited to them. Adding a language:

1. `web/src/locales/<code>.ts`: a copy of `en.ts` translated, typed `Messages`; the compiler
   lists every text that is missing.
2. One line in `web/src/languages.ts` (code, name in the language itself, Intl locale).
3. Optionally `[category_names.<code>]` in the configuration for the folder names.

The server writes no pages for people itself (the OPDS feeds and KOSync answers are for reader
apps and stay in English). Refusals from the web API carry a stable `code` next to the English
`error` text (`{"error": "...", "code": "password_too_short", "params": {"min": 12}}`); the
interface shows `errors.<code>` from the locale files and falls back to the English text.
`cargo test` fails when the server can send a code that `en.ts` has no text for. The OPDS and
KOSync routes keep their own error bodies.

## Security

See [SECURITY.md](SECURITY.md) for how to report a vulnerability.

## License

**AGPL-3.0-only** — Copyright (c) 2026 Alperen Albayrak. See [LICENSE](LICENSE).

The Kutup names and the three-diamond mark are not granted by the AGPL; see [TRADEMARK.md](TRADEMARK.md).

The book covers in the screenshots (`docs/screenshots/`) come from public-domain editions by
[Standard Ebooks](https://standardebooks.org), which releases its cover designs under CC0.

Third-party code: [foliate-js](https://github.com/johnfactotum/foliate-js) (MIT) is vendored
unmodified in `web/public/foliate-js` and keeps its own `LICENSE` file there; it bundles zip.js
(BSD-3-Clause), fflate (MIT) and PDF.js (Apache-2.0) under `vendor/`. These stay under their own
licences. The OPDS and KOReader sync protocols were re-implemented from public behaviour and
notes ([docs/protocols.md](docs/protocols.md)); no code from the reference servers is included.

Components, versions and licence texts of the vendored reader are listed in
[web/public/foliate-js/VENDORED.md](web/public/foliate-js/VENDORED.md). The licence texts of
everything else that is distributed with the app (the Rust crates in the binary, the npm
packages in the web UI and the IBM Plex fonts, OFL-1.1) are in
[web/public/THIRD-PARTY-LICENSES.txt](web/public/THIRD-PARTY-LICENSES.txt). That file is part of
the built web UI and is served at `/THIRD-PARTY-LICENSES.txt`. It is generated; after changing
dependencies regenerate it with `scripts/third-party-licenses.sh` (needs
[cargo-about](https://github.com/EmbarkStudios/cargo-about) and the installed web dependencies).
