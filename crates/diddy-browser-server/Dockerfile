# syntax=docker/dockerfile:1
# The browser client's image: its files and the small server that hands them out. Build from the
# repository root:
#   docker build -f crates/diddy-browser-server/Dockerfile -t diddy-browser .
# amd64 and arm64. The client is the same WebAssembly for both, so it is built on the machine
# that builds ($BUILDPLATFORM) and only the server for the platform of the image: under
# emulation the client would take hours. Cargo needs every workspace member's manifest and the
# git dependencies of the lock file to resolve, but compiles only what is asked for.

# Ship the pinned LiveKit SDK and encryption worker from the same origin.
FROM --platform=$BUILDPLATFORM node:24-bookworm-slim AS media
WORKDIR /deps
COPY crates/diddy-browser/package*.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY assets/plugins/ ./plugins/
COPY crates/diddy-browser/catalog.mjs ./
RUN node catalog.mjs plugins /plugins && find /plugins -name '*.ts' -delete

COPY crates/diddy-browser/web/ ./web/
COPY crates/diddy-browser/tests/ ./tests/
COPY crates/diddy-watch-together/src/page/player.html crates/diddy-browser/watch.mjs ./
RUN node watch.mjs
RUN ln -s /plugins web/plugins \
    && cp node_modules/livekit-client/dist/livekit-client.umd.js web/livekit.js \
    && node --test tests/access.mjs tests/transcript.mjs tests/media.mjs tests/calls.mjs tests/notifications.mjs tests/alerts.mjs tests/history.mjs tests/pictures.mjs

# Binaryen's wasm-opt, pinned by checksum, for the machine that builds.
FROM scratch AS binaryen-amd64
ADD --checksum=sha256:2dc9c7813f5375db93d96ead4b78222fcc3e2677bbb832297af4797782a37489 \
    https://github.com/WebAssembly/binaryen/releases/download/version_133/binaryen-version_133-x86_64-linux.tar.gz /binaryen.tar.gz
FROM scratch AS binaryen-arm64
ADD --checksum=sha256:89c07ea56faf38d0fbecf36ca8ec0721756716185f265b568e133d427f299bf8 \
    https://github.com/WebAssembly/binaryen/releases/download/version_133/binaryen-version_133-aarch64-linux.tar.gz /binaryen.tar.gz
FROM binaryen-${BUILDARCH} AS binaryen

# The Rust of rust-toolchain.toml (a test of the server keeps the two in step).
FROM --platform=$BUILDPLATFORM rust:1.100.1-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a AS client
ARG BUILDARCH
# The whole Cargo home is the cache, not only its registry: the lock that keeps two Cargos from
# unpacking the same crate lies next to the registry, and this stage and the server's run at the
# same time.
ENV CARGO_HOME=/cargo
RUN rustup target add wasm32-unknown-unknown
RUN --mount=type=bind,from=binaryen,source=/binaryen.tar.gz,target=/tmp/binaryen.tar.gz \
    tar -xzf /tmp/binaryen.tar.gz -C /usr/local --strip-components=1 --wildcards '*/bin/wasm-opt'
WORKDIR /src
# wasm-bindgen's command line has to be exactly the version of the library the client links, so
# it is read from the lock file. Before the sources, so that changing them keeps this layer.
COPY Cargo.lock .
RUN --mount=type=cache,target=/cargo \
    version="$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)" \
    && test -n "$version" \
    && cargo install wasm-bindgen-cli --version "$version" --locked --root /usr/local
COPY . .
COPY --from=media /plugins /app/plugins
COPY --from=media /deps/web/watch.html /deps/web/player.js /app/
COPY --from=media /deps/node_modules/livekit-client/dist/livekit-client.umd.js /app/livekit.js
COPY --from=media /deps/node_modules/livekit-client/dist/livekit-client.e2ee.worker.js /app/livekit-worker.js
COPY --from=media /deps/node_modules/livekit-client/LICENSE /app/licenses/livekit.txt
RUN --mount=type=cache,target=/cargo \
    --mount=type=cache,id=diddy-browser-target-${BUILDARCH},target=/src/target \
    cargo build -p diddy-browser --locked --profile browser-release --target wasm32-unknown-unknown \
    && wasm-bindgen --target web --no-typescript --out-name diddy --out-dir /app \
        target/wasm32-unknown-unknown/browser-release/diddy_browser.wasm \
    && wasm-opt --enable-simd --enable-bulk-memory --enable-nontrapping-float-to-int -Os -o /app/diddy_bg.wasm /app/diddy_bg.wasm \
    && cp -R crates/diddy-browser/web/. /app/ \
    && mkdir -p /app/licenses \
    && cp LICENSE /app/licenses/LICENSE.txt \
    && cp assets/fonts/LICENSE-*.txt /app/licenses/ \
    && { [ ! -f THIRD_PARTY_NOTICES.md ] || cp THIRD_PARTY_NOTICES.md /app/licenses/THIRD_PARTY_NOTICES.txt; } \
    && cargo run -p diddy-browser-server --locked --release -- --compress /app

FROM rust:1.100.1-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a AS server
ARG TARGETARCH
ENV CARGO_HOME=/cargo
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/cargo \
    --mount=type=cache,id=diddy-browser-target-${TARGETARCH},target=/src/target \
    cargo build -p diddy-browser-server --locked --release \
    && cp target/release/diddy-browser-server /diddy-browser-server

# glibc, nothing else: no shell, no package manager.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
LABEL org.opencontainers.image.title="Diddy browser client" \
      org.opencontainers.image.source="https://github.com/DiddyDevs/diddy" \
      org.opencontainers.image.licenses="Apache-2.0"
COPY --from=server /diddy-browser-server /diddy-browser-server
COPY --from=client /app /app
ENV PORT=8080
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 CMD ["/diddy-browser-server", "--health"]
ENTRYPOINT ["/diddy-browser-server"]
