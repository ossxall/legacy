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

for deployment in feed-binance-btcusdt feed-binance-adausdt feed-binance-spot-btcusdt feed-twelvedata-eurusd; do
  if ! kubectl get deployment "$deployment" -n default \
    -o "jsonpath={.spec.template.metadata.annotations.feed\\.dev/source-hash}" 2>/dev/null \
    | grep -Fxq "$SOURCE_HASH"; then
    NEEDS_BUILD=1
  fi
done

MARKET_IMAGE="microstructure/market:dev"
MARKET_SOURCE_HASH="$("$ROOT_DIR/infra/k8s/dev/market-source-hash.sh")"
NEEDS_MARKET_BUILD=0

if ! minikube image ls | grep -Fxq "docker.io/$MARKET_IMAGE"; then
  NEEDS_MARKET_BUILD=1
fi

if ! kubectl get deployment market -n default \
  -o "jsonpath={.spec.template.metadata.annotations.market\\.dev/source-hash}" 2>/dev/null \
  | grep -Fxq "$MARKET_SOURCE_HASH"; then
  NEEDS_MARKET_BUILD=1
fi

if [[ "$NEEDS_BUILD" == 1 ]]; then
  "$ROOT_DIR/infra/k8s/dev/build-image.sh"
else
  echo "La imagen ya corresponde al código actual; se reutiliza."
fi

if [[ "$NEEDS_MARKET_BUILD" == 1 ]]; then
  "$ROOT_DIR/infra/k8s/dev/build-market-image.sh"
else
  echo "La imagen de market ya corresponde al código actual; se reutiliza."
fi

"$ROOT_DIR/infra/k8s/dev/build-symbols-image.sh"
if kubectl get deployment symbols -n default >/dev/null 2>&1; then
  kubectl rollout restart deployment/symbols -n default
  kubectl rollout status deployment/symbols -n default
fi

"$ROOT_DIR/infra/k8s/dev/watch-source.sh" "$SOURCE_HASH" &
WATCH_PID=$!
"$ROOT_DIR/infra/k8s/dev/watch-market-source.sh" "$MARKET_SOURCE_HASH" &
MARKET_WATCH_PID=$!
cleanup() {
  kill "$WATCH_PID" 2>/dev/null || true
  wait "$WATCH_PID" 2>/dev/null || true
  kill "$MARKET_WATCH_PID" 2>/dev/null || true
  wait "$MARKET_WATCH_PID" 2>/dev/null || true
}
trap cleanup EXIT

skaffold dev \
  --filename "$ROOT_DIR/skaffold.yaml" \
  --namespace default \
  --cleanup=false \
  "$@"
