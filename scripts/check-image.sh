#!/usr/bin/env bash
# Starts an image of the server against the `make dev-up` services and waits until it says it's ready.
set -euo pipefail
image=${1:?usage: check-image.sh IMAGE}
id=$(docker run -d --network host --env-file dev/env "$image")
trap 'docker rm -f "$id" >/dev/null' EXIT
for _ in $(seq 30); do
  if curl -fsS -o /dev/null http://127.0.0.1:8088/readyz 2>/dev/null &&
    [ "$(docker inspect -f '{{.State.Running}}' "$id")" = true ]; then
    echo "$image is ready"
    exit 0
  fi
  sleep 1
done
echo "$image didn't become ready:" >&2
docker logs "$id" >&2
exit 1
