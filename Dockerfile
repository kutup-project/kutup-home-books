# Builds kutup-home-books and its web UI from source into the same image as the published one
# (ghcr.io/kutup-project/kutup-home-books, made by deploy/release.Dockerfile):
#
#   docker build -t kutup-home-books .
#
# Debian slim with poppler-utils (pdfinfo and pdftoppm read PDF metadata and render covers),
# unprivileged (65532); the configuration is mounted at /etc/kutup-home-books/config.toml, the
# library at /srv/books (read and write), the database lives in the volume /var/lib/kutup-home-books.
#
# Layers go from what changes least to what changes most: the toolchains (the same in every
# Kutup Home app), the dependencies (built from Cargo.lock and the pnpm lock file alone), then
# the sources. The dist stage is what scripts/build-dist.sh exports for a release, from the
# same layers.

# The toolchains: the same text in every Kutup Home app's Dockerfile, so a build of one app
# leaves layers the others start from.
FROM rust:1-alpine AS chef
RUN apk add --no-cache musl-dev && cargo install cargo-chef --locked --version 0.1.78
WORKDIR /src

FROM node:22-alpine AS pnpm
RUN npm install -g pnpm@12.28.0
WORKDIR /src/web

# What the server is built from (and only that: a change to the web app does not rebuild it).
# A file the code embeds with include_str! belongs here too.
FROM scratch AS rust-src
COPY Cargo.toml Cargo.lock /src/
COPY src /src/src
COPY migrations /src/migrations
COPY config.example.toml /src/

FROM chef AS plan
COPY --from=rust-src /src ./
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS server
COPY --from=plan /src/recipe.json recipe.json
RUN cargo chef cook --release --locked --recipe-path recipe.json
COPY --from=rust-src /src ./
RUN cargo build --release --locked && install -D target/release/kutup-home-books /out/kutup-home-books

# The packages are fetched from the lock file alone, so they stay
# cached until it changes.
FROM pnpm AS web
COPY web/package.json web/pnpm-lock.yaml web/pnpm-workspace.yaml ./
RUN pnpm fetch --store-dir /pnpm-store
COPY web/ ./
RUN pnpm install --offline --frozen-lockfile --store-dir /pnpm-store && pnpm build

# What a release installs (scripts/build-dist.sh exports it): the same server and web app as
# the image.
FROM scratch AS dist
COPY LICENSE README.md config.example.toml deploy/kutup-home-books.service /
COPY web/public/THIRD-PARTY-LICENSES.txt /
COPY --from=web /src/web/dist /web
COPY --from=server /out/kutup-home-books /

FROM debian:trixie-slim
RUN apt-get update \
  && apt-get install -y --no-install-recommends poppler-utils \
  && rm -rf /var/lib/apt/lists/* \
  && install -d -m 700 -o 65532 -g 65532 /var/lib/kutup-home-books
COPY --from=web /src/web/dist /usr/local/share/kutup-home-books/web
COPY config.example.toml LICENSE web/public/THIRD-PARTY-LICENSES.txt /usr/share/doc/kutup-home-books/
COPY --from=server /out/kutup-home-books /usr/local/bin/kutup-home-books
USER 65532:65532
VOLUME /var/lib/kutup-home-books
EXPOSE 8097
ENTRYPOINT ["/usr/local/bin/kutup-home-books"]
CMD ["/etc/kutup-home-books/config.toml"]
