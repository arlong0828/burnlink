# syntax=docker/dockerfile:1
FROM rust:1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
# Cache mounts are not part of the image, so binaries are copied out in the same step.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --workspace --bins \
    && mkdir /out \
    && cp target/release/securelink-api target/release/securelink-worker target/release/securelink-migrate /out/ \
    && strip /out/*

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd AS runtime
WORKDIR /app

FROM runtime AS migrate
COPY --from=build /out/securelink-migrate /app/
COPY migrations /app/migrations
ENTRYPOINT ["/app/securelink-migrate", "/app/migrations"]

FROM runtime AS worker
COPY --from=build /out/securelink-worker /app/
HEALTHCHECK --interval=10s --timeout=3s --start-period=20s --retries=3 CMD ["/app/securelink-worker", "healthcheck"]
ENTRYPOINT ["/app/securelink-worker"]

FROM runtime AS api
COPY --from=build /out/securelink-api /app/
HEALTHCHECK --interval=10s --timeout=5s --start-period=10s --retries=3 CMD ["/app/securelink-api", "healthcheck"]
ENTRYPOINT ["/app/securelink-api"]
