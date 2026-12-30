# syntax=docker/dockerfile:1

FROM rust:1-slim AS chef
RUN cargo install cargo-chef --locked
WORKDIR /app

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json
COPY . .
RUN cargo build --release --bin asset-host

FROM debian:stable-slim
RUN useradd --system --no-create-home app
COPY --from=builder /app/target/release/asset-host /usr/local/bin/asset-host
USER app
CMD ["asset-host"]
