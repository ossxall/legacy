#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"

if ! command -v skaffold >/dev/null 2>&1; then
  echo "Error: skaffold no está instalado o no está en PATH." >&2
  exit 127
fi

cd "$ROOT_DIR"
exec skaffold dev --filename "$ROOT_DIR/skaffold.yaml" --namespace default "$@"
