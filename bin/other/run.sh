#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

BASE_PYTHON="${PYTHON:-python3}"
VENV_DIR="$SCRIPT_DIR/.venv"
VENV_PYTHON="$VENV_DIR/bin/python"

if [[ ! -x "$VENV_PYTHON" ]]; then
    "$BASE_PYTHON" -m venv "$VENV_DIR"
fi

if ! "$VENV_PYTHON" -c "import pandas, requests, talib, vectorbt" >/dev/null 2>&1; then
    "$VENV_PYTHON" -m pip install --disable-pip-version-check -r "$SCRIPT_DIR/requirements.txt"
fi

args=(
    --symbol "${SYMBOL:-BTCUSDT}"
    --start "${START:-2024-01-01}"
    --cash "${CASH:-10000}"
    --exposure "${EXPOSURE:-0.95}"
    --fee "${FEE:-0.0005}"
    --slippage "${SLIPPAGE:-0.0002}"
    --tp1 "${TP1:-1}"
    --tp2 "${TP2:-2}"
    --tp3 "${TP3:-3}"
    --output "${OUTPUT:-backtest_results.csv}"
    --cache-db "${CACHE_DB:-$SCRIPT_DIR/backtest_cache.db}"
)

if [[ -n "${END:-}" ]]; then
    args+=(--end "$END")
fi

exec "$VENV_PYTHON" "$SCRIPT_DIR/backtest.py" "${args[@]}"
