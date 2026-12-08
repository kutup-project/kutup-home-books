# Builds kutup-home-books and its web UI from source into the same image as the published one
# (ghcr.io/kutup-project/kutup-home-books, made by deploy/release.Dockerfile):
#
#   docker build -t kutup-home-books .
#
# Debian slim with poppler-utils (pdfinfo and pdftoppm read PDF metadata and render covers),
# unprivileged (65532); the configuration is mounted at /etc/kutup-home-books/config.toml, the
# library at /srv/books (read and write), the database lives in the volume /var/lib/kutup-home-books.

FROM node:22-alpine AS web
WORKDIR /src/web
COPY web/ ./
RUN npm install -g pnpm@12 >/dev/null 2>&1 && pnpm install --frozen-lockfile --store-dir /tmp/pnpm-store && pnpm build

FROM rust:1-alpine AS server
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
RUN cargo build --release --locked && cp target/release/kutup-home-books /kutup-home-books

FROM debian:trixie-slim
RUN apt-get update \
  && apt-get install -y --no-install-recommends poppler-utils \
  && rm -rf /var/lib/apt/lists/* \
  && install -d -m 700 -o 65532 -g 65532 /var/lib/kutup-home-books
COPY --from=server /kutup-home-books /usr/local/bin/kutup-home-books
COPY --from=web /src/web/dist /usr/local/share/kutup-home-books/web
COPY config.example.toml LICENSE web/public/THIRD-PARTY-LICENSES.txt /usr/share/doc/kutup-home-books/
USER 65532:65532
VOLUME /var/lib/kutup-home-books
EXPOSE 8097
ENTRYPOINT ["/usr/local/bin/kutup-home-books"]
CMD ["/etc/kutup-home-books/config.toml"]
