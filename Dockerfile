# syntax=docker/dockerfile:1
FROM rust:1-alpine AS chef
RUN apk add --no-cache musl-dev linux-headers gcc make
# Alpine's gcc emits outline atomics on aarch64, which Rust's musl link lacks
# (vendored libdbus fails with undefined `__aarch64_ldadd4_sync`).
ENV CFLAGS_aarch64_unknown_linux_musl=-mno-outline-atomics
RUN cargo install cargo-chef --locked --version 0.1.78
WORKDIR /src

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /src/recipe.json recipe.json
RUN cargo chef cook --release --locked --recipe-path recipe.json
COPY . .
RUN cargo build --release --locked --bin home-monitor

FROM alpine:3
COPY --from=builder /src/target/release/home-monitor /usr/local/bin/home-monitor
ENTRYPOINT ["/usr/local/bin/home-monitor"]
