# Kubernetes

Todos los recursos se despliegan en el namespace `default`. `base/` contiene
la configuración común del servicio. `dev/` despliega un Pod por cada
combinación `source-symbol`; `prod/` solo prepara la configuración común, sin
desplegar workloads todavía.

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

El Deployment Twelve Data requiere el Secret `feed-twelvedata-credentials`,
con la clave `FEED_TWELVEDATA_API_KEY`. Créalo antes de iniciar Skaffold,
exportando la variable localmente (no guardes el valor en el manifiesto):

```bash
kubectl create secret generic feed-twelvedata-credentials -n default \
  --from-literal=FEED_TWELVEDATA_API_KEY="$FEED_TWELVEDATA_API_KEY"
```

Cada Service es `ClusterIP` y se puede consumir dentro del clúster por DNS,
por ejemplo `http://feed-binance-btcusdt.default:8788`. Cada Pod guarda su
SQLite en un `emptyDir` independiente; el contenido se pierde al recrear el
Pod y se vuelve a poblar desde `FEED_START_DATE`. Usa un PVC por instancia si
necesitas persistencia.

Para comprobar los recursos:

```bash
kubectl get deployments,services -n default
kubectl kustomize infra/k8s/dev
```

## Producción

`prod/` es un scaffold intencional: no instala Deployments ni Services. Antes
de añadirlos, configura una imagen publicada para el clúster y el
almacenamiento persistente requerido.
