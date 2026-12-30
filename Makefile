GC_DAYS ?= 14
GC_DOCKER_KEEP ?= 40GB

.PHONY: build check test gc gc-incremental gc-build-dir

build: gc
	cargo build --workspace

check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	$(MAKE) test

test:
	cargo test --workspace

# Housekeeping never fails the build: missing tools or a stopped daemon only print a note.
# cargo-sweep misses incremental caches and cargo 1.100's build/<crate>/<hash>/ layout; these scripts cover them
# and skip any profile that is building.
gc-incremental:
	@scripts/gc-incremental.sh

gc-build-dir:
	@scripts/gc-build-dir.sh

gc: gc-incremental gc-build-dir
	@if command -v cargo-sweep >/dev/null 2>&1; then cargo sweep --time $(GC_DAYS) || true; \
	else echo "note: cargo-sweep not installed; cargo install cargo-sweep --locked"; fi
	@if docker info >/dev/null 2>&1; then docker builder prune -f --max-used-space $(GC_DOCKER_KEEP) | sed -n 's/^Total:[[:space:]]*/gc: docker build cache freed /p' || true; \
	else echo "note: docker isn't running; skipped the build-cache prune"; fi
