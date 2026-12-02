# Rust Binance OHLCV feed

`bin/legacy-feed` es la versión Rust del servicio `bin/feed`. Cada proceso
atiende **un solo par source-symbol** (por ahora, Binance y un símbolo), pero
todos los despliegues usan la misma imagen. El símbolo se selecciona con
`FEED_SYMBOL`; no se descarga el intervalo pedido por el cliente: la fuente
siempre es Binance USDⓈ-M Futures con velas `1m`, y los intervalos mayores se
resamplean desde esas velas.

## API

- `GET /live/feed/klines?symbol=BTCUSDT&timeframe=5m&limit=500&source=binance`
- `WS /live/feed/ws?symbol=BTCUSDT&timeframe=5m&source=binance`
- `GET /live/feed/health`
- `GET /live/feed/status`
- `GET /livez` y `GET /readyz` para probes de Kubernetes

Símbolos y timeframes deben ser compatibles con el feed de ese deployment.
Timeframes: `1m`, `3m`, `5m`, `15m`, `30m`, `1h`, `2h`, `4h`, `6h`, `8h`,
`12h`, `1d`, `3d`, `1w` y `1M`. El historial devuelve velas en orden
cronológico ascendente. Los agregados solo se marcan cerrados si tienen todas
las velas fuente cerradas.

El WebSocket envía un mensaje `snapshot` al conectar y luego mensajes `candle`
al recibir actualizaciones Binance 1m. El JSON mantiene el contrato de
`bin/feed` para que los consumidores existentes puedan cambiar de servicio sin
cambiar el formato.

## Configuración

| Variable | Predeterminado | Uso |
| --- | --- | --- |
| `FEED_SOURCE` | `binance` | Única fuente soportada |
| `FEED_SYMBOL` | `BTCUSDT` | Símbolo exclusivo de este proceso |
| `FEED_DB_PATH` | `data/feed.db` | SQLite; rutas relativas se resuelven desde `bin/legacy-feed` |
| `FEED_START_DATE` | `2026-11-01` | Inicio del backfill (`YYYY-MM-DD`) |
| `FEED_STATUS_HOST` | `0.0.0.0` | Dirección HTTP |
| `FEED_STATUS_PORT` | `8788` | Puerto HTTP y WebSocket |
| `FEED_REST_REPAIR_INTERVAL` | `60` | Segundos entre reparaciones REST |
| `FEED_REST_TIMEOUT` | `20` | Timeout REST en segundos |
| `FEED_WS_CONNECT_TIMEOUT` | `10` | Timeout al conectar a Binance |
| `FEED_LOG_LEVEL` | `info` | `trace`, `debug`, `info`, `warn` o `error` |

`FEED_INTERVAL` no altera la suscripción: se consume siempre `1m`.

## Arquitectura

El collector, la persistencia, el historial y el resampling trabajan solo con
el contrato `CandleSource` y el modelo normalizado `Candle`; no dependen de
Binance. Cada adaptador dentro de `src/sources/` interpreta el formato de su
proveedor y pasa los valores por `normalization::normalize_candle` antes de
entregarlos al collector. Actualmente solo está implementado `binance`.

## Ejecución local

Prepara la configuración local una vez:

```bash
cp -n bin/legacy-feed/.env.example bin/legacy-feed/.env.dev
cargo run --release --manifest-path bin/legacy-feed/Cargo.toml
```

El proceso carga `bin/legacy-feed/.env.dev` automáticamente, sin importar el
directorio desde el que se ejecute. Las variables ya exportadas en el entorno
tienen prioridad sobre el archivo. `.env.dev` es opcional, está ignorado por
Git y no se copia en la imagen; Kubernetes configura el Deployment mediante
variables de entorno.

## Kubernetes

Los ejemplos `infra/k8s/dev/feed-binance-btcusdt.yaml`,
`infra/k8s/prod/feed-binance-btcusdt.yaml` y
`infra/k8s/prod/feed-binance-adausdt.yaml` crean deployments y Services
independientes que usan la misma imagen `microstructure/feed`. Para servir otro
par, crea otro Deployment/Service con su propio `FEED_SOURCE` y `FEED_SYMBOL`.
Los Services son `ClusterIP`; otras cargas del clúster los consumen por DNS y
pueden usar HTTP o WebSocket en el puerto `8788`.

Los manifiestos de ejemplo usan `emptyDir` en `/data`: cada Pod mantiene su
SQLite aislada, y un Pod nuevo repuebla el historial desde `FEED_START_DATE`.
Configura un PVC por deployment si necesitas conservar el historial local a
través de recreaciones de Pods.
