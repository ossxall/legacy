#!/usr/bin/env bash
set -euo pipefail

INSTALL_DIR="${HELM_INSTALL_DIR:-/usr/local/bin}"
VERSION="${HELM_VERSION:-}"
OS="linux"

for command in curl sha256sum tar install mkdir uname awk tr mktemp; do
  if ! command -v "$command" >/dev/null 2>&1; then
    echo "Error: se requiere '$command' para instalar Helm." >&2
    exit 1
  fi
done

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "Error: este instalador está preparado para Linux." >&2
  exit 1
fi

case "$(uname -m)" in
  x86_64) ARCH="amd64" ;;
  aarch64) ARCH="arm64" ;;
  armv7l) ARCH="arm" ;;
  i386|i686) ARCH="386" ;;
  ppc64le) ARCH="ppc64le" ;;
  s390x) ARCH="s390x" ;;
  riscv64) ARCH="riscv64" ;;
  loongarch64) ARCH="loong64" ;;
  *)
    echo "Error: arquitectura no soportada: $(uname -m)" >&2
    exit 1
    ;;
esac

if [[ -z "$VERSION" ]]; then
  VERSION="$(
    curl --fail --silent --show-error --location --retry 3 \
      https://get.helm.sh/helm4-latest-version
  )"
  VERSION="$(printf '%s' "$VERSION" | tr -d '[:space:]')"
fi

if [[ ! "$VERSION" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([.-][[:alnum:].-]+)?$ ]]; then
  echo "Error: versión de Helm no válida: '$VERSION'." >&2
  exit 1
fi

HELM_PATH="$INSTALL_DIR/helm"
if [[ -x "$HELM_PATH" ]] \
  && [[ "$("$HELM_PATH" version --template='{{.Version}}')" == "$VERSION" ]]; then
  echo "Helm $VERSION ya está instalado en $HELM_PATH."
  exit 0
fi

ARCHIVE="helm-$VERSION-$OS-$ARCH.tar.gz"
DOWNLOAD_URL="https://get.helm.sh/$ARCHIVE"
TEMP_DIR="$(mktemp -d)"
trap 'rm -rf -- "$TEMP_DIR"' EXIT

echo "Descargando Helm $VERSION para $OS/$ARCH..."
curl --fail --silent --show-error --location --retry 3 \
  "$DOWNLOAD_URL" \
  --output "$TEMP_DIR/$ARCHIVE"
curl --fail --silent --show-error --location --retry 3 \
  "$DOWNLOAD_URL.sha256" \
  --output "$TEMP_DIR/$ARCHIVE.sha256"

EXPECTED_CHECKSUM="$(tr -d '[:space:]' < "$TEMP_DIR/$ARCHIVE.sha256")"
ACTUAL_CHECKSUM="$(sha256sum "$TEMP_DIR/$ARCHIVE" | awk '{print $1}')"
if [[ "$ACTUAL_CHECKSUM" != "$EXPECTED_CHECKSUM" ]]; then
  echo "Error: la verificación SHA-256 de Helm falló." >&2
  exit 1
fi

tar -xzf "$TEMP_DIR/$ARCHIVE" -C "$TEMP_DIR" "$OS-$ARCH/helm"

if mkdir -p "$INSTALL_DIR" 2>/dev/null && [[ -w "$INSTALL_DIR" ]]; then
  install -m 0755 "$TEMP_DIR/$OS-$ARCH/helm" "$HELM_PATH"
elif command -v sudo >/dev/null 2>&1; then
  sudo install -D -m 0755 "$TEMP_DIR/$OS-$ARCH/helm" "$HELM_PATH"
else
  echo "Error: no se puede escribir en $INSTALL_DIR; ejecuta con sudo o define HELM_INSTALL_DIR." >&2
  exit 1
fi

echo "Helm $("$HELM_PATH" version --template='{{.Version}}') instalado en $HELM_PATH."
