# Rust OHLCV feed

`bin/feed` es el servicio Rust. Cada proceso
atiende **un solo par source-symbol**; todos los despliegues usan la misma
imagen. El símbolo se selecciona con `FEED_SYMBOL`; no se descarga el intervalo
pedido por el cliente: las fuentes entregan velas `1m` y los intervalos
mayores se resamplean desde esas velas. Las fuentes disponibles son Binance
USDⓈ-M Futures (`binance-futures`, con `binance` como alias compatible),
Binance Spot (`binance-spot`), Twelve Data (`twelvedata`) y CoinGecko Onchain
(`coingecko`).

## API

- `GET /live/feed/klines?symbol=BTCUSDT&timeframe=5m&limit=500&source=binance-futures`
- `WS /live/feed/ws?symbol=BTCUSDT&timeframe=5m&source=binance-spot`
- `GET /live/feed/health`
- `GET /live/feed/status`
- `GET /livez` y `GET /readyz` para probes de Kubernetes

Símbolos y timeframes deben ser compatibles con el feed de ese deployment.
Timeframes: `1m`, `3m`, `5m`, `15m`, `30m`, `1h`, `2h`, `4h`, `6h`, `8h`,
`12h`, `1d`, `3d`, `1w` y `1M`. El historial devuelve velas en orden
cronológico ascendente. Los agregados solo se marcan cerrados si tienen todas
las velas fuente cerradas.
`/symbols` solo proporciona catálogos Binance. Para CoinGecko, configura
`network` y `pool_address` en este proceso; el feed solo sirve el pool que
coincide con su configuración. Si no coincide, responde 404 para que el cliente
pruebe el fallback de Market.

El WebSocket del feed envía un mensaje `snapshot` al conectar y luego mensajes
`candle` al recibir actualizaciones de la fuente. Futures y Spot usan sus
respectivos streams WebSocket y endpoints REST de klines;
Twelve Data sondea su endpoint REST de series temporales cada
`FEED_REST_REPAIR_INTERVAL`, consultando una ventana móvil de 30 minutos para
tolerar retrasos del proveedor. Las respuestas “no data” se tratan como una
ventana vacía, no como una desconexión. Twelve Data limita sus solicitudes a una
cada 8 segundos y el sondeo continuo también cubre la reparación reciente para
evitar solicitudes REST duplicadas. El JSON mantiene el contrato de `bin/feed`
para que los consumidores puedan cambiar de fuente sin cambiar el formato.
Twelve Data solo proporciona OHLCV en este endpoint; los campos de volumen
cotizado, operaciones y volumen taker se almacenan como cero.

CoinGecko usa el endpoint REST de OHLCV de pools de GeckoTerminal (red + dirección
del pool), no el endpoint de precios de monedas, que no entrega OHLCV completo.
Como ese endpoint no ofrece un WebSocket de velas, el feed consulta cada
`FEED_COINGECKO_POLL_INTERVAL` segundos (10 por defecto) y publica la vela más
reciente, incluida la vela aún abierta, por el WebSocket del feed. La API Demo
permite 100 solicitudes/minuto; la fuente separa las solicitudes al menos un
segundo y reintenta `429` y errores `5xx` con backoff. Cada consulta, incluidos
errores HTTP, cuenta para el límite. La API básica ofrece hasta 6 meses de
historial; se pueden pedir hasta 1000 velas por página. Campos que CoinGecko no
proporciona (volumen cotizado, operaciones y volumen taker) se almacenan como
cero.

## Configuración

| Variable | Predeterminado | Uso |
| --- | --- | --- |
| `FEED_SOURCE` | `binance` | `binance`, `binance-futures`, `binance-spot`, `twelvedata` o `coingecko` |
| `FEED_SYMBOL` | `BTCUSDT` | Etiqueta del mercado que sirve este proceso (p. ej. `WETHUSDC` para CoinGecko) |
| `FEED_TWELVEDATA_API_KEY` | — | API key obligatoria para `FEED_SOURCE=twelvedata` |
| `FEED_COINGECKO_API_KEY` | — | API key obligatoria para `FEED_SOURCE=coingecko` |
| `FEED_COINGECKO_API_PLAN` | `demo` | `demo` o `pro`; selecciona host y cabecera de autenticación |
| `FEED_COINGECKO_NETWORK` | — | ID de red de CoinGecko Onchain (por ejemplo, `eth` o `solana`) |
| `FEED_COINGECKO_POOL_ADDRESS` | — | Dirección del pool que se consultará |
| `FEED_COINGECKO_POLL_INTERVAL` | `10` | Segundos entre consultas de la última vela (mínimo 5) |
| `FEED_DB_PATH` | `data/feed.db` | SQLite; rutas relativas se resuelven desde `bin/feed` |
| `FEED_START_DATE` | `2026-11-01` | Inicio del backfill (`YYYY-MM-DD`) |
| `FEED_STATUS_HOST` | `0.0.0.0` | Dirección HTTP |
| `FEED_STATUS_PORT` | `8788` | Puerto HTTP y WebSocket |
| `FEED_REST_REPAIR_INTERVAL` | `60` | Segundos entre reparaciones REST y sondeos de Twelve Data |
| `FEED_REST_TIMEOUT` | `20` | Timeout de peticiones REST en segundos |
| `FEED_WS_CONNECT_TIMEOUT` | `10` | Timeout al conectar a Binance |
| `FEED_LOG_LEVEL` | `info` | `trace`, `debug`, `info`, `warn` o `error` |

`FEED_INTERVAL` no altera la suscripción: se consume siempre `1m`.

## Arquitectura

El collector, la persistencia, el historial y el resampling trabajan solo con
el contrato `CandleSource` y el modelo normalizado `Candle`; no dependen de
ningún proveedor. Cada adaptador dentro de `src/sources/` interpreta el formato
de su proveedor y pasa los valores por `normalization::normalize_candle` antes
de entregarlos al collector.

Los valores OHLCV se parsean y agregan con decimales exactos (`Decimal`), y la
API los serializa como números JSON decimales, conservando los dígitos y la
escala recibidos del proveedor. SQLite conserva las representaciones exactas en
columnas de texto; las columnas `REAL` existentes se mantienen solo para
compatibilidad. Los datos históricos que ya estaban guardados como `REAL` no
pueden recuperar dígitos que se hubieran perdido antes de esta migración. Los
valores que exceden la precisión decimal soportada se rechazan, no se redondean.

## Ejecución local

Prepara la configuración local una vez:

```bash
cp -n bin/feed/.env.example bin/feed/.env.dev
cargo run --release --manifest-path bin/feed/Cargo.toml
```

El proceso carga el `.env` de la raíz del proyecto, `bin/feed/.env` y
`bin/feed/.env.dev` automáticamente, sin importar el directorio desde el que se
ejecute. En caso de repetirse una variable, los archivos locales tienen
prioridad sobre el `.env` de la raíz y `.env.dev` sobre `bin/feed/.env`; las
variables exportadas en el entorno tienen prioridad sobre todos los archivos.
Para Twelve Data define `FEED_TWELVEDATA_API_KEY` en uno de esos archivos. Los
archivos `.env` son opcionales; `.env.dev` está ignorado por Git y no se copia
en la imagen. Para CoinGecko configura además la API key, el ID de red y la
dirección del pool. Kubernetes configura el Deployment mediante variables de
entorno.

Ejemplo mínimo para servir el pool WETH/USDC de Ethereum:

```dotenv
FEED_SOURCE=coingecko
FEED_SYMBOL=WETHUSDC
FEED_COINGECKO_API_KEY=tu_clave_demo
FEED_COINGECKO_NETWORK=eth
FEED_COINGECKO_POOL_ADDRESS=0x...
```

## Kubernetes

Los manifiestos Kustomize están en `infra/k8s/`: `dev/` crea instancias
independientes para `binance-futures/BTCUSDT`, `binance-futures/ADAUSDT`,
`binance-spot/BTCUSDT` y `twelvedata/EUR/USD`, cada una con su Deployment y
Service. Twelve Data lee
`FEED_TWELVEDATA_API_KEY` desde el Secret `feed-twelvedata-credentials`.
Todos los recursos usan el namespace `default`.
`base/` guarda la configuración común; `prod/` no despliega workloads todavía. Consulta
[`infra/k8s/README.md`](../../infra/k8s/README.md) para iniciar Skaffold.
