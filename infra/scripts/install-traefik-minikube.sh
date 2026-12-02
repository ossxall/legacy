#!/usr/bin/env bash
set -euo pipefail

PROFILE="${MINIKUBE_PROFILE:-minikube}"
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd -- "$SCRIPT_DIR/../.." && pwd)"
VALUES_FILE="$ROOT_DIR/infra/k8s/traefik/values.yaml"

for command in minikube helm kubectl; do
  if ! command -v "$command" >/dev/null 2>&1; then
    echo "Error: se requiere '$command' para instalar Traefik." >&2
    exit 1
  fi
done

if [[ ! -f "$VALUES_FILE" ]]; then
  echo "Error: no se encontró el archivo de valores: $VALUES_FILE" >&2
  exit 1
fi

if ! HOST_STATUS="$(minikube status --profile "$PROFILE" --format='{{.Host}}' 2>/dev/null)" \
  || [[ "$HOST_STATUS" != "Running" ]]; then
  echo "Error: el perfil Minikube '$PROFILE' no está activo." >&2
  echo "Inícialo con: minikube start --profile '$PROFILE'" >&2
  exit 1
fi

if ! kubectl --context "$PROFILE" cluster-info >/dev/null 2>&1; then
  echo "Error: no se puede acceder al contexto Kubernetes '$PROFILE'." >&2
  echo "Comprueba el contexto con: kubectl config get-contexts" >&2
  exit 1
fi

helm repo add --force-update traefik https://traefik.github.io/charts
helm repo update
helm upgrade --install traefik traefik/traefik \
  --kube-context "$PROFILE" \
  --namespace traefik \
  --create-namespace \
  --values "$VALUES_FILE" \
  --wait \
  --timeout 5m

kubectl --context "$PROFILE" get crd ingressroutes.traefik.io
kubectl --context "$PROFILE" get pods,services -n traefik

cat <<EOF

Traefik quedó instalado en el perfil Minikube '$PROFILE'.
Para acceder al Service LoadBalancer, ejecuta en otra terminal:
  minikube tunnel --profile '$PROFILE'
EOF
