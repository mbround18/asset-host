# Contributing to asset-host

## Setup

You need:
- Rust (latest stable), plus `cargo install cargo-sweep --locked` for `make gc`
- Docker with Compose

```sh
make build   # also runs make gc first
make check   # lint, build and test: what CI runs
```

## Layout

- `apps/asset-host`: the binary. A thin layer that wires the libraries together.
- `crates/asset-host-core`: library code and business logic.
- `docs/guides`: user-facing guides.

To use the core crate from the binary: `cargo add -p asset-host --path crates/asset-host-core`.

Entry points live in `apps/`. Everything reusable lives in `crates/`, so replacing an app means little rewriting. Core logic talks to infrastructure through interfaces (ports), with adapters behind them.

## Conventions

- Every commit is signed.
- Small, focused changes. Tests first for core logic, and deterministic.
- Instrument with OpenTelemetry.
- New features: consider a runtime feature flag.
- Compose services use `restart: ${RESTART_POLICY:-no}`; production sets `RESTART_POLICY` in its own `.env`.

## Disk hygiene

`make gc` (run by `make build`) trims `target/` output older than `GC_DAYS` (14) days, incremental caches (newest 2 builds per crate, `GC_INCREMENTAL_MAX_MB` per profile) and stale `target/<profile>/build/<crate>/<hash>/` dirs, skipping any profile that is building and the Docker build cache to `GC_DOCKER_KEEP` (40GB). It never fails the build.
