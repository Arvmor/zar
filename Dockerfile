# Builds any workspace binary as a static musl binary into a distroless image.
# ARG BIN selects which binary (adapter | mock-llm); see dev/docker-compose.yml.
ARG RUST_IMAGE=clux/muslrust:stable
ARG TARGETPLATFORM=linux/amd64

FROM ${RUST_IMAGE} AS chef
WORKDIR /build
RUN cargo install cargo-chef --locked

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
ARG BIN=adapter
ARG MUSL_TARGET=x86_64-unknown-linux-musl
COPY --from=planner /build/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json
COPY . .
RUN cargo build --release --target "${MUSL_TARGET}" --bin "${BIN}" \
    && cp "target/${MUSL_TARGET}/release/${BIN}" /app-server

# Pinned by digest (PLAN Phase 8: reproducible, tamper-evident base).
# Renovate keeps this digest current.
FROM gcr.io/distroless/static-debian12:nonroot@sha256:afa5c872c891853ca7fcf1f12c3edb23f7eeef36189728842dd51042ff57f7ab
ARG BIN=adapter
COPY --from=builder /app-server /app/server
COPY examples/items-api/LOGIC.md /app/logic/LOGIC.md
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/app/server"]