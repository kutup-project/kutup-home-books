# Protocols as implemented by kutup-home-books

What the server speaks to reader apps, written from its own code (`src/kosync.rs`,
`src/opds.rs`, `src/epub.rs`, `web/src/pages/ReaderPage.tsx`). It began as research notes from
reading the public documentation and source of the projects named below; those notes are
reduced here to the behaviour this software has. Where a statement is about another project's
behaviour it says so, and it was true when the notes were taken; check the upstream project
for its current state.

## 0. Sources and licences

The protocols were re-implemented in Rust from their observable behaviour (routes, field names,
status codes, hashing rules). No code was copied from any of these projects:

| Project | Licence | Used as |
|---|---|---|
| [koreader-sync-server](https://github.com/koreader/koreader-sync-server) | AGPL-3.0 | reference for the KOSync routes, error codes and JSON fields |
| [KOReader](https://github.com/koreader/koreader) | AGPL-3.0 | the client: how it computes the document hash and decides between positions |
| [OPDS 1.2](https://specs.opds.io/opds-1.2) and OpenSearch 1.1 | specifications | catalogue format |
| Komga, Kavita, calibre-web, Calibre-Web-Automated, Readest | MIT / GPL-3.0 / GPL-3.0 / GPL-3.0 / AGPL-3.0 | read to learn how existing servers and clients behave; nothing taken from them |
| [foliate-js](https://github.com/johnfactotum/foliate-js) | MIT | vendored unmodified as the web reader (see `web/public/foliate-js/VENDORED.md`) |

## 1. KOSync (KOReader progress sync)

Base URL: `<public_url>/kosync`. In KOReader: *Progress sync → Custom sync server*, then log in
with the username and an **app password** created in the web UI.

### 1.1 Authentication

- KOReader sends `x-auth-user: <username>` and `x-auth-key: <md5 of the typed password, hex>`.
  The server stores, for each app password, the MD5 of the password as shown (`abcd-efgh-…`)
  and of the same password without dashes, and accepts either, compared in lower case.
- HTTP Basic with the username and the app password itself is accepted as well.
- The web passphrase is never accepted here. A disabled user is refused.
- Failures answer `401 {"code": 2001, "message": "Unauthorized"}` after half a second.
- The `Accept` header is ignored; answers are JSON.

### 1.2 Routes

| Method | Path | Auth | Answer |
|---|---|---|---|
| `POST` | `/users/create` | none | always `402 {"code": 2005, "message": "Registration is disabled: …"}`; accounts come from the web UI |
| `GET` | `/users/auth` | yes | `200 {"authorized": "OK"}` |
| `PUT` | `/syncs/progress` | yes | `200 {"document": "<id>", "timestamp": <unix seconds>}` |
| `GET` | `/syncs/progress/{document}` | yes | `200` with the fields below, or `200 {}` when nothing is known |
| `GET` | `/healthcheck` | none | `200 {"state": "OK"}` |

`DELETE /users/me` and `PUT /users/password` of newer koreader-sync-server versions are not
implemented.

`PUT /syncs/progress` body, as KOReader sends it:

```json
{"document": "0b229176d4e8db7f6d2b5a4952368d7a",
 "progress": "/body/DocFragment[20]/body/p[22]/text().0",
 "percentage": 0.31,
 "device": "Kobo", "device_id": "…",
 "metadata": {"filename": "Dune.epub"}}
```

- `document` is required: 1 to 128 ASCII letters, digits or `_`, stored in lower case. Missing:
  `403 {"code": 2004}`; malformed: `403 {"code": 2007}`.
- `progress` (a string; a number is accepted and stored as text), `percentage` and `device` are
  required, else `403 {"code": 2003}`. `percentage` is clamped to 0…1.
- The row is stored as sent, per user and document, also when the document is not a known book.

`GET` answers `document`, `progress`, `percentage`, `device`, `device_id` (when known) and
`timestamp`.

### 1.3 Which book a document is

KOReader identifies a file by its "partial MD5" (its default *binary* method): the MD5 over up
to twelve 1024-byte samples taken at offsets 0, 1 KiB, 4 KiB, 16 KiB, … 1 GiB (each offset four
times the previous), stopping at the first offset past the end of the file. The scanner
computes the same value for every book (`epub::partial_md5`) and keeps every value a book has
ever had in `book_hashes`, because the hash covers the exact bytes: after a metadata edit the
file on the server has a new hash while a copy downloaded earlier still reports the old one.

For that reason downloads (`/opds/books/{id}/file/…`, `/api/books/{id}/file/…`) are the file
byte for byte, never converted or re-packed.

A `PUT` whose hash is unknown is matched by `metadata.filename` when exactly one book in the
library has that file name; otherwise the position is kept under the hash alone and attaches
when a book with that hash is known. KOReader's other method (*filename*: the MD5 of the file
name) is not computed by the server, so such documents stay unattached unless the file-name
match applies.

### 1.4 Which position is returned

Two tables: `kosync_progress` holds KOReader's raw position per user and document;
`progress` holds one position per user and book for the web reader (CFI, fraction, spine
index, source `web` or `kosync`).

- A `PUT` from KOReader stores the raw row and, when the book is known, also sets `progress`
  (fraction = percentage, source `kosync`, spine index taken from `DocFragment[N]` when the
  position is an EPUB XPointer).
- `GET`: if the newest position came from KOReader, the answer is **exactly what that device
  sent**, with the timestamp of that write. KOReader's position is finer than anything the
  server could rebuild, and an answer rebuilt from a coarser locator would move the reader to
  the start of the chapter.
- Only when the web reader wrote a newer position, and its spine index is known, the answer is
  synthesised: `progress` = `/body/DocFragment[<spine index + 1>].0`, `percentage` = the web
  fraction, `device` = `kutup-home-books` with a fixed `device_id`, `timestamp` = that write.
  This is the start of the section the web reader was in, not the exact place.

## 2. OPDS 1.2

Base URL: `<public_url>/opds`. HTTP Basic with the username and an app password; without valid
credentials every route answers `401` with `WWW-Authenticate: Basic realm="kutup-home-books",
charset="UTF-8"`.

| Path | Kind | Content |
|---|---|---|
| `/opds` | navigation | Continue reading, Recently added, All books, Authors, Series |
| `/opds/reading` | acquisition | books the user has started, last read first |
| `/opds/new` | acquisition | newest first |
| `/opds/books` | acquisition | all books by title |
| `/opds/authors`, `/opds/authors/{id}` | navigation, acquisition | authors with book counts; one author's books |
| `/opds/series`, `/opds/series/{name}` | navigation, acquisition | series with book counts; one series in order |
| `/opds/search.xml` | OpenSearch description | points to `/opds/search?q={searchTerms}` |
| `/opds/search?q=` | acquisition | search by title, author and series |
| `/opds/books/{id}/file/{name}` | file | the original file, with `Range` support |
| `/opds/books/{id}/cover`, `/thumb` | JPEG | cover (up to 600×900) and thumbnail (up to 240×360) |

- Feeds are Atom with the OPDS catalogue profile
  (`application/atom+xml;profile=opds-catalog;kind=navigation` or `kind=acquisition`). Every
  feed carries `self`, `start` and two `search` links (the OpenSearch description and a direct
  template).
- Acquisition feeds have 50 entries per page: `?page=N` from 0, `next`/`previous` links,
  `opensearch:totalResults` and `opensearch:itemsPerPage`.
- A book entry has: title, `urn:uuid:` id, updated, authors, `dc:language`, `dc:publisher`,
  `dc:issued`, categories from the book's subjects, a plain-text summary (series and number,
  then the description with HTML removed), image and thumbnail links when there is a cover, and
  one `http://opds-spec.org/acquisition` link with the file's media type
  (`application/epub+zip`, `application/pdf`, `application/vnd.comicbook+zip`), its length and
  the file name percent-encoded in the path.
- Links are absolute paths (`/opds/…`), resolved by the client against the catalogue URL.
- Not implemented: OPDS 2 (JSON), page streaming (OPDS-PSE), facets, shelves.

## 3. Web reader (foliate-js)

- foliate-js is served as static files from `/foliate-js` and loaded as native ES modules
  (`import('/foliate-js/view.js')`); it is not bundled with the app's own JavaScript.
- The reader page downloads the book file through `/api/books/{id}/file/{name}` with the
  session cookie, wraps it in a `File` that keeps the real name and extension (foliate-js picks
  the format from them) and opens it in a `<foliate-view>` element.
- foliate-js renders book content in same-origin `blob:` frames that cannot be sandboxed, so
  scripts inside books are blocked by the Content-Security-Policy the server sends with every
  response (`script-src 'self'`: `blob:` is allowed for frames, images, styles, fonts and
  workers, not for scripts).
- Position saved by the web reader: the CFI from foliate-js, the overall fraction (0…1) and
  the spine index (`PUT /api/books/{id}/progress`). Reopening resumes from the CFI when there
  is one, otherwise from the fraction (a position that came from KOReader has no CFI).

## 4. EPUB metadata and covers

Read from the package document (OPF) named by `META-INF/container.xml`. Element and attribute
names are matched by local name, without regard to prefix or case.

- **Title**: the first `dc:title`. Without one, the file name.
- **Authors**: `dc:creator` elements whose role is `aut` or that have no role (`opf:role`
  attribute, or EPUB 3 `<meta refines="#id" property="role">`). Sort names from `opf:file-as`
  or the `file-as` refinement.
- **Series**: Calibre's `<meta name="calibre:series">` and `calibre:series_index`, else EPUB 3
  `belongs-to-collection` (type `series` or untyped) with `group-position`.
- **Language, publisher, description, date, subjects**: the Dublin Core elements. **Identifier**:
  an ISBN when one is marked as such, else the first identifier.
- **Cover**, first that yields a readable raster image:
  1. the manifest item with `properties="cover-image"` (EPUB 3);
  2. the item named by `<meta name="cover" content="id">` (EPUB 2);
  3. the item with id `cover-image`;
  4. the guide reference of type `cover`: the image itself, or the first `<img>`/`<image>` of
     that XHTML page;
  5. the first spine item when it is an image;
  6. any manifest image whose path contains `cover`.

PDF metadata comes from poppler's `pdfinfo` (information dictionary and XMP packet; XMP wins)
and the cover is the first page rendered by `pdftoppm`. A CBZ's cover is its first image by
name.
