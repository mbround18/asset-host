IMAGE ?= asset-host:local
GC_DAYS ?= 14
GC_DOCKER_KEEP ?= 40GB
PAINTER_MODELS ?= $(HOME)/.cache/asset-host/models
export PAINTER_MODELS

.PHONY: build check lint test image image-check dev-up dev-run dev-down painter painter-models painter-stop gc gc-incremental gc-build-dir

build: gc
	cargo build --workspace

check: lint test

lint:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings

test:
	cargo test --workspace

image:
	docker build -t $(IMAGE) .

# Whether the image starts and reaches its services. Needs `make dev-up`.
image-check:
	scripts/check-image.sh $(IMAGE)

# A disposable Postgres, S3 and Keycloak to try the server with. People: ada, ben and eve (who may
# not upload); each password is the name.
dev-up:
	docker compose -f dev/compose.yaml up -d
	@curl -sS --retry 30 --retry-delay 2 --retry-all-errors -f -o /dev/null http://localhost:58080/realms/dev/.well-known/openid-configuration
	@curl -sS --retry 30 --retry-delay 2 --retry-connrefused -o /dev/null --aws-sigv4 aws:amz:us-east-1:s3 \
		--user local-only:local-only-secret -X PUT http://127.0.0.1:59000/generated-assets

dev-run:
	set -a; . dev/env; set +a; cargo run -p asset-host

dev-down:
	docker compose -f dev/compose.yaml down -v

# The picture generator on this computer. Fetching its models downloads about 9 GB, once.
painter-models:
	painter/fetch-models.sh "$(PAINTER_MODELS)"

painter:
	@test -f "$(PAINTER_MODELS)/flux-2-klein-4b-Q8_0.gguf" || { echo "Run 'make painter-models' first, or set PAINTER_MODELS"; exit 1; }
	docker compose -f painter/compose.yaml up -d

painter-stop:
	docker compose -f painter/compose.yaml down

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
