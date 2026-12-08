# The published images, made from the files scripts/build-dist.sh left in dist/<arch>/ for each
# architecture (no compiling here; only poppler-utils is installed):
#
#   docker buildx build -f deploy/release.Dockerfile --platform linux/amd64,linux/arm64 .
#
# The same layout as the Dockerfile at the top of the repository, which builds from source:
# Debian slim with poppler-utils, unprivileged (65532), /etc/kutup-home-books/config.toml,
# the library at /srv/books, /var/lib/kutup-home-books.

FROM debian:trixie-slim
ARG TARGETARCH
RUN apt-get update \
  && apt-get install -y --no-install-recommends poppler-utils \
  && rm -rf /var/lib/apt/lists/* \
  && install -d -m 700 -o 65532 -g 65532 /var/lib/kutup-home-books
COPY --chmod=755 dist/${TARGETARCH}/kutup-home-books /usr/local/bin/kutup-home-books
COPY dist/${TARGETARCH}/web /usr/local/share/kutup-home-books/web
COPY dist/${TARGETARCH}/config.example.toml dist/${TARGETARCH}/LICENSE dist/${TARGETARCH}/THIRD-PARTY-LICENSES.txt /usr/share/doc/kutup-home-books/
USER 65532:65532
VOLUME /var/lib/kutup-home-books
EXPOSE 8097
ENTRYPOINT ["/usr/local/bin/kutup-home-books"]
CMD ["/etc/kutup-home-books/config.toml"]
