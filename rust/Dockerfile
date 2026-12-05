# Build from the rust/ directory: docker build -t mozilla/phabricator-rust rust
FROM rust:1.91-slim-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p phab-server -p phab-worker

FROM debian:trixie-slim AS production
# PHP highlights code with Pygments' `pygmentize`; the pages Rust draws run
# the same version as PHP's image (Alpine's py3-pygments), or their HTML
# differs.
RUN apt-get update \
    && apt-get install --yes --no-install-recommends busybox ca-certificates file git \
        python3 python3-pip \
    && pip3 install --break-system-packages --no-cache-dir pygments==2.19.2 \
    && apt-get purge --yes --auto-remove python3-pip \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --create-home app
COPY --from=build /src/target/release/phab-server /src/target/release/phab-worker /usr/local/bin/
USER app
# PHP's image (Alpine) realigns changesets with BusyBox's diff; using the
# same program keeps the alignment of whitespace changes identical.
ENV PHAB_LISTEN=0.0.0.0:8080 \
    PHAB_CONFIG_DIR=/app/phabricator/conf/local \
    PHAB_DIFF_COMMAND="busybox diff" \
    PHAB_PYGMENTS_COMMAND=/usr/local/bin/pygmentize
EXPOSE 8080
CMD ["phab-server"]
