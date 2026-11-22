# Protocol notes for kutup-home-books

Notes from reading the public source of the reference implementations listed below. Citations
are `repo/path:line`, relative to a folder holding a checkout of each repository (line numbers
are those of the checkouts read and may drift). Items marked **[uncertain]** were not verified
in code (they come from memory or community knowledge) and need testing against a real device.

## 0. Licenses: we reimplement protocols, we don't copy code

| Reference | License | What that means for us |
|---|---|---|
| koreader-sync-server | **AGPL-3.0** (`koreader-sync-server/COPYING`) | Copy no code. The README points to the third-party *kosync-conformance* spec, which is **CC0** (`koreader-sync-server/README.md:16-23`), so that spec is safe to use |
| readest | **AGPL-3.0** (`readest/LICENSE`) | Copy no code. Fine to read for behaviour |
| Kavita | **GPL-3.0** (`Kavita/LICENSE`) | Copy no code |
| calibre-web | **GPL-3.0** (`calibre-web/LICENSE`) | Copy no code |
| Calibre-Web-Automated (CWA) | **GPL-3.0** (`Calibre-Web-Automated/LICENSE`, SPDX headers) | Copy no code |
| calibre | **GPL-3.0** (`calibre/LICENSE`) | Copy no code |
| komga | **MIT** (`komga/LICENSE`) | Can be adapted with attribution. It has the cleanest Kobo, KOSync and OPDS designs |
| foliate-js | **MIT** (`foliate-js/LICENSE`). Vendored libraries: zip.js BSD-3, fflate MIT, PDF.js Apache-2.0 (`foliate-js/README.md:367-374`) | Can be embedded as-is |
| kepubify | **MIT** (`kepubify/LICENSE`) | Can be used as a library, binary or WASM |

Protocol facts (routes, JSON field names, hashing algorithms) are interfaces, not copyrightable
expression. We write our own Rust code from these notes.

---

## 1. KOSync (KOReader progress sync)

### 1.1 Canonical server: koreader-sync-server (Lua/OpenResty "gin" + Redis)

The routes are in `koreader-sync-server/config/routes.lua:7-18` and the handlers in
`app/controllers/1/syncs_controller.lua`. There is no URL prefix: KOReader's "custom sync
server" setting takes a base URL, and the client appends these paths.

| Method | Path | Auth | Success response | Notes |
|---|---|---|---|---|
| POST | `/users/create` | none | **201** `{"username": "<u>"}` | Body `{"username","password"}`. `password` is whatever the client sends; KOReader sends md5(password). Returns 402/2002 if the user exists, or 402/2005 if registration is disabled (`routes.lua:7-12`, `syncs_controller.lua:128-148`) |
| GET | `/users/auth` | headers | **200** `{"authorized":"OK"}` | `syncs_controller.lua:120-126` |
| PUT | `/syncs/progress` | headers | **200** `{"document": "<id>", "timestamp": <unix s>}` | `syncs_controller.lua:244-292` |
| GET | `/syncs/progress/:document` | headers | **200** with the fields below, or **200 `{}`** if there is no record | `syncs_controller.lua:195-242`. The empty case is tested at `spec/controllers/1/syncs_controller_spec.lua:407-412` |
| GET | `/healthcheck` | none | **200** `{"state":"OK"}` | `syncs_controller.lua:294-296` |
| DELETE | `/users/me` | headers | 200 `{"deleted":true}` | New. Returns 404/2006 if the account is not found (`README.md:79-94`) |
| PUT | `/users/password` | headers | 200 `{"updated":true}` | New. Body `{"password": "<new key>"}` (`README.md:96-111`) |

**Auth headers.** `x-auth-user: <username>` and `x-auth-key: <key>`
(`syncs_controller.lua:108-118`). The server stores the key verbatim (`user:<name>:key`) and
compares it as a string. It never hashes anything itself. **The key is md5(password) in
lowercase hex, computed by the client** (`README.md:118-123`). Readest, as a client, does the
same: `userkey = md5(password)` (`readest/apps/readest-app/src/services/sync/KOSyncClient.ts:171`).
Usernames must be non-empty and contain no `:` (`syncs_controller.lua:80-83`).

**Accept header.** Clients send `Accept: application/vnd.koreader.v1+json`
(`README.md:63`, and the CWA plugin at
`Calibre-Web-Automated/koreader/plugins/cwasync.koplugin/CWASyncClient.lua:29-31`). gin uses it
for API versioning. **[uncertain]** Whether gin rejects requests that lack it. Our server should
ignore Accept and always reply with `Content-Type: application/json`.

**PUT body:**
```json
{"document":"0b229176d4e8db7f6d2b5a4952368d7a","progress":"/body/DocFragment[20]/body/p[22]/text().0",
 "percentage":0.3188,"device":"Kobo Libra 2","device_id":"<random hex from device>"}
```
- `percentage`, `progress` and `device` are required. Without them the server returns 403/2003.
  `device_id` is optional (`syncs_controller.lua:260-291`).
- `document` must match `^[A-Za-z0-9_]+$` or the server returns 403/2007. Otherwise PUT would
  store an id that GET can never route (`syncs_controller.lua:85-91,256-258`).
- `timestamp` is set **by the server**: `os.time()`, in seconds (`syncs_controller.lua:264`).
- KOReader 2026.05+ can add an optional object
  `"metadata": {"filename": "...", "title": "...", "authors": "a\nb"}` ("Send document
  metadata", koreader/koreader#15306). The canonical server ignores it. Custom servers can use it
  to identify the book behind an unknown hash (`readest/.../KOSyncClient.ts:283-301`). **This is
  useful for us** as a fallback matcher.

**GET response:**
`{"document","percentage":<float 0..1>,"progress":"<string>","device","device_id","timestamp":<int>}`.
Fields that were never stored are omitted (`syncs_controller.lua:209-241`).

**Errors.** gin turns `raise_error(code)` into the HTTP status from `config/errors.lua:15-25`,
with a JSON body that carries `code` and `message` (the spec asserts `response.body.code`,
`spec/.../syncs_controller_spec.lua:447`):

| code | HTTP | meaning |
|---|---|---|
| 1000 | 502 | no redis |
| 2000 | 502 | internal |
| 2001 | 401 | Unauthorized |
| 2002 | 402 | user exists |
| 2003 | 403 | invalid request |
| 2004 | 403 | `document` missing |
| 2005 | 402 | registration disabled |
| 2006 | 404 | account not found |
| 2007 | 403 | document id not servable |

**Conflict handling on the server: none. The last write wins.** The README says the server keeps
"the furthest reading progress" (`README.md:113-116`), but the code just runs `HSET` on every PUT
(`syncs_controller.lua:57-63`). The spec test "should get the latest document progress" shows
that an older/lower position overwrites a newer one (`spec/.../syncs_controller_spec.lua:427-442`).
All conflict resolution happens on the client (§1.5).

### 1.2 Document identity: how KOReader computes `document`

KOReader has two methods (a per-user setting in the kosync plugin):

1. **Binary (default): `util.partialMD5(file)`.** This is the MD5 of up to twelve 1024-byte
   samples at offsets `1024 << (2*i)` for `i = -1..10`, fed into a single MD5 context in
   order. Sampling stops at the first offset at or past EOF, and short reads are used as-is.
   - LuaJIT's `bit.lshift` masks the shift count to 5 bits, so `i=-1` gives shift 30, and
     `1024<<30` overflows 32 bits to **0**. The offsets are therefore:
     **0, 1 KiB, 4 KiB, 16 KiB, 64 KiB, 256 KiB, 1 MiB, 4 MiB, 16 MiB, 64 MiB, 256 MiB, 1 GiB**.
     The best-commented reimplementation is
     `Calibre-Web-Automated/cps/progress_syncing/checksums/koreader.py:67-110`. Others:
     `komga/.../infrastructure/koreader/KoreaderHasher.kt:22-37` (MIT) and
     `Kavita/Kavita.Services/Helpers/KoreaderHelper.cs:38-70`.
   - Output: 32 hex characters, **lowercase** from KOReader. Kavita stores it uppercase and
     compares by upper-casing the query (`Kavita/Kavita.Database/Repositories/MangaFileRepository.cs:26-32`).
     **We should normalise to lowercase and compare case-insensitively.**
   - Kavita's loop is `for (i = -1; i < 10; i++)`, which is 11 samples and leaves out the 1 GiB
     offset (`KoreaderHelper.cs:52`). That only matters for files over 1 GiB, but it is a real
     bug. Use `-1..=10` (Komga `KoreaderHasher.kt:30`, CWA `koreader.py:75`).
   - KOReader caches the value in the book's sidecar as `partial_md5_checksum` the first time it
     opens the book. That is why the CWA plugin reads it from `doc_settings` first
     (`Calibre-Web-Automated/koreader/plugins/cwasync.koplugin/main.lua:555-563`). If the file
     changes later on the device, the hash KOReader reports may still be the old one
     **[uncertain: when KOReader re-computes it]**.
   - Rust sketch: `for i in -1i32..=10 { let off = if i < 0 { 0 } else { 1024u64 << (2*i) };
     seek(off); read up to 1024; if n == 0 { break }; md5.update(&buf[..n]) }`.
2. **Filename: `md5(basename)`**, where the basename includes the extension. See Kavita
   `KoreaderHelper.HashTitle` (`KoreaderHelper.cs:76-83`, unused there) and Readest
   `md5(book.originalFilename)` (`readest/.../KOSyncClient.ts:336-339`). It is fragile, because
   the filename on the device is whatever the download set (Content-Disposition, OPDS title,
   and so on).

**Mapping a hash to a book.** All three servers precompute the partial MD5 of every file during
scanning and look it up later:
- Kavita: `MangaFile.KoreaderHash`, set at scan time (`Kavita/Kavita.Services/Builders/MangaFileBuilder.cs:73`,
  `Scanner/ProcessSeries.cs:1167`). An unknown hash means 400 "file-missing" and a log line
  asking the user to force a rescan (`Kavita/Kavita.Services/KoreaderService.cs:34-39,85-90`).
- Komga: `findAllByHashKoreader`, gated by a per-library `hashKoreader` flag
  (`komga/.../domain/service/BookLifecycle.kt:120-121`). It returns **404** if no book matches
  and **409** if several do (`komga/.../interfaces/api/kosync/KoreaderSyncController.kt:50-58,111-119`).
- CWA: a `book_format_checksums` table that keeps **every historical checksum** per book/format
  (newest first). It recomputes on import, on metadata embedding, on EPUB fixes, on conversion,
  and on OPDS download with embedded metadata (`Calibre-Web-Automated/cps/progress_syncing/README.md:33-63`).
  PUT stores progress keyed by `book_id` when the hash matches, and by the raw checksum
  otherwise. GET looks up both (`protocols/kosync.py:711-716,439-462`).

**Gotcha for us.** The hash covers the *exact bytes on the device*. If we ever change bytes on
download (embedding metadata, KEPUB conversion, re-zipping), the device holds a file whose hash
we never computed. Either serve the original bytes unchanged, or record the hash of each
variant we serve (CWA's history approach). Also keep accepting unknown hashes, as the canonical
server and CWA do, and use the `metadata` field and later rescans to attach them to books.

### 1.3 The `progress` field format

`progress` is an opaque string to the server. KOReader writes:
- **Reflowable (EPUB, crengine):** a CREngine **XPointer**, e.g.
  `/body/DocFragment[20]/body/p[22]/text().0` or `/body/DocFragment[10].0`
  (`README.md:113-120`, `Kavita/.../KoreaderHelper.cs:156-196`). After a TOC jump it can be
  `#_doc_fragment_44_ c37`, where the number is 0-based in that form
  (`komga/.../interfaces/api/kosync/dto/DocumentProgressDto.kt` doc comment, and
  `komga/.../infrastructure/koreader/KoreaderUtils.kt:7-41`).
  - `DocFragment[N]` is **1-based and indexes the OPF `<spine>` items (all items, linear or
    not)**. Readest's notes on crengine's `epubfmt.cpp` say crengine emits exactly one
    DocFragment per spine item, including dummy items for unsupported content, so the indices
    never shift. The exception is books pinned to a DOM version older than 20240114
    (`readest/apps/readest-app/src/utils/xcfi.ts:763-790`). Komga's DTO comment says "index in
    the manifest", but its code uses reading-order positions grouped by href
    (`KoreaderSyncController.kt:83-91`). Use the spine.
- **Paged (PDF/CBZ/DjVu):** the page number as a string, 1-based (`KoreaderHelper.cs:98-103`,
  Komga `KoreaderSyncController.kt:76`).
- `percentage` is a float in 0..1 that comes from KOReader's own pagination. **Don't derive
  section positions from it.** Readest learned this the hard way: crengine's percentage can sit
  a whole chapter away from a byte-size estimate (`xcfi.ts:779-789`).

How each server converts it:
- Kavita keeps only the DocFragment index, plus a best-effort XPath "scroll id", and writes back
  `/body/DocFragment[n].0` when it has no scroll id (`KoreaderHelper.cs:85-144,166-196`).
- Komga keeps only the resource and returns `/body/DocFragment[i+1].0`, which is the **start of
  the chapter** (`KoreaderSyncController.kt:83-91`).
- CWA stores the string verbatim, which round-trips perfectly between KOReader devices.
- Readest converts CFI to XPointer properly (`readest/.../utils/xcfi.ts`, AGPL; reimplement,
  don't copy).

**Recommendation:** store the raw `progress` and `percentage` exactly as received, plus
`device`, `device_id` and the server timestamp. Separately, derive our own locator (spine index
plus an optional CFI) for the web reader. Never overwrite the raw KOReader string with a value
rebuilt from a lossy conversion unless a non-KOReader client produced the newer position.

### 1.4 Server-specific variants

- **Kavita:** base URL `https://host/api/koreader/{apiKey}`. The API key sits **in the path**
  (`Kavita/Kavita.Server/Controllers/KoreaderController.cs:22,34,58`; the base route
  `api/[controller]` is at `BaseApiController.cs:20`). The auth handler also accepts it from
  `?apiKey=` or a header (`Kavita/Kavita.Server/Middleware/AuthKeyAuthenticationHandler.cs:115-130`).
  The x-auth headers are ignored, so any username and password work. There is no
  `/users/create` or `/healthcheck`. GET for an unknown book returns 400. The GET body is
  serialized by hand to work around koreader/koreader#13629 (`KoreaderController.cs:68-76`).
- **Komga:** base URL `https://host/koreader`. The **API key goes in the `X-Auth-User` header**,
  which is the KOReader "username" field. The password is ignored
  (`komga/.../infrastructure/security/SecurityConfiguration.kt:229-233`; filter chain at 196-221).
  `POST users/create` returns 403. GET for a book with no progress throws
  `ResponseStatusException(HttpStatus.OK, ...)`, which is odd, and its response has no
  `timestamp` (`KoreaderSyncController.kt:39-104`).
- **CWA:** base URL `https://host/kosync`, using **HTTP Basic** with the real CWA
  username/password (`Calibre-Web-Automated/cps/progress_syncing/protocols/kosync.py:131-209`).
  The stock KOReader plugin does not send Basic auth, which is why CWA ships its own
  `cwasync.koplugin` (`koreader/plugins/cwasync.koplugin/CWASyncClient.lua:33-77`). Errors come
  back as **400** with `{"error": code, "message"}` (`kosync.py:226-240`), not the canonical
  statuses. Percentages are stored as 0..100 internally, and anything ≤ 1.0 is treated as a
  fraction (`kosync.py:688-697`). Responses add `calibre_book_id/title/format`.
- **Readest** (a client) supports both header auth and Basic auth (`KOSyncClient.ts:72-87`).

**For us:** implement the canonical contract at `/kosync/...` (`users/create`, `users/auth`,
`syncs/progress` GET/PUT, `healthcheck`) and authenticate `x-auth-user`/`x-auth-key` as
`username` plus **a per-user KOSync key**, not the login password. Store md5(sync-password) and
compare in constant time, or generate a device token and tell users to paste it as the
password. KOReader md5s whatever is typed, so we store md5(token). Also accept Basic auth (for
Readest and CWA-style clients). Keep `/users/create` disabled (402/2005) unless self-signup is on.

### 1.5 Client-side conflict logic, and why auto-sync can undo progress

The stock KOReader plugin isn't in the references. The CWA plugin is a near-copy of it, and its
pull logic (`cwasync.koplugin/main.lua:797-886`) works like this:
1. Skip if the body has no `percentage`.
2. Skip if `body.device == Device.model and body.device_id == self.device_id` ("Latest progress
   is coming from this device").
3. Skip if `percentage == body.percentage` **or** `progress == body.progress`.
4. Interactive pull: always jump.
5. Otherwise, `self_older = body.timestamp > self.last_page_turn_timestamp`. If the server sends
   no timestamp, it compares `body.percentage > percentage` instead. "Forward" and "backward"
   syncs each have a strategy: silent, prompt or disable.

Push is debounced to once every 25 s unless interactive (`main.lua:641,734`).

**The Kavita warning (the wiki isn't in the clone, so this is derived from code):**
`GET` builds its response from Kavita's own lossy state:
- `progress` = `/body/DocFragment[page+1].0`, or an XPath re-derived from Kavita's scroll id.
- `percentage` = `PageNum / Pages`, which is chapter granularity.
- `device_id` = SHA256(installId + userId), never the KOReader device's id.
- `timestamp` = Kavita's `LastModifiedUtc`.

(`Kavita/Kavita.Services/KoreaderService.cs:92-106`, `Kavita/Kavita.Models/Builders/KoreaderBookDtoBuilder.cs:34-52`.)

The result: after a device pushes, the server's timestamp is *newer* than that device's last
page turn. The device-id check never matches, and the position no longer equals what was
pushed. On the next auto-pull (on open or resume), KOReader treats Kavita's coarse position as a
newer position from another device and jumps to the **start of the chapter**, or prompts to.
The same thing happens with Komga, which returns the chapter start and percentage from its own
locator (`KoreaderSyncController.kt:67-92`). A missing record also gives timestamp 0 in Kavita
(`KoreaderBookDtoBuilder.cs:47-51`).

**Design rule:** when the latest write came from a KOReader client, return *exactly* what it
sent (`progress`, `percentage`, `device`, `device_id`), and as `timestamp` the time of *that*
write. Only synthesise an XPointer when a different client (web reader, Kobo) wrote a newer
position, and then set `device`/`device_id` to identify our server. Also note that KOReader
compares the server's timestamp against the device clock (`main.lua:851-857`), so clock skew
matters.

---

## 2. OPDS

### 2.1 OPDS 1.2 (Atom) building blocks, as used by all three servers

- **Navigation feed type:** `application/atom+xml;profile=opds-catalog;kind=navigation`.
  **Acquisition feed type:** `application/atom+xml;profile=opds-catalog;kind=acquisition`
  (`Kavita/Kavita.Models/DTOs/OPDS/Internal/FeedLinkType.cs:5-9`,
  `komga/.../interfaces/api/opds/v1/dto/OpdsLink.kt:15-31`). calibre-web uses a variant,
  `...;type=feed;kind=navigation`, for everything, and plain `application/atom+xml;profile=opds-catalog`
  on subsection links (`calibre-web/cps/templates/feed.xml:6-14,136`).
- **Response Content-Type:**
  - calibre-web: `application/atom+xml; charset=utf-8` (`calibre-web/cps/opds.py:529-535`).
  - Kavita: `application/xml` (`OPDSController.cs:648-656`).
  - Komga: negotiates atom, xml or text/xml (`OpdsController.kt:103`).
  - Use `application/atom+xml;profile=opds-catalog;kind=...; charset=utf-8`.
- **Required feed elements:** `<id>`, `<title>`, `<updated>` (RFC 3339), `<author><name>`,
  `link rel="self"`, `link rel="start"` (the root), optionally `rel="up"`, and
  `link rel="search" type="application/opensearchdescription+xml"`.
- **Navigation entries:** `<entry><title/><id/><updated/><content type="text"/><link rel="subsection" type="...kind=navigation|acquisition" href=.../></entry>`
  (`calibre-web/cps/templates/index.xml:18-24`, Komga `OpdsController.kt:150-230`).
- **Acquisition entries** (book):
  - Elements: `title`, `id` (`urn:uuid:<uuid>`), `updated`, `author/name`*,
    `dcterms:language`, `published`, `category term=…`, and
    `content type="xhtml"` or `summary`.
  - Links:
    - `rel="http://opds-spec.org/acquisition"` with `type=<file mime>`, plus `length` and
      `title` in calibre-web (`feed.xml:121-124`). Kavita uses
      `http://opds-spec.org/acquisition/open-access` (`FeedLinkRelation.cs:19`). Komga falls
      back to `application/octet-stream` when the mime type is unknown (`OpdsLink.kt:56-63`).
    - `rel="http://opds-spec.org/image"` for the cover and
      `rel="http://opds-spec.org/image/thumbnail"` for the thumbnail, both `type="image/jpeg"`
      (`feed.xml:117-120`, `OpdsLink.kt:34-53`, `FeedLinkRelation.cs:14-15`).
- **Pagination:** `rel="next"` / `rel="previous"`. Kavita uses `prev` (`OpdsService.cs:968-1001`)
  and calibre-web also emits `first` (`feed.xml:15-30`).
  - calibre-web: `?offset=N`.
  - Komga: `?page=N`, 0-based, Spring `Pageable` (`OpdsController.kt:129-148`).
  - Kavita: `?pageNumber=N`, page size 20 (`OpdsService.cs:47`).
  - Kavita also sets `opensearch:itemsPerPage` (`OpdsService.cs:1001`).
- **Search:** an OpenSearch 1.1 description document, e.g. calibre-web's
  `/opds/osd` (`calibre-web/cps/templates/osd.xml:1-16`):
  ```xml
  <OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/">
    <ShortName>…</ShortName><Description>…</Description>
    <Url type="application/atom+xml" template="/opds/search?query={searchTerms}"/>
    <InputEncoding>UTF-8</InputEncoding><OutputEncoding>UTF-8</OutputEncoding>
  </OpenSearchDescription>
  ```
  - Komga's template is `.../series?search={searchTerms}` (`OpdsController.kt:232-238`).
  - Kavita's is `{prefix}{apiKey}/series?query={searchTerms}`, served at `/search`
    (`OPDSController.cs:495-518`).
  - calibre-web *also* puts a templated `rel="search" type="application/atom+xml" href=".../search/{searchTerms}"`
    straight into each feed (`index.xml:9-11`). Some clients use that directly, so it is cheap
    to include both.

### 2.2 What each server exposes

- **calibre-web**: everything under `/opds` (`calibre-web/cps/opds.py:46-497`):
  - Root: `/opds`.
  - Lists: `/opds/books` (by letter), `/opds/new`, `/opds/discover`, `/opds/rated`,
    `/opds/hot`, `/opds/author[/letter/x|/<id>]`, publisher, category, series, ratings,
    formats, language, `/opds/shelfindex`, `/opds/shelf/<id>`, `/opds/readbooks`,
    `/opds/unreadbooks`.
  - Search: `/opds/search?query=`, `/opds/search/<q>`.
  - Download: `/opds/download/<id>/<fmt>/`, which sniffs the User-Agent (`opds.py:438-444`).
  - Covers: `/opds/cover/<id>` and `/opds/thumb_240_240/<id>` (`opds.py:472-478`).
  - Auth: **HTTP Basic**, or a Guest account if anonymous browsing is on, or a reverse-proxy
    header (`calibre-web/cps/usermanagement.py:61-84`).
- **Komga**: `/opds/v1.2/` (`komga/.../opds/v1/OpdsController.kt:79-103`):
  - Lists: `catalog` (root), `ondeck`, `keep-reading`, `series[?search=&publisher=]`,
    `series/latest`, `books/latest`, `libraries[/id]`, `collections[/id]`, `readlists[/id]`,
    `publishers`, `series/{id}`.
  - Search: `search` (the OSD).
  - Pages: `books/{id}/pages/{n}` for page streaming (`OpdsController.kt:698-760`).
  - Auth: **HTTP Basic** or the `X-API-Key` header (`SecurityConfiguration.kt:103-115,235-239`).
  - Book entries link `books/{id}/thumbnail/small` (thumbnail), `books/{id}/thumbnail`
    (image) and `books/{id}/file/{filename}` (acquisition) (`OpdsController.kt:763-790`).
- **Kavita**: `/api/opds/{apiKey}/...`, with the **API key in the path** so that clients
  without auth support still work (`OPDSController.cs:46-640`, `OpdsService.cs:49`):
  - Root, `libraries`, `want-to-read`, `collections`, `reading-list`, `recently-added`,
    `recently-updated`, `on-deck`, `series?query=`, `search` (the OSD), `series/{id}`.
  - Downloads: `.../chapter/{id}/download/{filename}`, with the filename in the URL so that
    clients name files sensibly.
  - Page streaming: `image?…&pageNumber=` (`OPDSController.cs:679-...`).
- **calibre (desktop content server)**: `/opds`, `/opds/navcatalog/{which}`,
  `/opds/category/...`, `/opds/search/{query}` (`calibre/src/calibre/srv/opds.py:890-1085`).

### 2.3 Recommended minimal set (KOReader + common iOS readers)

What clients need is the common denominator of the three servers. KOReader's OPDS browser does
HTTP Basic (user/password per catalog), follows `subsection` and `next` links, uses the OSD
search, downloads via any `acquisition*` rel, and supports the PSE stream rel
**[uncertain: verify against the KOReader OPDS plugin, not in refs]**. iOS clients (Panels,
Chunky, KyBook, Readest) all accept Basic auth over HTTPS **[uncertain per client]**.

1. `GET /opds` returns the root navigation feed with self, start, the search OSD link and the
   templated search link, plus entries "Recently added", "All books", "Authors", "Series",
   "Shelves", and "Continue reading" (optional).
2. `GET /opds/books?page=N` returns an acquisition feed with 50 entries per page and next/previous.
3. `GET /opds/authors`, `/opds/authors/{id}`, `/opds/series`, `/opds/series/{id}` (sorted by
   series index), and `/opds/shelves/{id}`.
4. `GET /opds/search.xml` returns the OSD. `GET /opds/search?q={searchTerms}` returns an
   acquisition feed.
5. `GET /opds/books/{id}/file/{original_filename}` serves the original bytes with
   `Content-Type` from the extension: epub `application/epub+zip`, pdf `application/pdf`, cbz
   `application/vnd.comicbook+zip` (or `application/x-cbz`), kepub `application/kepub+zip`.
   Send `Content-Length`, `Content-Disposition` with an RFC 5987 `filename*`
   (calibre-web helper.py:1125-1128), and support Range requests. Put the filename in the URL
   as Kavita and Komga do.
6. `GET /opds/books/{id}/cover` and `/opds/books/{id}/thumbnail` serve JPEGs.
7. Auth: **Basic over HTTPS**, using a per-user "app password" separate from the web login.
   Optionally offer an `/opds/k/{token}/...` path-token variant for clients that can't do auth.
   On a missing or invalid credential, return `401` with
   `WWW-Authenticate: Basic realm="kutup-home-books"`.
8. Use stable `urn:uuid:` ids and real `updated` timestamps, because some clients cache by id.
   Avoid `&` in ids.

**OPDS 2.0 (brief).** This is JSON (`application/opds+json`, publications
`application/opds-publication+json`, auth document `application/opds-authentication+json`).
Komga serves it at `/opds/v2/` and returns an **Authentication Document** on 401, pointed to
by a `Link: <…/opds/v2/auth>; rel="http://opds-spec.org/auth/document"` header
(`komga/.../interfaces/api/dto/Constants.kt:5-7`, `infrastructure/security/OpdsAuthenticationEntryPoint.kt:20-40`).
foliate-js has an OPDS 1→2 parser (`foliate-js/README.md:322-338`). This can come later.

**OPDS-PSE (page streaming, brief).** A link
`rel="http://vaemendis.net/opds-pse/stream"` with `type="image/jpeg"` and
`href="…/pages/{pageNumber}"`, plus the attributes `pse:count`, `pse:lastRead` and
`pse:lastReadDate` in namespace `http://vaemendis.net/opds-pse/ns`
(`komga/.../opds/v1/dto/OpdsLink.kt:74-89`, `Kavita/.../FeedLink.cs:27-40`).
- Kavita says `lastRead` starts at 1 (`FeedLink.cs:31`).
- Komga uses 0-based page numbers in the URL template **[uncertain]**.
- Kavita saves progress whenever a page is fetched (`OPDSController.cs:679-700`).
- This is useful for CBZ later.

---

## 3. Kobo sync

### 3.1 Pointing the device at the server

Edit `.kobo/Kobo/Kobo eReader.conf` on the device's USB storage. Under the
`[OneStoreServices]` section **[section name from community knowledge, not in refs]**, set:

```
api_endpoint=https://books.example.lan/kobo/<token>
```

See `Calibre-Web-Automated/cps/templates/generate_kobo_auth_url.html:5-8`. The default value is
`https://storeapi.kobo.com`.
- The device must already be signed in to a Kobo account, or be in the "no account" state that
  the store permits. The store's own auth (UserKey/DeviceId, Bearer tokens) is ignored by every
  reimplementation (`calibre-web/cps/kobo_auth.py:20-60` research notes).
- The **token in the path is the only auth.** Token formats:
  - calibre-web: `hexlify(urandom(16))`, with no expiry (`kobo_auth.py:104`,
    `generate_auth_token`).
  - Komga: an API key matched by regex `/kobo/([\w-]+)` (`SecurityConfiguration.kt:223-227`).
  - Kavita: `/kobo/{apiKey}` (`Kavita/Kavita.Server/Controllers/KoboController.cs:37`).
- Treat the token like a password. It also appears in every download and cover URL we hand out.
  Make it revocable, one per device, and redact it in logs (Kavita redacts
  `/(kobo|opds|koreader)/[^/]+`, `Kavita/Kavita.Server/Logging/LogLevelOptions.cs:153`).

### 3.2 Endpoints: implemented vs proxied

All paths are relative to `/kobo/<token>`.

| Endpoint | calibre-web (`calibre-web/cps/kobo.py`) | Komga (`komga/.../interfaces/api/kobo/KoboController.kt`) | Notes |
|---|---|---|---|
| `GET ""` (top level) | `{}` (`:947-950`) | — | |
| `GET /v1/initialization` | implemented: proxy to the store for Resources, else a built-in list, then rewrite (`:1073-1144`) | same (`:192-229`) | Always returns header **`x-kobo-apitoken: e30=`** (base64 of `{}`) |
| `POST /v1/auth/device`, `/v1/auth/refresh` | proxy, else dummy `{AccessToken, RefreshToken, TokenType:"Bearer", TrackingId, UserKey}` (`:1040-1070`) | same (`:234-256`) | |
| `GET /v1/library/sync` | implemented (`:141-305`) | implemented (`:269-515`) | core, see 3.4 |
| `GET /v1/library/{id}/metadata` | `[BookMetadata]`, proxied if the book is unknown (`:335-350`) | same (`:518-530`) | |
| `GET/PUT /v1/library/{id}/state` | implemented (`:759-819`) | implemented (`:535-648`) | see 3.5 |
| `DELETE /v1/library/{id}` | archive and un-sync, **204** (`:953-968`) | **not implemented**, falls to the catch-all | see 3.7 |
| `POST/DELETE/PUT /v1/library/tags...` | shelves (`:507-670`) | — (read lists are pushed only as tags) | see 3.8 |
| cover image | `/{uuid}/{w}/{h}[/{q}]/{grey}/image.jpg` (`:916-944`) | `/v1/books/{id}/thumbnail/{w}/{h}[/{q}]/{grey}/image.jpg` (`:716-746`) | |
| book download | `/download/{book_id}/{fmt}` (`:1147-1151`) | `/v1/books/{id}/file/epub?convert_kepub=bool` (`:650-712`) | |
| `/v1/user/*`, `/v1/analytics/*`, `/v1/products/*`, `/v1/deals`, `/v1/affiliate`, `/v1/assets` | proxied (GET as **307 redirect**, other methods proxied server-side), else `{}` (`:108-130,971-1037`) | catch-all `{*path}`: proxied, else `{}` (`:748-758`) | |
| `GET /v1/analytics/gettests` | `{"Result":"Success","TestKey":<X-Kobo-userkey>,"Tests":{}}` (`:1005-1012`) | (commented out) | |
| `GET /v1/user/loyalty/benefits` | `{"Benefits":{}}` (`:995-1001`) | catch-all | |
| `/api/v3/content/{id}/annotations`, `checkforchanges` | CWA only (`Calibre-Web-Automated/cps/readingservices.py:490-610`) | — | Kavita has it too (`Kavita/.../KoboAnnotationController.cs:23-176`). Requires rewriting `reading_services_host` |

**Proxy mode** (an optional "also show Kobo store purchases" mode) forwards the request to
`https://storeapi.kobo.com/<path after token>` without the Host header
(`calibre-web/cps/kobo.py:68-105`). **Never redirect non-GET requests**: "The Kobo device turns
other request types into GET requests on redirects" (`kobo.py:113-115`). For v1 we can skip
the proxy and answer `{}` (or `[]`) for everything we don't implement. That is what both servers
do when the proxy is off.

### 3.3 `/v1/initialization` resource rewriting

The response is `{"Resources": {...~150 URL keys...}}`. Take the store's Resources when
proxying, or a built-in copy otherwise. calibre-web has a full list at `kobo.py:1154-1318`, and
Komga a newer one at `KoboProxy.kt:150-350`. Then override:
- `image_host` → our origin.
- `image_url_template` → `<origin>/kobo/<token>/v1/books/{ImageId}/thumbnail/{Width}/{Height}/false/image.jpg`.
- `image_url_quality_template` → `.../{ImageId}/thumbnail/{Width}/{Height}/{Quality}/{IsGreyscale}/image.jpg`
  (Komga `KoboController.kt:205-222`, Kavita `KoboController.cs:76-82`).
- `library_sync` → `<origin>/kobo/<token>/v1/library/sync`. calibre-web does this
  (`kobo.py:1118,1137`). Komga does **not**, and still works, which suggests the firmware builds
  the sync URL from `api_endpoint` **[uncertain; rewrite it anyway]**.
- `reading_services_host` → ours, only if we implement annotations. Kavita does this always
  (`KoboController.cs:82`) and CWA only with Hardcover annotations on
  (`Calibre-Web-Automated/cps/kobo.py:1453-1454`).

Kobo's own templates use `{ImageId}/{Width}/{Height}/{Quality}/{IsGreyscale}`
(`KoboProxy.kt:236-237`). calibre-web substitutes lowercase `{width}`/`{height}`
(`kobo.py:1103-1117`), and it works. **[uncertain]** Whether the firmware is case-insensitive.
Copy Kobo's casing.

### 3.4 `/v1/library/sync`

**Request:** `GET` with header `x-kobo-synctoken: <opaque>` (absent on the first sync). The
device echoes back whatever token we last sent.

**Response:** `200`, `Content-Type: application/json; charset=utf-8`, body = a JSON **array** of
single-key objects, plus the headers:
- `x-kobo-synctoken: <new token>`.
- `x-kobo-sync: continue` when more pages remain. The device then calls sync again
  immediately with the new token.

The page limit is 100 items in calibre-web (`SYNC_ITEM_LIMIT`, `kobo.py:59`); Komga makes it
configurable (`syncItemLimit`). When proxying, the store's `x-kobo-sync`, `x-kobo-sync-mode`
and `x-kobo-recent-reads` are passed through (`kobo.py:308-332`).

Item kinds (`komga/.../kobo/dto/SyncResultDto.kt`, `calibre-web/cps/kobo.py:222-305`):
```json
[
 {"NewEntitlement":     {"BookEntitlement": {...}, "BookMetadata": {...}, "ReadingState": {...}}},
 {"ChangedEntitlement": {"BookEntitlement": {...}, "BookMetadata": {...}}},
 {"ChangedProductMetadata": {...BookMetadata...}},
 {"ChangedReadingState": {"ReadingState": {...}}},
 {"NewTag": {"Tag": {...}}}, {"ChangedTag": {"Tag": {...}}}, {"DeletedTag": {"Tag": {"Id": "...", "LastModified": "..."}}}
]
```

**BookEntitlement** (`calibre-web/cps/kobo.py:377-392`, `komga/.../dto/BookEntitlementDto.kt`):
```json
{"Accessibility":"Full","ActivePeriod":{"From":"2025-01-01T08:00:00Z"},"Created":"…Z",
 "CrossRevisionId":"<id>","Id":"<id>","IsRemoved":false,"IsHiddenFromArchive":false,
 "IsLocked":false,"LastModified":"…Z","OriginCategory":"Imported","RevisionId":"<id>","Status":"Active"}
```
All the ids are the same book id. calibre-web uses the calibre UUID and Komga its book id.
**Use a stable UUID per book.**

**BookMetadata** (`calibre-web/cps/kobo.py:438-504`, `komga/.../dto/KoboBookMetadataDto.kt`):
```json
{"Categories":["00000000-0000-0000-0000-000000000001"],"Genre":"00000000-0000-0000-0000-000000000001",
 "CoverImageId":"<id or id-<mtime>>","CrossRevisionId":"<id>","EntitlementId":"<id>","RevisionId":"<id>","WorkId":"<id>",
 "Title":"…","Description":"…html…","Language":"en",
 "ContributorRoles":[{"Name":"Author"}],"Contributors":["Author"],
 "Publisher":{"Imprint":"","Name":"…"},"PublicationDate":"…Z",
 "Series":{"Name":"…","Number":1,"NumberFloat":1.0,"Id":"<uuid3(name)>"},
 "CurrentDisplayPrice":{"CurrencyCode":"USD","TotalAmount":0},"CurrentLoveDisplayPrice":{"TotalAmount":0},
 "IsEligibleForKoboLove":false,"IsInternetArchive":false,"IsPreOrder":false,"IsSocialEnabled":true,
 "ExternalIds":[],"PhoneticPronunciations":{},
 "DownloadUrls":[{"Format":"KEPUB","Size":123456,"Url":"https://…/kobo/<token>/…","Platform":"Generic","DrmType":"None"}]}
```
- `Language` is a 2-letter code; calibre-web converts from ISO 639-3 (`kobo.py:432-435`).
- `Series.Id` is a deterministic `uuid3(NAMESPACE_DNS, name)` (`kobo.py:490-494`).
- `DownloadUrls[].Format` is one of `KEPUB`, `EPUB3`, `EPUB`, `EPUB3FL`. Komga's rules
  (`KoboController.kt:766-790`): fixed layout (`rendition:layout=pre-paginated`) gets
  **EPUB3FL** with no conversion; an existing KEPUB, or available kepubify, gets **KEPUB**;
  everything else **EPUB3**. calibre-web does the same (`kobo.py:438-462`).
- `Size` should be the size of the file actually served. Komga stores the converted KEPUB size
  for this (`KepubConverter.kt:173-174`, `KoboController.kt:784`).
- **Cover cache busting:** CWA sets `CoverImageId = "<uuid>-<cover mtime>"` and strips the
  suffix again when serving (`Calibre-Web-Automated/cps/kobo_cover_cache.py:19-51`,
  `kobo.py:581-600`). Otherwise the device never refetches a changed cover.

**ReadingState** (`calibre-web/cps/kobo.py:857-913`, `komga/.../dto/ReadingStateDto.kt`,
`BookmarkDto.kt`, `LocationDto.kt`, `StatusInfoDto.kt`):
```json
{"EntitlementId":"<id>","Created":"…Z","LastModified":"…Z","PriorityTimestamp":"…Z",
 "StatusInfo":{"LastModified":"…Z","Status":"ReadyToRead|Reading|Finished","TimesStartedReading":1,"LastTimeStartedReading":"…Z"},
 "Statistics":{"LastModified":"…Z","SpentReadingMinutes":12,"RemainingTimeMinutes":140},
 "CurrentBookmark":{"LastModified":"…Z","ProgressPercent":37,"ContentSourceProgressPercent":52,
                    "Location":{"Value":"kobo.12.3","Type":"KoboSpan","Source":"OEBPS/ch05.xhtml"}}}
```
- `ProgressPercent` is the whole book (0–100) and `ContentSourceProgressPercent` is within
  `Source`. calibre-web sends whole numbers as ints (`kobo.py:892-896`).
- Timestamps: calibre-web uses `%Y-%m-%dT%H:%M:%SZ` (`kobo.py:133-138`) and Kavita
  `yyyy-MM-ddTHH:mm:ss.fffffffZ` (`Kavita/Kavita.Services/Helpers/Kobo/KoboJsonOptions.cs:35`).
  Both work. Always UTC with `Z`.
- JSON keys are **PascalCase** everywhere.

**Sync token / state tracking.** Two designs:
- calibre-web packs timestamps into a base64 JSON token:
  `{"version":"1-1-0","data":{"raw_kobo_store_token","books_last_modified","books_last_created","archive_last_modified","reading_state_last_modified","tags_last_modified"}}`
  (`calibre-web/cps/services/SyncToken.py:48-172`). It also keeps a per-user
  `KoboSyncedBooks` table to avoid re-sending books (`kobo.py:157-162,281`). Token values that
  contain a `.` are store tokens (`SyncToken.py:111-113`).
- **Komga (MIT, better):** the token is `"KOMGA." + base64(json{ongoingSyncPointId, lastSuccessfulSyncPointId, rawKoboSyncToken})`
  (`komga/.../infrastructure/kobo/KomgaSyncTokenGenerator.kt:13-63`). A **SyncPoint** is a
  server-side snapshot of the book set (id, file mtime, metadata mtime, read-progress mtime) at
  sync start. Each sync diffs `from` (last successful) against `to` (ongoing): books added,
  changed and removed, changed reading states, read lists added, changed and removed. It pages
  through them until there are none left, then promotes `to` to `lastSuccessful` and deletes the
  old point (`KoboController.kt:269-515`). This makes deletions and pagination correct and
  idempotent if the device retries. **Recommended model for SQLite.**
- Komga's token parser also understands calibre-web and store tokens, so a device can migrate
  without a reset (`KomgaSyncTokenGenerator.kt:20-53`).

**Quirks encoded in Komga:**
- A changed book is sent **as both `NewEntitlement` and `ChangedProductMetadata`**
  (`KoboController.kt:364-390`).
- Changed books are *also* sent as `ChangedReadingState`, "because Kobo does not process
  ChangedEntitlement even if it contains a ReadingState" (`KoboController.kt:401-412`).
- A removed book is sent as `ChangedEntitlement` with `IsRemoved: true` and stub metadata
  (`KoboController.kt:391-399,804-815`).
- calibre-web sends `NewEntitlement` vs `ChangedEntitlement` depending on
  `created > books_last_created` (`kobo.py:236-245`).

### 3.5 Reading state PUT

`PUT /v1/library/{id}/state`, body:
`{"ReadingStates":[{ "EntitlementId", "LastModified", "StatusInfo":{...}, "Statistics":{...}, "CurrentBookmark":{"ProgressPercent", "ContentSourceProgressPercent", "Location":{"Value","Type","Source"}} }]}`.
Any of the three sub-objects may be missing or null (`calibre-web/cps/kobo.py:770-812`). The
header `X-Kobo-deviceid` identifies the device (`komga/.../infrastructure/kobo/KoboHeaders.kt:3-8`).

Response 200:
```json
{"RequestResult":"Success","UpdateResults":[{"EntitlementId":"<id>",
  "CurrentBookmarkResult":{"Result":"Success"},"StatisticsResult":{"Result":"Success"},
  "StatusInfoResult":{"Result":"Success"},"LastModified":"…Z","PriorityTimestamp":"…Z"}]}
```
(`kobo.py:772-819`, `komga/.../dto/ReadingStateUpdateResultDto.kt`). Komga also uses
`"Ignored"` and `"Failure"`, values it admits it "made up" (`ResultDto.kt`).

`GET /v1/library/{id}/state` returns `[ReadingState]`.

Gotchas:
- When `Status=Finished`, Kobo sends the *first* resource as the location, so ignore the
  location and mark the book complete (`KoboController.kt:586-598`).
- Komga rejects a PUT without `Location` or `ContentSourceProgressPercent` (400)
  (`KoboController.kt:575-576`). Better to accept partial updates as calibre-web does.
- Kobo's `Location.Value` is a koboSpan id (`kobo.P.S`) inside `Source`, which is only
  meaningful for the KEPUB we served. Mapping it to a web-reader CFI means finding the span in
  the KEPUB, which is what Kavita does (`Kavita/Kavita.Services/Helpers/Kobo/KoboPositionHelper.cs:1-216`).
  Keep the raw Kobo location alongside our own locator.

### 3.6 Covers and downloads

- Cover: `GET …/v1/books/{ImageId}/thumbnail/{w}/{h}[/{quality}]/{isGreyscale}/image.jpg`
  returns `image/jpeg` (convert if needed, `KoboController.kt:716-746`). calibre-web picks
  small, medium or large by `height` > 500 or > 1000 (`kobo.py:916-930`). For unknown ids:
  307 to `https://cdn.kobo.com/book-images/...` in proxy mode, else 404 (`kobo.py:932-944`).
- Download: auth via the URL token only. Serve `Content-Length` and the right size. Komga sends
  `Content-Disposition: attachment; filename*=…kepub.epub` and caches converted KEPUBs for
  5 minutes, keyed by `bookId-fileMtime` (`KoboController.kt:181-187,650-714`). calibre-web
  converts EPUB to KEPUB *during sync* if kepubify is configured and no KEPUB exists
  (`kobo.py:225-227`). Komga converts lazily on download. Lazy conversion with a persistent
  cache keyed by content hash is the better fit for us (plain folders: put the cache in a
  `.kutup/` side folder or the data dir, never next to the user's files unless asked).

### 3.7 Deletion and archive

- When the user deletes a book on the device:
  - calibre-web marks it archived for that user, removes it from `KoboSyncedBooks`, and returns
    **204** (`kobo.py:953-968`).
  - Komga has no handler, so the catch-all returns `{}` with 200 (or proxies), and the next sync
    may resend the book **[uncertain]**.
  - Our plan: record a per-user, per-device "removed from device" flag and don't re-send the
    book until the user re-adds it.
- When we remove a book from the library, or from the synced shelf: send `ChangedEntitlement`
  with `IsRemoved: true`. CWA added this "two-way" removal for shelf-only sync
  (`Calibre-Web-Automated/cps/kobo.py:186-230`). Komga does it through SyncPoint diffs
  (`booksRemoved`).

### 3.8 Shelves (Kobo "collections" = Tags), if easy

- Server to device, in the sync stream: `NewTag`/`ChangedTag` with
  `{"Tag":{"Id","Created","LastModified","Name","Type":"UserTag","Items":[{"RevisionId":"<bookId>","Type":"ProductRevisionTagItem"}]}}`,
  and `DeletedTag` with `{"Tag":{"Id","LastModified"}}` (`calibre-web/cps/kobo.py:672-756`,
  `komga/.../dto/TagDto.kt`).
- Device to server:
  - `POST /v1/library/tags` with `{"Name","Items":[…]}` returns 201 and the new id as a JSON
    string.
  - `PUT /v1/library/tags/{id}` with `{"Name"}` renames.
  - `DELETE /v1/library/tags/{id}` deletes.
  - `POST /v1/library/tags/{id}/items` with `{"Items":[…]}` adds items.
  - `POST /v1/library/tags/{id}/items/delete` removes items.
  - (`calibre-web/cps/kobo.py:507-670`.) Komga is one-way only (read lists become tags).
  - Start one-way.

### 3.9 Most likely to break with firmware updates

1. **`/v1/initialization` Resources.** Firmware adds keys, and a built-in list that is too old
   can break store screens or features. Both projects hard-code large snapshots that need
   refreshing (`kobo.py:1154-1318`, `KoboProxy.kt:150-350`). If we don't proxy, keep the list
   updatable as data, not code.
2. **Sync item semantics.** The NewEntitlement/ChangedEntitlement/ReadingState interplay has
   only been found by trial and error (see Komga's comments at `KoboController.kt:401-402`).
   Pagination via `x-kobo-sync: continue` also hangs the device if we never stop setting it.
3. **Auth endpoints.** If firmware starts validating `/v1/auth/device` tokens or requiring the
   `x-kobo-apitoken` header semantics, the dummy responses break.
4. **KEPUB rendering and koboSpan requirements.** Highlights and reading position depend on the
   span ids; kepubify tracks renderer bugs (`FullScreenFixes` for firmware older than 4.19.11911,
   `kepubify/kepub/kepub.go:34-37`).
5. **Reading services** (`/api/v3/content/...` annotations). These are newer and undocumented,
   and only Kavita and CWA attempt them.
6. Timestamps and date formats, and how the device handles HTTP redirects, URL encoding and
   TLS (self-signed certs are generally not accepted **[uncertain]**).

---

## 4. EPUB → KEPUB (kepubify)

What `kepub.Convert` does (`kepubify/kepub/convert.go:25-74`, `kepub/content.go:56-112`):
- **Content documents:**
  - Lenient HTML5-ish parsing, then polyglot XHTML output.
  - Charset is normalised to UTF-8.
  - Adds Kobo style hacks, `<style class="kobostylehacks">div#book-inner { margin-top: 0; margin-bottom: 0;}</style>`
    (`kepub/kobo.go:94-110`).
  - Wraps the body content in `<div id="book-columns"><div id="book-inner">…</div></div>`
    (`kobo.go:78`).
  - Wraps text in `<span class="koboSpan" id="kobo.P.S">`, splitting at sentence boundaries.
    `P` increments at each `p`, `ol`, `ul`, `table`, `h1`–`h6` and `img`, and `S` per segment
    within it. Each `img` gets its own span. There are no spans inside `script`, `style`,
    `pre`, `audio`, `video`, `svg`, `math`, `textarea` or `title` (`kobo.go:244-262,302-315`).
  - Strips Adobe Adept tags and MS Office junk.
  - Options: smart punctuation, extra CSS, hyphenation, find/replace (`kepub/kepub.go:18-58`).
- **OPF:**
  - **Adds `properties="cover-image"`** to the cover item, because "Kobo only supports the
    EPUB3-style method" (`convert.go:43-48`, `kepub/opf.go:60-101`).
  - Removes Calibre cruft.
  - Percent-encodes manifest hrefs, and rewrites NCX/nav/hyperlink hrefs to that encoding.
    Kobo treats `a b.html` and `a%20b.html` as different files, which doubles the page count
    (`convert.go:53-66`).
  - Optional dummy title page heuristic.
- Drops `calibre_bookmarks.txt`, iBooks, macOS and Windows metadata files.
- An existing KEPUB (a koboSpan with id `kobo.N.M` present) gives `ErrAlreadyKepub` unless
  `ReprocessKepub` is set (`convert.go:29-32`).
- The output is **deterministic**: byte-identical for the same versions (`convert.go:72-73`).
  That matters for caching and for KOReader hashes, if anyone reads KEPUBs in KOReader.
- **Security:** for untrusted EPUBs, pass a `zip.Reader` or an in-memory FS, not an on-disk
  directory, because paths are not sanitised (`convert.go:68-70`).

**How the references invoke it (all as a subprocess):**
- calibre-web: `[kepubify, <book>.epub, "-o", <dir>, "-i"]`, then globs `*.kepub.epub` and copies
  it to `<book>.kepub` (`calibre-web/cps/tasks/convert.py:224-260`, same in
  `Calibre-Web-Automated/cps/tasks/convert.py:206-240`).
- CWA's ingest and library conversion: `kepubify --inplace --calibre --output <tmp> <epub>`,
  where `--calibre` produces `.kepub` instead of `.kepub.epub`
  (`Calibre-Web-Automated/scripts/ingest_processor.py:778`, `scripts/convert_library.py:507`).
- Komga: `[kepubify, <book>.epub, "-o", <tmp>/<name>.kepub.epub]`, a 10 s timeout, a non-zero
  exit or missing output means failure. Comment: "kepubify will only convert when the
  destination name has the .kepub.epub extension" (`komga/.../infrastructure/kobo/KepubConverter.kt:126-177`).
- CLI flags: `-o/--output`, `-i/--inplace`, `-u/--update`, `--calibre`,
  `--smarten-punctuation`, `-c/--css`, `--hyphenate`, `--no-hyphenate`,
  `--fullscreen-reading-fixes`, `--[no-]add-dummy-titlepage`, `-r/--replace`, `--charset`,
  `--reprocess-kepub` (`kepubify/main.go:26-57`).

**Library or CLI?** Both:
- It is a Go library: `github.com/pgaskin/kepubify/v5/kepub`, with
  `kepub.Convert(ctx, w io.Writer, r fs.FS, opt kepub.Options) error` and
  `kepub.TransformContent(...)` (`kepubify/go.mod:1`, `kepub/convert.go:74`, `kepub/content.go:113`).
  It needs Go 1.26 (`go.mod:3`).
- There is also a WASM/JS build (`kepubify/js/README.md`, the npm package `kepubify`).
- From Rust the practical options are:
  - (a) subprocess to the static binary, with a timeout, run in our sandbox. This is the
    simplest, and what everyone does.
  - (b) a tiny Go `c-shared` wrapper. This complicates the build.
  - (c) run the WASM build under wasmtime. Sandboxed by construction, but heavier.
- **Recommend (a)** with the MIT binary pinned to a version, and a cache keyed by
  `(source sha256, kepubify version, options)`.

---

## 5. foliate-js (web reader)

- **No build step:** native ES modules. Import `view.js`; it registers the custom element
  `<foliate-view>` (`foliate-js/README.md:28-71`). It needs no bundler, but `npm run build`
  (rollup) exists for vendoring.
  - EPUB needs `vendor/zip.js` (dynamic import), MOBI needs `vendor/fflate.js`, and PDF needs
    `vendor/pdfjs` (`view.js:30-35,79-123`).
  - Serve the `foliate-js` folder as static files from our React app, for example by copying
    it into `public/` and loading it with a dynamic `import()`.
- **Opening a book:**
  ```js
  import '/foliate-js/view.js'
  const view = document.createElement('foliate-view'); container.append(view)
  await view.open(blobOrFileOrUrl)          // or any object implementing the "book" interface
  await view.init({ lastLocation: savedCfi, showTextStart: true })  // resume or start
  ```
  - `open(string)` runs `fetch(url)` and wraps the **whole response in a File**, named from the
    URL path (`view.js:72-77`). Two consequences:
    - (1) The entire file is downloaded before rendering. For range-based streaming, implement
      a custom `loader` with `entries`, `loadText(name)` and `loadBlob(name)` over HTTP Range
      requests (`README.md:119-130`).
    - (2) Format detection uses magic bytes plus the **filename/MIME**. CBZ is recognised only
      if the type is `application/vnd.comicbook+zip` or the name ends in `.cbz`, so our book
      URLs should end with the real extension (`view.js:8-28`).
  - Auth: a `fetch` from the same origin sends cookies. To use a bearer token, fetch the file
    yourself and pass a `Blob`/`File`.
  - Opening a `Blob` from our own `fetch` is the most controllable path.
- **Events** (`README.md:144-167`, `view.js:326-337`):
  - `relocate`: `e.detail = { fraction, section:{current,total}, location:{current,next,total}, time:{…}, tocItem, pageItem, cfi, range }`.
    `fraction` is **whole-book progress in 0..1** in foliate's "size domain". The size is the
    byte length of each linear section; non-linear sections count as 0
    (`progress.js:58-95`; the reader uses `new SectionProgress(sections, 1500, 1600)`,
    `reader.js:242`). `cfi` is an EPUB CFI string for the current visible range.
  - `load` (`{doc,index}`) fires per section, as do `link`, `external-link`,
    `create-overlay`, `draw-annotation` and `show-annotation`.
  - Navigation: `view.goTo(cfi|href|index)`, `view.goToFraction(f)`, `view.prev()`,
    `view.next()`, and `view.lastLocation`.
- **How readest stores progress** (AGPL; behaviour only):
  - Per-book `BookConfig` with `location` (CFI), `progress: [page, total]` (1-based), and
    `xpointer` (for KOReader interop) (`readest/apps/readest-app/src/types/book.ts:717-724`).
  - On relocate it writes `progress` and `location` into the book's config, primary view only
    (`readest/apps/readest-app/src/store/readerStore.ts:503-555`).
  - The full `BookProgress` also holds `fraction`, `index`, `sectionHref` and so on
    (`types/book.ts:611-625`).
  - Readest's library identity is the partialMD5 of the file (`services/bookService.ts:527`),
    the same as KOReader's, so its KOSync digest equals `book.hash` (`KOSyncClient.ts:336-340`).
- **Security:** EPUB scripts cannot be sandboxed (they are same-origin `blob:` iframes, and a
  WebKit bug forces `allow-scripts`). **A CSP that blocks all scripts except `'self'` is
  mandatory** (`README.md:74-84`). Serve the reader page with
  `Content-Security-Policy: script-src 'self'; object-src 'none'` at minimum, and keep the
  reader on a path that has no access to admin APIs.
- License: **MIT**, with the vendored zip.js (BSD-3), fflate (MIT) and PDF.js (Apache-2.0).
  We can ship it.

**What we store for web reading:** `{book_id, user_id, cfi, fraction, spine_index, updated_at, device}`.
When KOReader pushes, map `DocFragment[N]` to spine index `N-1` and keep the raw XPointer.
Converting XPointer to CFI precisely is a project of its own (Readest's `xcfi.ts`, about 1000
lines, AGPL). For v1, jump to the spine item and then to `fraction`.

---

## 6. EPUB metadata and covers (brief)

- **Locating the OPF:** `META-INF/container.xml`, then
  `container/rootfiles/rootfile[@full-path]` (namespace `urn:oasis:names:tc:opendocument:xmlns:container`).
  Use the **first** rootfile (`kepubify/kepub/convert.go:380-431`, `foliate-js/epub.js:952-957`).
  Resolve every manifest href relative to the OPF's directory.
- **Cover detection order** (the union of the references; first match wins):
  1. EPUB3: `manifest/item[contains(@properties,'cover-image')]` (properties is a space-separated
     list) (`foliate-js/epub.js:669`, `komga/.../mediacontainer/epub/EpubExtractor.kt:59-61`,
     `calibre/src/calibre/ebooks/metadata/opf3.py:1055-1058`).
  2. EPUB2: `metadata/meta[@name='cover']/@content` → the manifest item with that id
     (`epub.js:670-673`, `EpubExtractor.kt:62-67`, `opf3.py:1062-1064`). calibre-web also
     tries matching `@properties` equal to that content (`calibre-web/cps/epub.py:164-170`).
  3. `manifest/item[@id='cover-image']`. calibre-web checks this *first*
     (`calibre-web/cps/epub.py:158-162`); Komga checks it last (`EpubExtractor.kt:68-69`).
  4. `guide/reference[@type~='cover']` → if it points at XHTML, parse it and take the first
     `img/@src`, or an SVG `image/@xlink:href` (`epub.js:674-675`, `calibre-web/cps/epub.py:172-193`).
     Note that calibre-web takes *any* guide reference, not only type=cover, which is a bug.
  5. calibre falls back to the first spine item if it is a raster image (`opf3.py:1066-1070`).
  6. Last resort (our choice): a manifest image whose name matches `cover` (kepubify's
     `--detect-cover` does something similar, `kepubify/main.go:54`).
- **Gotchas the references handle:**
  - Hrefs may be percent-encoded. Komga URL-decodes before the zip lookup
    (`EpubExtractor.kt:71`), and kepubify tries the decoded name first, then the raw one
    (`kepub/convert.go:508-523`). Paths can contain `../`, so normalise them.
  - calibre rejects cover items whose media-type contains `xml` or `html`. An SVG or XHTML
    "cover" is not a raster cover (`opf3.py:1045-1053`).
  - Media types appear with odd casing (readest has a test, `foliate-epub-media-type-case.test.ts`),
    and content docs are sometimes declared as `text/html` or `application/xml`
    (`kepubify/kepub/convert.go:444-450`). Compare case-insensitively.
  - Parse the XML with entity resolution and network access off (`resolve_entities=False, no_network=True`,
    `calibre-web/cps/epub.py:178`). In Rust, `quick-xml` doesn't expand external entities.
  - **Series:**
    - EPUB3: `meta[@property='belongs-to-collection']` with refines of
      `collection-type=series` and `group-position`.
    - Calibre style: `meta[@name='calibre:series']` and `calibre:series_index`
      (`calibre/src/calibre/ebooks/metadata/opf3.py:857-880`, `calibre-web/cps/epub.py:196-200`).
  - Fixed layout: `meta[@property='rendition:layout']` = `pre-paginated`. Kobo needs
    `EPUB3FL` (§3.4) and foliate uses its fixed-layout renderer.
  - Zip hygiene: `mimetype` must be the first entry and stored uncompressed when *writing*
    (`kepubify/kepub/convert.go:366-378`). When reading, tolerate anything. Bound decompressed
    sizes (zip bombs).
- `dc:identifier` (ISBN or UUID), `dc:title`, `dc:creator` (EPUB2 `opf:role`/`opf:file-as`
  attributes; EPUB3 `refines` with `role` and `file-as`), `dc:language`, `dc:date`,
  `dc:publisher`, `dc:description` (often HTML), `dc:subject`.

---

## Appendix: open questions to test on real hardware

1. Does KOReader's kosync accept a server that omits `timestamp`, and how does it behave? (Komga
   omits it. KOReader falls back to comparing percentage, `cwasync.koplugin/main.lua:851-856`.)
2. Does gin or KOReader require `Accept: application/vnd.koreader.v1+json` round-tripping, or
   a specific response Content-Type?
3. Kobo: is rewriting `library_sync` necessary? Are the `{Width}` placeholders case-sensitive?
   Does the current firmware need HTTPS with a publicly trusted certificate?
4. Kobo: what happens after `DELETE /v1/library/{id}` → 204 if the next sync still lists the
   book?
5. KOReader OPDS: which acquisition rels and mime types trigger download vs "unsupported"? Is
   `application/x-cbz` or `application/vnd.comicbook+zip` needed for CBZ?
