#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "$ROOT_DIR"

{
  printf '%s\0' \
    .dockerignore \
    bin/feed/Cargo.toml \
    bin/feed/Cargo.lock \
    bin/feed/Dockerfile
  find bin/feed/src -type f -print0
} | sort -z | xargs -0 sha256sum | sha256sum | cut -d' ' -f1
