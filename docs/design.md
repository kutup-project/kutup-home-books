# kutup-home-books: design

How the software works and why, for people who run it or change it. One Rust binary (axum,
tokio, sqlx/SQLite), a static web UI (React, TypeScript, Vite) and plain folders of books.
Installation and configuration are in the [README](../README.md); the OPDS and KOReader
interfaces are in [protocols.md](protocols.md).

## Deployment

- One process listening on `listen` (default `:8097`), meant to sit behind a TLS reverse proxy
  such as Caddy or nginx; the public URL goes in `allowed_origins`.
- Books: `library_dir` (default `/srv/books`) — plain folders, which may also be exported as a
  network share so files can be dropped in from other machines. The scanner only reads it. The
  app writes to it in two cases: a metadata edit by an admin rewrites that book's file, and the
  dot-folder `.kutup-home-books/db-backup/` gets the daily database copies (the dot-folder is
  not scanned, so it is also a handy target for `apply-metadata --backup`). Back the folder up
  like any other data.
- State: `data_dir` (default `/var/lib/kutup-home-books/`) — `kutup-home-books.db` (SQLite, WAL)
  and the `covers/`, `thumbs/` caches. SQLite must be on a local disk, never a network share.

## Library

- Layout on disk is free below the top level; a tidy convention is
  `<Category>/<Author>/<Title>.ext`. The top folder is the category; its display names per UI
  language come from `[category_names.<lang>]` in the config, so folders can be named in one
  language and shown in another.
- A scanner walks `library_dir` (skips dot-entries) every `scan_interval_secs` (default 60 s)
  and on demand (admins: "Scan"). Symbolic links are not followed. Formats: **EPUB** (full
  metadata + cover), **PDF** (Info + XMP via poppler, cover from the first page), **CBZ**
  (title from the file name, first image as cover).
- Unchanged files (same size + mtime) are skipped. New/changed files get `sha256`,
  the **KOReader partial MD5** (12 samples, lowercase), metadata from the OPF and a cover
  (cover 600 px / thumbnail 240 px JPEG).
- Book files are untrusted input. Archive members are read with size caps (8 MiB for XML,
  32 MiB for a cover image) whatever their headers claim, cover decoding is bounded (16384 px
  per side, 256 MiB), XML is parsed without DTDs or external entities, and poppler runs with a
  time limit. A file that cannot be read is skipped and listed under Settings → Library.
- A file that reappears with the same `sha256` at another path is a **move** → same book row,
  progress kept. Files that disappear are marked `missing` (hidden, progress kept).
- Every partial MD5 a book ever had is kept in `book_hashes` (KOReader may report old ones).

## Metadata: the file is the source of truth

Title, authors, series, language and date live **in the book files**, not only in the database, so
KOReader, Kobo, Apple Books, Calibre and this app all show the same thing. (Keeping edits only
in the server's database would leave every downloaded copy with the old, wrong metadata.)

- `meta_write`: the edit model (full desired state of those fields) and the atomic replace (temp
  file next to the book, original mode/owner/group kept, rename).
- `epub_write`: the OPF is rewritten — title, author creators and their `refines`, series
  (`calibre:series` metas + EPUB 3 `belongs-to-collection`), date, optional language; other
  creators, identifiers, subjects, cover metas and every other zip entry kept (raw-copied,
  `mimetype` first and stored).
- `pdf_meta`: reads with poppler (`pdfinfo`, info dictionary + `-meta` XMP; XMP wins) and writes an
  incremental update with lopdf (original bytes untouched): info `Title`/`Author` and the XMP
  `dc:*` + Calibre's `calibre:series`. `CreationDate` is not a publication date and is not used.
  The written file must read back through poppler or it is discarded.
- Entry points: `PUT /api/books/{id}/metadata` (admins; "Edit details" on the book page), and
  `export-metadata` / `apply-metadata [--dry-run] [--backup DIR]` for bulk fixes (`meta_cli`).
- The file's bytes change, so KOReader's document hash changes; the old hash stays mapped in
  `book_hashes`, so progress synced against the old copy still finds the book.

## UI: nothing shifts

Optional parts of a card or row (reading progress, series line, "+N versions", a percentage next
to a button) always have their space reserved — fixed heights, `min-h-[Nlh]`, fixed widths — and
are simply empty when there is nothing to show. Cards in a grid stay aligned whatever data they
carry; nothing moves when something loads or appears.

## Filters

Faceted filters (category = top folder, author, series, format, language) with counts that
follow the other choices. No nested scrolling: on wide screens (xl+) the groups sit in a column
beside the books and the page scrolls; on narrow screens they open as a full-height sheet with
one scroll area and the "show N books" button pinned at the bottom. Long groups show 8 values
(plus anything chosen) and a "show more" that opens in place, with a search box above them.

## Book addresses

`/books/<slug>`: the title in lower-case ASCII (`vakif-ve-imparatorluk`), no random part. Books
with the same title get the suffix that tells them apart from the one holding the plain title —
format (`-pdf`), year (`robotics-2019`), author (`-nihat-ozkaya`) — and a number only when nothing
differs. A book keeps its slug while its title stays the same; after a title edit the previous
slug still leads to the book (`book_slugs`), and so does `/books/<numeric id>`. The numeric id
is what API sub-resources, OPDS and KOReader use.

## Versions of a work

One work can be several books: EPUB + PDF, another edition, another translation, another
language. `works` groups them: books with the same title and authors (case, accents, punctuation
ignored) share an automatic key; admins link what the key can't see (another title or language)
and can separate a book again. Links are aliases of automatic keys, so a format added later joins
by itself. The book page lists the other versions; library cards show "+N versions".
Bulk: `kutup-home-books link-versions PATH OTHER_PATH`.

## Library screen

One screen: a top bar (logo, search kept in the URL, account menu with Devices and — for
admins — Scan), continue-reading cards, the filters and the grid. Authors, series and reading
state are filters (`?au=…&se=…&st=reading`), not separate pages; `/reading`, `/authors/<id>` and
`/series/<name>` redirect to the matching filter. Cards link the author name to its filter.

## Reader

foliate-js renders each section of the book in its own iframe (the book's CSS and scripts stay
isolated from the app; fixed-layout/PDF pages are laid out the same way). Because the iframes
swallow mouse events, page turning is attached to every section document when it loads
(`createPageTurning` in `ReaderPage.tsx`):

- mouse wheel / trackpad: one page per gesture (accumulated delta, a quiet gap ends the gesture;
  Ctrl+wheel is left to zoom);
- a click in the outer 20 % of the page turns towards that side (not on links, form fields or
  while text is selected);
- arrow keys and visible ‹ › buttons in the footer.
Wheel and edge click turn pages in paginated mode and always in fixed-layout books (PDF);
in scrolled mode the wheel scrolls normally.
There is no drag-to-turn: dragging selects text.

## Users and credentials

- Users: username + passphrase (argon2id). First user via CLI:
  `kutup-home-books create-user NAME --admin` (prompts; the user types the passphrase).
  Failed sign-ins are limited per username (10 in 15 minutes).
- Web: HttpOnly, SameSite=Strict session cookie (only the SHA-256 of the token is stored), and
  an Origin check on every state-changing request (`allowed_origins`).
- Optional "Sign in with Kutup" (`[oidc]`): OpenID Connect authorization code flow with PKCE
  against kutup-home-accounts or another provider that signs ID tokens with ES256. The flow
  lives in the shared crate `kutup-home-oidc-client` (state, nonce, PKCE, token verification,
  group rules, refusal codes); this app keeps the routes, the mapping to a local user and the
  session. The `state` is kept on the server and in a short-lived HttpOnly, SameSite=Lax
  cookie, and the callback needs both, so a sign-in can only be completed by the browser that
  started it. `next` (where to land afterwards) must be a local path.
- A session that began with Kutup sign-in has a fixed end (`sessions.absolute_expires_at`,
  `[oidc] session_hours`) that using it does not move, and keeps its ID token
  (`sessions.id_token`). `POST /api/logout` answers `{"redirect": …}`: for such a session the
  provider's end-session URL with `id_token_hint` and `post_logout_redirect_uri =
  <public_url>/`, so the provider's session ends too; `null` for a passphrase session.
- A provider account maps to a local user through its stable subject (`users.oidc_sub`), never
  through its username. First sign-in of an unknown subject: if `auto_create` is on and the
  username is free and valid, a user without a passphrase is created; if a local user already
  has that username the sign-in is refused, because the name alone proves nothing. An existing
  user is linked explicitly: by themselves from a signed-in session (Settings; `POST
  /api/me/kutup-link` starts a provider round trip that ends in the link, if the session that
  asked is still valid at the callback), or by an admin with the account's subject (the user
  list in Settings: `PUT`/`DELETE /api/users/{id}/kutup-link`; `link-oidc`/`unlink-oidc` on the
  command line). Removing a link ends the user's sessions that began with Kutup sign-in.
  `admin_group` membership sets the admin flag at every sign-in (`admin_group = ""` leaves it
  alone).
- **App passwords** for devices/apps (KOReader, OPDS readers): generated in the web UI, shown
  once, revocable, `last_used_at` tracked. Stored as SHA-256 (for HTTP Basic) and MD5 (KOSync
  sends md5(password)). The login passphrase is never accepted by OPDS/KOSync.

## Reading progress

- `progress` (per user × book): our locator — `cfi`, `fraction`, `source` (`web` | `kosync`),
  `device`, `updated_at`.
- `kosync_progress` (per user × document hash): KOReader's raw `progress` (XPointer),
  `percentage`, `device`, `device_id`, `updated_at`; `book_id` when the hash is known.
  Unknown hashes are stored anyway and attached on a later scan.
- KOReader PUT → store raw row; also update `progress` (fraction = percentage, cfi cleared,
  source `kosync`).
- KOReader GET → if the latest position came from KOReader, return **exactly** what it sent
  with that write's timestamp (a server that rebuilds the position from its own, coarser
  locator sends KOReader back to the start of the chapter). Only if
  the web reader wrote a newer position, synthesise `percentage` from its fraction and
  `progress` = `/body/DocFragment[N].0` when the spine index is known, with our own device id.
- Web reader resumes from `cfi` when present, otherwise from `fraction`.

## HTTP surface

| Path | Auth | Purpose |
|---|---|---|
| `/api/*` | session cookie (`/api/login` and `/api/auth-options`: none) | web UI JSON API |
| `/auth/kutup/login`, `/auth/kutup/callback` | none (the OIDC flow itself) | "Sign in with Kutup"; 404 without `[oidc]` |
| `/opds/*` | HTTP Basic (app password) | OPDS 1.2 Atom catalog + downloads |
| `/kosync/*` | `x-auth-user`/`x-auth-key` or Basic (app password); `/kosync/healthcheck` and the refusing `/kosync/users/create`: none | KOReader sync |
| `/healthz` | none | health: `200`, body `ok` |
| everything else | none | static web UI (SPA) from `static_dir`, including `/THIRD-PARTY-LICENSES.txt` |

Strict CSP (`script-src 'self'`) on every response — mandatory for foliate-js, whose book
iframes cannot be sandboxed.

## Not implemented

Ideas that are not in the software: Kobo sync (with KEPUB conversion), uploading from the web
UI, shelves, highlights, metadata lookup from online catalogues, OPDS 2, page streaming for
comics.
