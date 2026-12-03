#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "$ROOT_DIR"

last_hash="${1:?Se requiere el hash inicial del código}"
deployments=(feed-binance-btcusdt feed-binance-adausdt feed-binance-spot-btcusdt feed-twelvedata-eurusd)

deployment_exists() {
  kubectl get deployment "$1" -n default >/dev/null 2>&1
}

deployment_hash() {
  kubectl get deployment "$1" -n default \
    -o "jsonpath={.spec.template.metadata.annotations.feed\\.dev/source-hash}" 2>/dev/null || true
}

set_deployment_hash() {
  local deployment="$1"
  local hash="$2"
  kubectl patch deployment "$deployment" -n default --type=merge \
    -p "{\"spec\":{\"template\":{\"metadata\":{\"annotations\":{\"feed.dev/source-hash\":\"$hash\"}}}}}"
}

while true; do
  sleep 2
  current_hash="$("$ROOT_DIR/infra/k8s/dev/source-hash.sh")"
  if [[ "$current_hash" != "$last_hash" ]]; then
    echo "Cambio detectado en bin/feed; reconstruyendo la imagen..."
    "$ROOT_DIR/infra/k8s/dev/build-image.sh"
    last_hash="$current_hash"
  fi

  ready=true
  for deployment in "${deployments[@]}"; do
    if ! deployment_exists "$deployment"; then
      ready=false
      break
    fi
  done
  [[ "$ready" == true ]] || continue

  updated=()
  for deployment in "${deployments[@]}"; do
    if [[ "$(deployment_hash "$deployment")" != "$last_hash" ]]; then
      set_deployment_hash "$deployment" "$last_hash"
      updated+=("$deployment")
    fi
  done

  for deployment in "${updated[@]}"; do
    kubectl rollout status "deployment/$deployment" -n default
  done
done
