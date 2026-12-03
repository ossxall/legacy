#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"

if ! command -v skaffold >/dev/null 2>&1; then
  echo "Error: skaffold no está instalado o no está en PATH." >&2
  exit 127
fi

if ! command -v minikube >/dev/null 2>&1; then
  echo "Error: minikube no está instalado o no está en PATH." >&2
  exit 127
fi

if ! command -v docker >/dev/null 2>&1; then
  echo "Error: docker no está instalado o no está en PATH." >&2
  exit 127
fi
if ! command -v kubectl >/dev/null 2>&1; then
  echo "Error: kubectl no está instalado o no está en PATH." >&2
  exit 127
fi

cd "$ROOT_DIR"

IMAGE="microstructure/feed:dev"
SOURCE_HASH="$("$ROOT_DIR/infra/k8s/dev/source-hash.sh")"
NEEDS_BUILD=0

if ! minikube image ls | grep -Fxq "docker.io/$IMAGE"; then
  NEEDS_BUILD=1
fi

for deployment in feed-binance-btcusdt feed-binance-adausdt feed-twelvedata-eurusd; do
  if ! kubectl get deployment "$deployment" -n default \
    -o "jsonpath={.spec.template.metadata.annotations.feed\\.dev/source-hash}" 2>/dev/null \
    | grep -Fxq "$SOURCE_HASH"; then
    NEEDS_BUILD=1
  fi
done

if [[ "$NEEDS_BUILD" == 1 ]]; then
  "$ROOT_DIR/infra/k8s/dev/build-image.sh"
else
  echo "La imagen ya corresponde al código actual; se reutiliza."
fi

"$ROOT_DIR/infra/k8s/dev/build-symbols-image.sh"

"$ROOT_DIR/infra/k8s/dev/watch-source.sh" "$SOURCE_HASH" &
WATCH_PID=$!
cleanup() {
  kill "$WATCH_PID" 2>/dev/null || true
  wait "$WATCH_PID" 2>/dev/null || true
}
trap cleanup EXIT

skaffold dev \
  --filename "$ROOT_DIR/skaffold.yaml" \
  --namespace default \
  --cleanup=false \
  "$@"
