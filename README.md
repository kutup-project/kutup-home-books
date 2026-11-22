# kutup-home-books

Part of **Kutup Home**: self-hosted apps for the home that do not need Kutup's end-to-end encryption — one static binary + web UI each, one sign-in through kutup-home-accounts.

Self-hosted book library and reader — the **home edition** of Kutup apps: no encryption layer,
one static binary + static web UI, easy to deploy on a small server, VM or container.

- **Library from plain folders**: EPUB (metadata, covers, series), PDF and CBZ. Drop files into the
  folder (e.g. over a network share); a scanner picks them up. Moved files keep their reading progress.
- **Web reader** (foliate-js): paginated or scrolling, font size, light/sepia/dark, table of
  contents; the position is saved on the server.
- **OPDS 1.2 catalog** at `/opds` for KOReader, Panels, Chunky, KyBook, Readest …
- **KOReader progress sync** at `/kosync` (koreader-sync-server compatible). Positions written by
  KOReader are returned exactly as sent, so devices never jump back to a chapter start.
- **Categories** are the library's top-level folders; their names in each interface language go in
  the config (`[category_names.en]` `"Edebiyat" = "Literature"`).
- **Correct metadata in the files**: edit a book's details (or bulk-fix with `apply-metadata`) and
  the title/authors are written into the EPUB/PDF itself, so every reader app agrees.
- **App passwords** per device/app (OPDS + KOSync); the login passphrase is only for the web UI.
- EN/TR UI, users with their own progress, daily database copy into the library folder.

Stack: Rust (axum, tokio, sqlx/SQLite, quick-xml, zip, image) + React/TS/Vite with the Kutup UI kit.
Design: [docs/design.md](docs/design.md). Protocol notes: [docs/protocols.md](docs/protocols.md).
Later: Kobo sync, uploads, shelves, highlights.

## Build

```sh
pnpm -C web install && pnpm -C web build          # web/dist
cargo test
# static (musl) binary that runs on any Linux
docker run --rm -u $(id -u):$(id -g) -e CARGO_HOME=/cargo -v $HOME/.cargo/registry:/cargo/registry \
  -v $PWD:/src -w /src rust:1-alpine sh -c "cargo build --release --target-dir target-musl"
```

## Install

```sh
install -m 755 target-musl/release/kutup-home-books /usr/local/bin/
mkdir -p /usr/local/share/kutup-home-books && cp -r web/dist /usr/local/share/kutup-home-books/web
install -D -m 640 config.example.toml /etc/kutup-home-books/config.toml   # edit allowed_origins
useradd -r -M -s /usr/sbin/nologin -G <group owning the books> kutup-home-books
install -m 644 deploy/kutup-home-books.service /etc/systemd/system/ && systemctl enable --now kutup-home-books
sudo -u kutup-home-books kutup-home-books create-user NAME --admin   # prompts for the passphrase
```

Put it behind a TLS reverse proxy. In the web UI, **Devices & apps** creates app passwords and
shows the OPDS and KOReader addresses.

## License

**AGPL-3.0-only** — Copyright (c) 2026 Alperen Albayrak. See [LICENSE](LICENSE).

The Kutup name and logo are not granted by the AGPL; see [TRADEMARK.md](https://github.com/kutupbt/kutup/blob/main/TRADEMARK.md) in the main repository.

Third-party code: [foliate-js](https://github.com/johnfactotum/foliate-js) (MIT) is vendored
unmodified in `web/public/foliate-js` and keeps its own `LICENSE` file there; it bundles zip.js
(BSD-3-Clause), fflate (MIT) and PDF.js (Apache-2.0) under `vendor/`. These stay under their own
licences. The OPDS and KOReader sync protocols were re-implemented from public behaviour and
notes ([docs/protocols.md](docs/protocols.md)); no code from the reference servers is included.
