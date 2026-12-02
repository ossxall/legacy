# Kubernetes

Los servicios de feed y sus rutas se despliegan en el namespace `default`.
`base/` contiene la configuración común del servicio. `dev/` configura un
Deployment por cada combinación `source-symbol`; `prod/` solo prepara la configuración
común, sin desplegar workloads todavía.

## Traefik y URL común

`dev/feed-routes.yaml` enruta las peticiones HTTP y WebSocket a cada feed
según los parámetros `source` y `symbol`, conservando las rutas actuales de la
API. La UI puede usar una única dirección base mediante `UI_FEED_URL`.

K3s incluye Traefik por defecto. Para Minikube, instala Traefik desde la raíz
del repositorio:

```bash
./infra/scripts/helm.sh
./infra/scripts/install-traefik-minikube.sh
```

`infra/scripts/helm.sh` instala la última versión estable de Helm 4 en Linux y
verifica su checksum. `install-traefik-minikube.sh` comprueba que Minikube esté
activo, instala el chart con los valores del proyecto y verifica sus CRDs. Para
usar otro perfil, define `MINIKUBE_PROFILE`. En DOKS, instala Traefik con Helm:

```bash
helm repo add traefik https://traefik.github.io/charts
helm repo update
helm upgrade --install traefik traefik/traefik \
  --namespace traefik --create-namespace \
  --values infra/k8s/traefik/values.yaml
```

Comprueba que Traefik y su CRD estén disponibles:

```bash
kubectl get crd ingressroutes.traefik.io
kubectl get pods,services -n traefik
```

En K3s, consulta el servicio incluido (no instales una segunda instancia):

```bash
kubectl get svc -n kube-system traefik
```

En Minikube, puede ser necesario ejecutar `minikube tunnel` para asignar una IP
externa. DOKS crea un Load Balancer para el Service `LoadBalancer` de Traefik.

Configura `UI_FEED_URL` con la IP o el dominio de ese punto de entrada, por
ejemplo `http://<IP-EXTERNA>`:

```bash
UI_FEED_URL=http://<IP-EXTERNA> cargo run --manifest-path bin/ui/Cargo.toml
```

Para producción, configura TLS y usa una URL `https://`. La ruta externa
requiere que `source` y `symbol` coincidan con un feed desplegado. El
`IngressRoute` se instala con el overlay `dev`; replica `dev/feed-routes.yaml`
en el overlay de producción cuando este incluya sus Deployments y Services.
Los Deployments `feed-binance-adausdt` y `feed-coingecko-wethusdc` están
configurados con `replicas: 0`; sus rutas responderán al escalarlos a al menos
una réplica. CoinGecko requiere además configurar el pool y el Secret descritos
más abajo.

## Desarrollo

Con Minikube activo, arranca Skaffold desde la raíz del repositorio:

```bash
./dev.sh
```

`dev.sh` construye la imagen con el Docker local, la carga en Minikube y ejecuta
Skaffold para desplegar y seguir los recursos. Un watcher reconstruye la imagen
y actualiza los Pods si cambia el código de `bin/feed`; los Services permanecen
activos al cerrar el script. No hace `docker login` ni publica imágenes en un
registry; las imágenes base públicas se descargan sin autenticación.

El overlay crea:

| Deployment | Source | Symbol | Service |
| --- | --- | --- | --- |
| `feed-binance-btcusdt` | `binance` | `BTCUSDT` | `feed-binance-btcusdt:8788` |
| `feed-binance-adausdt` | `binance` | `ADAUSDT` | `feed-binance-adausdt:8788` |
| `feed-twelvedata-eurusd` | `twelvedata` | `EUR/USD` | `feed-twelvedata-eurusd:8788` |
| `feed-coingecko-wethusdc` | `coingecko` | `WETHUSDC` | `feed-coingecko-wethusdc:8788` |

El Deployment Twelve Data requiere el Secret `feed-twelvedata-credentials`,
con la clave `FEED_TWELVEDATA_API_KEY`. Créalo antes de iniciar Skaffold,
exportando la variable localmente (no guardes el valor en el manifiesto):

```bash
kubectl create secret generic feed-twelvedata-credentials -n default \
  --from-literal=FEED_TWELVEDATA_API_KEY="$FEED_TWELVEDATA_API_KEY"
```

El Deployment CoinGecko requiere el Secret `feed-coingecko-credentials` con
`FEED_COINGECKO_API_KEY`. Define también la dirección del pool Ethereum en
`infra/k8s/dev/feed-coingecko-wethusdc.yaml`, reemplazando
`REPLACE_WITH_ETH_POOL_ADDRESS`. Se deja con `replicas: 0` hasta completar esa
configuración. Después, crea el Secret y escala el Deployment:

```bash
kubectl create secret generic feed-coingecko-credentials -n default \
  --from-literal=FEED_COINGECKO_API_KEY="$FEED_COINGECKO_API_KEY"
kubectl scale deployment/feed-coingecko-wethusdc -n default --replicas=1
```

Cada Service es `ClusterIP` y se puede consumir dentro del clúster por DNS,
por ejemplo `http://feed-binance-btcusdt.default:8788`. Cada Pod guarda su
SQLite en un `emptyDir` independiente; el contenido se pierde al recrear el
Pod y se vuelve a poblar desde `FEED_START_DATE`. Usa un PVC por instancia si
necesitas persistencia.

Para comprobar los recursos:

```bash
kubectl get deployments,services,ingressroutes -n default
kubectl kustomize infra/k8s/dev
```

## Producción

`prod/` es un scaffold intencional: no instala Deployments ni Services. Antes
de añadirlos, configura una imagen publicada para el clúster y el
almacenamiento persistente requerido.
