#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd)"
IMAGE="microstructure/market:dev"

unset DOCKER_HOST DOCKER_CONTEXT MINIKUBE_ACTIVE_DOCKERD
docker --context default build \
  --tag "$IMAGE" \
  --file bin/market/Dockerfile \
  "$ROOT_DIR"

minikube image load --daemon "$IMAGE"

if ! minikube image ls | grep -Fxq "docker.io/$IMAGE"; then
  echo "Error: no se pudo cargar docker.io/$IMAGE en Minikube." >&2
  exit 1
fi
