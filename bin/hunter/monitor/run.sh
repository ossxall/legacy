#!/usr/bin/env bash
set -euo pipefail

MONITOR_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
HUNTER_DIR="$(cd -- "$MONITOR_DIR/.." && pwd)"
PROJECT_ROOT="$(cd -- "$HUNTER_DIR/../.." && pwd)"
VENV_DIR="$PROJECT_ROOT/.venv"
VENV_PYTHON="$VENV_DIR/bin/python"

if [[ ! -x "$VENV_PYTHON" ]]; then
    python3 -m venv "$VENV_DIR"
fi

"$VENV_PYTHON" -m pip install -r "$HUNTER_DIR/requirements.txt"
cd "$HUNTER_DIR"
exec env APP_ENV=dev "$VENV_PYTHON" -m monitor
