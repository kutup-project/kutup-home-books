# kutup-home-books — design (v1)

Home edition: one Rust binary + static web UI, SQLite, plain folders. No encryption layer.
Protocol details and citations: [protocols.md](protocols.md).

## Deployment

- One process listening on `listen` (default `:8097`), meant to sit behind a TLS reverse proxy
  such as Caddy or nginx; the public URL goes in `allowed_origins`.
- Books: `library_dir` (default `/srv/books`) — plain folders, which may also be exported as a
  network share so files can be dropped in from other machines. The app reads and writes it:
  metadata edits rewrite the book files, and the dot-folder `.kutup-home-books/` holds the
  daily database copies (and is a handy target for `apply-metadata --backup`). Back the folder
  up like any other data.
- State: `data_dir` (default `/var/lib/kutup-home-books/`) — `kutup-home-books.db` (SQLite, WAL)
  and the `covers/`, `thumbs/` caches. SQLite must be on a local disk, never a network share.

## Library

- Layout on disk is free below the top level; a tidy convention is
  `<Category>/<Author>/<Title>.ext`. The top folder is the category; its display names per UI
  language come from `[category_names.<lang>]` in the config, so folders can be named in one
  language and shown in another.
- A scanner walks `library_dir` (skips dot-entries) every `scan_interval_secs` (default 60 s)
  and on demand. Formats: **EPUB** (full metadata + cover), **PDF** (Info + XMP
  via poppler, cover from the first page), **CBZ** (title from file name).
- Unchanged files (same size + mtime) are skipped. New/changed files get `sha256`,
  the **KOReader partial MD5** (12 samples, lowercase), metadata from the OPF and a cover
  (cover 600 px / thumbnail 240 px JPEG).
- A file that reappears with the same `sha256` at another path is a **move** → same book row,
  progress kept. Files that disappear are marked `missing` (hidden, progress kept).
- Every partial MD5 a book ever had is kept in `book_hashes` (KOReader may report old ones).

## Metadata: the file is the source of truth

Title, authors, series, language and date live **in the book files**, not only in the database, so
KOReader, Kobo, Apple Books, Calibre and this app all show the same thing (Calibre-Web-Automated's
"metadata enforcement" approach; Kavita/Komga keep edits in their DB with field locks instead,
which leaves downloaded files wrong).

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
differs. A book keeps its slug while its title stays the same; after a title edit the old slug
redirects (`book_slugs`), and old numeric links still resolve. The numeric id stays internal
(API sub-resources, OPDS, KOReader).

## Versions of a work

One work can be several books: EPUB + PDF, another edition, another translation, another
language. `works` groups them: books with the same title and authors (case, accents, punctuation
ignored) share an automatic key; admins link what the key can't see (another title or language)
and can separate a book again. Links are aliases of automatic keys, so a format added later joins
by itself. The book page lists the other versions; library cards show "+N versions".
Bulk: `kutup-home-books link-versions PATH OTHER_PATH`.

## Library screen

One screen like Apple Books, Kindle and Kavita: a top bar (logo, search kept in the URL, account
menu with Devices and — for admins — Scan), continue-reading cards, the filters and the grid.
Authors, series and reading state are filters (`?au=…&se=…&st=reading`), not separate pages; the
old `/authors` and `/series` routes redirect to them. Cards link the author name to its filter.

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
There is no drag-to-turn (tried, felt wrong next to text selection).

## Users and credentials

- Sign-in: "Sign in with Kutup" (OIDC against kutup-home-accounts) — existing users are linked by
  username on first use; the local passphrase login stays available.
- Users: username + passphrase (argon2id). First user via CLI:
  `kutup-home-books create-user NAME --admin` (prompts; the user types the passphrase).
- Web: HttpOnly session cookie (SHA-256 of the token stored), Origin check on writes —
  same model as kutup-home-ai-gateway/chat.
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
  with that write's timestamp (avoids the Kavita/Komga "jump to chapter start" bug). Only if
  the web reader wrote a newer position, synthesise `percentage` from its fraction and
  `progress` = `/body/DocFragment[N].0` when the spine index is known, with our own device id.
- Web reader resumes from `cfi` when present, otherwise from `fraction`.

## HTTP surface

| Path | Auth | Purpose |
|---|---|---|
| `/api/*` | session cookie | web UI JSON API |
| `/opds/*` | HTTP Basic (app password) | OPDS 1.2 Atom catalog + downloads |
| `/kosync/*` | `x-auth-user`/`x-auth-key` or Basic (app password) | KOReader sync |
| `/healthz` | none | health |
| everything else | — | static web UI (SPA) |

Strict CSP (`script-src 'self'`) on every response — mandatory for foliate-js, whose book
iframes cannot be sandboxed.

## Later

- Kobo sync (snapshot + diff like Komga; KEPUB via kepubify).
- Upload from the web UI, shelves, highlights, Open Library metadata, OPDS 2, page streaming.
