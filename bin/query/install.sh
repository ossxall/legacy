#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
PACKAGES=(build-essential libcurl4-openssl-dev pkg-config)

if ! command -v apt-get >/dev/null 2>&1; then
    echo "Error: este instalador requiere Debian/Ubuntu con apt-get." >&2
    exit 1
fi

if [[ "$(id -u)" -eq 0 ]]; then
    APT=(apt-get)
elif command -v sudo >/dev/null 2>&1; then
    APT=(sudo apt-get)
else
    echo "Error: ejecuta como root o instala sudo para instalar las dependencias." >&2
    exit 1
fi

"${APT[@]}" update
"${APT[@]}" install -y "${PACKAGES[@]}"
make -C "$SCRIPT_DIR"

echo "Instalación completada: $SCRIPT_DIR/query"
