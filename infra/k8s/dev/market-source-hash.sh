#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "$ROOT_DIR"

{
  printf '%s\0' \
    .dockerignore \
    bin/market/Cargo.toml \
    bin/market/Cargo.lock \
    bin/market/Dockerfile
  find bin/market/src -type f -print0
} | sort -z | xargs -0 sha256sum | sha256sum | cut -d' ' -f1
