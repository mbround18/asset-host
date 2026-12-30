# Contributing to asset-host

## Setup

You need:
- Rust (latest stable), plus `cargo install cargo-sweep --locked` for `make gc`
- Docker with Compose

```sh
make build   # also runs make gc first
make check   # format, lint and test
```

`make check` starts disposable containers for Postgres and S3, and needs no GPU.

### Trying it for real

```sh
make dev-up     # Postgres, S3 and Keycloak, all disposable
make dev-run    # the server on http://localhost:8088
cargo run -p asset-host-mcp -- --host http://localhost:8088 sign-in
make dev-down
```

The people are `ada` and `ben`, who may upload, and `eve`, who may not. Each password is the name.
The ports are 8088, 55432, 58080 and 59000.

## Layout

| Folder | What's in it |
|---|---|
| `apps/asset-host` | The server's binary: reads the settings and connects everything |
| `apps/asset-host-mcp` | The companion's binary |
| `crates/asset-host-core` | Kinds, addresses, labels, and the checking and cleaning of files. No HTTP, S3 or SQL |
| `crates/asset-host-server` | Public reads, the upload API, the remote MCP, the sign-in pages, and the database |
| `crates/asset-host-client` | Signs in from a computer and calls the API |
| `crates/asset-host-companion` | The companion's tools, and making pictures |
| `crates/asset-host-testkit` | A whole host for tests, with a stand-in sign-in provider |
| `dev`, `painter` | Compose files: the local setup above, and the picture generator |
| `docs/architecture.md` | How it fits together, and what was decided |
| `docs/guides` | Guides for users |

Entry points live in `apps/`. Everything reusable lives in `crates/`, so replacing an app means little
rewriting. Storage, sign-in and generation come from
[mbround18-shared](https://github.com/mbround18/mbround18-shared), which we depend on by tag. Code
marked `TODO(shared)` is a stopgap that's proposed there.

Uploading is plain HTTP rather than GraphQL, because it moves files. The tools are MCP.

### Rules that tests hold on to

- The tenant of a request comes from its token, never from a parameter. Somebody else's asset answers
  "no such asset".
- What a file is gets decided by its bytes, and it's decoded once before it's stored.
- Every stored picture is stripped of hidden data, without recompressing.
- Reading needs neither a sign-in nor the database.

### The picture generator

The companion starts the generator, but the container stops itself. Its first process is
`crates/asset-host-companion/src/watchdog.sh`, which runs `sd-server` and watches a *turn file* in
`~/.cache/asset-host/turns`. Every companion locks that file while it makes a picture, and touches it
before and after. The watchdog stops the server when the file is old enough and it can take the lock.

- Several companions share one generator, and any of them can exit or crash first: the system releases
  its lock. Nobody counts users, and no program has to stay behind.
- The watchdog can only stop the server it started. A generator started by hand, or by another
  project, has no such watchdog. Containers without our label are never touched.
- We didn't choose a timer in the companion, because it's gone when its session ends, nor a background
  service, because that's one more thing to install and update.
- The container isn't started with `--rm`, so its log is there when it fails. The next start removes it.
- The image and the options are read from `painter/compose.yaml`, so `make painter` runs the same.

Before a start, and before each picture on a generator we started, the card's free memory is checked,
so a busy card gives a message. There's no default for `--gpu-lock`. ThunderForge's `heavy.lock` was
considered: it guards builds and browser tests that need the processor and memory, not the graphics
card, and is held for many minutes, so pictures would wait for no reason. Whoever wants that can set it.

The tests use a stand-in generator and a stand-in for Docker, so CI needs neither.

### Adding a kind of file

Add it to `Kind` and `Format` in `asset-host-core`, with its address prefix, its allowed types and a
check. The compiler points to the places that need a decision.

## CI and the image

Every pull request runs `make lint` and `make test`, then builds the image and starts it against the
services of `make dev-up`. A push to `main` does the same and then publishes the image to
`ghcr.io/mbround18/asset-host` as `sha-<commit>` and `latest`. To try the image yourself:

```sh
make image dev-up image-check
```

## Conventions

- Every commit is signed.
- Small, focused changes. Tests first for core logic, and deterministic.
- Instrument with OpenTelemetry.
- New features: consider a runtime feature flag.
- Compose services use `restart: ${RESTART_POLICY:-no}`; production sets `RESTART_POLICY` in its own `.env`.

## Disk hygiene

`make gc` (run by `make build`) trims `target/` output older than `GC_DAYS` (14) days, incremental caches (newest 2 builds per crate, `GC_INCREMENTAL_MAX_MB` per profile) and stale `target/<profile>/build/<crate>/<hash>/` dirs, skipping any profile that is building and the Docker build cache to `GC_DOCKER_KEEP` (40GB). It never fails the build.
