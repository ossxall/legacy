# Kubernetes

Todos los recursos se despliegan en el namespace `default`. `base/` contiene
la configuración común del servicio. `dev/` despliega un Pod por cada
combinación `source-symbol`; `prod/` solo prepara la configuración común, sin
desplegar workloads todavía.

## Desarrollo

Construye la imagen desde la raíz del repositorio y asegúrate de que esté
disponible para los nodos del clúster (cárgala en el clúster local o súbela a un
registry):

```bash
docker build -f bin/feed/Dockerfile -t microstructure/feed:dev .
kubectl apply -k infra/k8s/dev
```

El overlay crea:

| Deployment | Source | Symbol | Service |
| --- | --- | --- | --- |
| `feed-binance-btcusdt` | `binance` | `BTCUSDT` | `feed-binance-btcusdt:8788` |
| `feed-binance-adausdt` | `binance` | `ADAUSDT` | `feed-binance-adausdt:8788` |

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
