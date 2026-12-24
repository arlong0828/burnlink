# syntax=docker/dockerfile:1
FROM rust:1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
# Cache mounts are not part of the image, so binaries are copied out in the same step.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p securelink-api -p securelink-infrastructure --bins \
    && mkdir /out \
    && cp target/release/securelink-api target/release/securelink-migrate /out/ \
    && strip /out/*

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd AS runtime
WORKDIR /app

FROM runtime AS migrate
COPY --from=build /out/securelink-migrate /app/
COPY migrations /app/migrations
ENTRYPOINT ["/app/securelink-migrate", "/app/migrations"]

# Alpine for the worker, because it ships a small, promptly patched FFmpeg.
FROM rust:1-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS worker-tools
RUN apk add --no-cache build-base cmake perl ffmpeg font-dejavu
WORKDIR /src

FROM worker-tools AS worker-build
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,id=worker-target \
    cargo build --release --locked -p securelink-worker --bins \
    && cp target/release/securelink-worker /securelink-worker \
    && strip /securelink-worker

FROM alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e AS worker
RUN apk upgrade --no-cache \
    && apk add --no-cache ffmpeg font-dejavu libgcc \
    && adduser -D -H -u 65532 worker
COPY --from=worker-build /securelink-worker /app/
USER 65532:65532
HEALTHCHECK --interval=10s --timeout=3s --start-period=20s --retries=3 CMD ["/app/securelink-worker", "healthcheck"]
ENTRYPOINT ["/app/securelink-worker"]

FROM runtime AS api
COPY --from=build /out/securelink-api /app/
HEALTHCHECK --interval=10s --timeout=5s --start-period=10s --retries=3 CMD ["/app/securelink-api", "healthcheck"]
ENTRYPOINT ["/app/securelink-api"]
