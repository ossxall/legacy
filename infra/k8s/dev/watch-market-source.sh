#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "$ROOT_DIR"

last_hash="${1:?Se requiere el hash inicial del código market}"

deployment_exists() {
  kubectl get deployment market -n default >/dev/null 2>&1
}

deployment_hash() {
  kubectl get deployment market -n default \
    -o "jsonpath={.spec.template.metadata.annotations.market\\.dev/source-hash}" 2>/dev/null || true
}

set_deployment_hash() {
  local hash="$1"
  kubectl patch deployment market -n default --type=merge \
    -p "{\"spec\":{\"template\":{\"metadata\":{\"annotations\":{\"market.dev/source-hash\":\"$hash\"}}}}}"
}

while true; do
  sleep 2
  current_hash="$("$ROOT_DIR/infra/k8s/dev/market-source-hash.sh")"
  if [[ "$current_hash" != "$last_hash" ]]; then
    echo "Cambio detectado en bin/market; reconstruyendo la imagen..."
    "$ROOT_DIR/infra/k8s/dev/build-market-image.sh"
    last_hash="$current_hash"
  fi

  deployment_exists || continue
  if [[ "$(deployment_hash)" != "$last_hash" ]]; then
    set_deployment_hash "$last_hash"
    kubectl rollout status deployment/market -n default
  fi
done
