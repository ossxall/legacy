#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd)"
IMAGE="microstructure/feed:dev"

# Build with the host's Docker daemon, then load directly into Minikube.
# No docker login, registry push, or Minikube Docker endpoint is used.
unset DOCKER_HOST DOCKER_CONTEXT MINIKUBE_ACTIVE_DOCKERD
docker --context default build \
  --tag "$IMAGE" \
  --file bin/feed/Dockerfile \
  "$ROOT_DIR"

minikube image load --daemon "$IMAGE"

if ! minikube image ls | grep -Fxq "docker.io/$IMAGE"; then
  echo "Error: no se pudo cargar docker.io/$IMAGE en Minikube." >&2
  exit 1
fi
