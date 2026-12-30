# syntax=docker/dockerfile:1

FROM rust:1-slim AS chef
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates && rm -rf /var/lib/apt/lists/*
RUN cargo install cargo-chef --locked
WORKDIR /app

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json --bin asset-host

FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
# Not --locked: the recipe leaves out the other programs, so cargo drops their entries from the lock
# file. The versions stay as they are, and the build below checks the real file.
RUN cargo chef cook --release --recipe-path recipe.json --bin asset-host
COPY . .
RUN cargo build --release --locked --bin asset-host

FROM debian:stable-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
  && useradd --system --no-create-home app
COPY --from=builder /app/target/release/asset-host /usr/local/bin/asset-host
USER app
EXPOSE 8080
CMD ["asset-host"]
