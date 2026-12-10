# Standalone example MCP server: static musl build into distroless.
FROM clux/muslrust:stable AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --target x86_64-unknown-linux-musl

# Pinned by digest (PLAN Phase 8). Renovate keeps this current.
FROM gcr.io/distroless/static-debian12:nonroot@sha256:afa5c872c891853ca7fcf1f12c3edb23f7eeef36189728842dd51042ff57f7ab
COPY --from=build /src/target/x86_64-unknown-linux-musl/release/sample-items /app/server
USER 65532:65532
EXPOSE 9001
ENTRYPOINT ["/app/server"]