# syntax=docker/dockerfile:1
# The website image. Build from the repository root:
#   docker build -f crates/diddy-web/Dockerfile -t homelab/diddy-web:<commit> .
# Tests run inside the build. Cargo needs every workspace member's manifest and the git
# dependencies of the lock file to resolve, but compiles only diddy-web.

FROM rust:1-slim-bookworm@sha256:e7e97f5b70b6b2ddad4aa07a235d2cf56863618ea254483aebf9e93fbac6f3bc AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo test -p diddy-web --locked --release \
    && cargo build -p diddy-web --locked --release \
    && cp target/release/diddy-web /diddy-web

# glibc and CA certificates (for the GitHub API), nothing else: no shell, no package manager.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
COPY --from=build /diddy-web /diddy-web
ENV PORT=8080
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 CMD ["/diddy-web", "--health"]
ENTRYPOINT ["/diddy-web"]
