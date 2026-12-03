# Kubernetes

Los servicios de feed y sus rutas se despliegan en el namespace `default`.
`base/` contiene la configuración común y el Deployment de `symbols`. `dev/`
añade los Deployments de `feed` y `market`; `prod/` solo prepara los ConfigMaps,
sin desplegar workloads ni imágenes de desarrollo.

## Traefik y URL común

`dev/feed-routes.yaml` enruta `/live/feed` a los Deployments dedicados según
`source` y `symbol`, y `/live/market` al servicio de fallback de consulta directa.
La UI puede usar una única dirección base mediante `UI_FEED_URL`: al recibir un
404, 502 o 503 del feed, reintenta historial y WebSocket con el prefijo
`/live/market`.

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

En local, si `feed` y `market` se ejecutan en puertos separados, configura
también `UI_MARKET_URL=http://127.0.0.1:8789`.

Para producción, configura TLS y usa una URL `https://`. La ruta externa
requiere que `source` y `symbol` coincidan con un feed desplegado. El
`IngressRoute` se instala con el overlay `dev`; replica `dev/feed-routes.yaml`
en el overlay de producción cuando este incluya sus Deployments y Services.
Los Deployments `feed-binance-adausdt` y `feed-twelvedata-eurusd` están
configurados con `replicas: 0`; sus rutas responderán al escalarlos a al menos
una réplica. `feed-binance-spot-btcusdt` sirve `BTCUSDT` Spot. El servicio
`market` se mantiene activo para atender combinaciones sin Deployment dedicado,
incluidos otros pares Binance Spot.

## Desarrollo

Con Minikube activo, arranca Skaffold desde la raíz del repositorio:

```bash
./dev.sh
```

`dev.sh` construye las imágenes de `feed`, `market` y `symbols` con el Docker
local, las carga en Minikube y ejecuta Skaffold para desplegar y seguir los
recursos. Watchers reconstruyen y actualizan los Pods si cambia el código;
los Services permanecen activos al cerrar el script. No hace `docker login` ni
publica imágenes en un registry.

El overlay crea:

| Deployment | Source | Symbol | Service |
| --- | --- | --- | --- |
| `feed-binance-btcusdt` | `binance-futures` | `BTCUSDT` | `feed-binance-btcusdt:8788` |
| `feed-binance-adausdt` | `binance-futures` | `ADAUSDT` | `feed-binance-adausdt:8788` |
| `feed-binance-spot-btcusdt` | `binance-spot` | `BTCUSDT` | `feed-binance-spot-btcusdt:8788` |
| `feed-twelvedata-eurusd` | `twelvedata` | `EUR/USD` | `feed-twelvedata-eurusd:8788` |
| `market` | Dinámico (APIs directas) | Dinámico | `market:8789` |

El Deployment Twelve Data requiere el Secret `feed-twelvedata-credentials`,
con la clave `FEED_TWELVEDATA_API_KEY`. Créalo antes de iniciar Skaffold,
exportando la variable localmente (no guardes el valor en el manifiesto):

```bash
kubectl create secret generic feed-twelvedata-credentials -n default \
  --from-literal=FEED_TWELVEDATA_API_KEY="$FEED_TWELVEDATA_API_KEY"
```

Para usar CoinGecko desde `market`, configura la API key. El catálogo
`/symbols` solo contiene Binance y ya no proporciona metadatos de CoinGecko.
Los clientes que consultan CoinGecko desde `market` pueden enviar
`provider_id`, `network` y `pool_address` directamente. Feed solo responde si
el pool coincide con su configuración; Market usa el pool recibido directamente.
El mapa manual queda como fallback para clientes que no envían esos datos:

```bash
kubectl create secret generic feed-coingecko-credentials -n default \
  --from-literal=FEED_COINGECKO_API_KEY="$FEED_COINGECKO_API_KEY"
kubectl create secret generic market-coingecko-pools -n default \
  --from-literal=MARKET_COINGECKO_POOLS='{"WETHUSDC":{"network":"eth","pool_address":"0x...","provider_id":"ethereum"}}' \
  --dry-run=client -o yaml | kubectl apply -f -
```

`/symbols` guarda los catálogos de Binance Spot y Futures ordenados por volumen
cotizado de 24 horas.

Cada Service es `ClusterIP` y se puede consumir dentro del clúster por DNS,
por ejemplo `http://feed-binance-btcusdt.default:8788` o
`http://market.default:8789`. `market` consulta las APIs por petición y no
mantiene almacenamiento local.

Para comprobar los recursos:

```bash
kubectl get deployments,services,ingressroutes -n default
kubectl kustomize infra/k8s/dev
```

## Producción

`prod/` es un scaffold intencional: no instala Deployments ni Services. Antes
de añadirlos, configura una imagen publicada para el clúster y el
almacenamiento persistente requerido.
