# Market API

`bin/market` es el fallback directo de `bin/feed`. Expone el mismo contrato
OHLCV de historial y WebSocket, pero resuelve `source` y `symbol` por petición y
consulta las APIs de los proveedores directamente. No mantiene un collector ni
requiere SQLite, por lo que puede atender combinaciones `source-symbol` que no
tengan un Deployment dedicado de `feed`.

## API

- `GET /live/market/klines?symbol=BTCUSDT&timeframe=5m&limit=500&source=binance-futures`
- `GET /live/market/klines?symbol=BTCUSDT&timeframe=5m&limit=500&source=binance-spot`
- `WS /live/market/ws?symbol=BTCUSDT&timeframe=5m&source=binance-spot`
- `WS /live/market/ws?symbol=FIGR_HELOC&timeframe=4h&source=coingecko&provider_id=figure-heloc`
- `GET /live/market/health`
- `GET /live/market/status`
- `GET /livez` y `GET /readyz` para probes

El contrato JSON y los timeframes (`1m`, `3m`, `5m`, `15m`, `30m`, `1h`, `2h`,
`4h`, `6h`, `8h`, `12h`, `1d`, `3d`, `1w`, `1M`) coinciden con `bin/feed`.
Las velas fuente son de `1m`; los intervalos mayores se resamplean de la
respuesta directa del proveedor. El historial se devuelve en orden cronológico.
El WebSocket emite un `snapshot` inicial y luego eventos `candle`. Binance usa
su WebSocket; Twelve Data y CoinGecko sondean sus APIs REST.

Los valores OHLCV se parsean, agregan y serializan con decimales exactos, sin
pasar por `f64` en el servidor. Se conserva la escala decimal del proveedor,
incluidos los ceros finales, tanto en las respuestas REST como en WebSocket.
Si un valor excede la precisión decimal soportada, se rechaza en vez de
redondearlo silenciosamente.

Fuentes admitidas: Binance USDⓈ-M Futures (`binance-futures`, compatible con el
alias `binance`), Binance Spot (`binance-spot`), Twelve Data (`twelvedata`) y
CoinGecko (`coingecko`). CoinGecko requiere una API key. `/symbols` solo sirve
catálogos Binance; para CoinGecko Onchain, el cliente debe enviar `network` y
`pool_address`, o usar el mapa de pools configurado. Si no hay pool pero sí
`provider_id`, se usa el OHLC de CoinGecko Markets por ID. Los símbolos con pool
Onchain aceptan todos los timeframes de la API. Los símbolos que solo tienen
`provider_id` usan CoinGecko Markets, que solo ofrece velas de 4h; solicitar otro
timeframe devuelve un error con el símbolo y el intervalo admitido. En WebSocket,
el error se envía en un mensaje `{"type":"error","error":"..."}`.

## Configuración

| Variable | Predeterminado | Uso |
| --- | --- | --- |
| `MARKET_STATUS_HOST` | `0.0.0.0` | Dirección HTTP |
| `MARKET_STATUS_PORT` | `8789` | Puerto HTTP y WebSocket |
| `MARKET_REST_TIMEOUT` | `20` | Timeout REST en segundos |
| `MARKET_REST_POLL_INTERVAL` | `60` | Segundos entre sondeos de Twelve Data |
| `MARKET_WS_CONNECT_TIMEOUT` | `10` | Timeout de conexión al WebSocket de Binance |
| `MARKET_TWELVEDATA_API_KEY` | — | API key para `source=twelvedata` |
| `MARKET_COINGECKO_API_KEY` | — | API key para `source=coingecko` |
| `MARKET_COINGECKO_API_PLAN` | `demo` | `demo` o `pro` |
| `MARKET_COINGECKO_POOLS` | — | Mapa JSON de símbolos a objetos `network`/`pool_address` |
| `MARKET_COINGECKO_SYMBOL` | — | Símbolo para el pool único legacy configurado con `NETWORK`/`POOL_ADDRESS` |
| `MARKET_COINGECKO_NETWORK` | — | ID de red del pool único legacy |
| `MARKET_COINGECKO_POOL_ADDRESS` | — | Dirección del pool único legacy |
| `MARKET_COINGECKO_POLL_INTERVAL` | `10` | Segundos entre sondeos (mínimo 5) |
| `MARKET_LOG_LEVEL` | `info` | `trace`, `debug`, `info`, `warn` o `error` |

Las claves `FEED_TWELVEDATA_API_KEY` y `FEED_COINGECKO_*` se aceptan como
compatibilidad si no están definidas sus variables `MARKET_*` equivalentes.
La configuración local se carga desde `.env`, `bin/market/.env` y
`bin/market/.env.dev`.

Ejemplo para configurar varios pools:

```dotenv
MARKET_COINGECKO_API_KEY=tu_clave_demo
MARKET_COINGECKO_POOLS='{"ETH":{"network":"eth","pool_address":"0x...","provider_id":"ethereum"},"WETHUSDC":{"network":"eth","pool_address":"0x...","provider_id":"ethereum"}}'
```

Las claves del mapa son los símbolos exactos enviados por el cliente.
Un pool enviado en la solicitud tiene prioridad sobre el mapa. Para monedas sin
pool, `provider_id` permite consultar el endpoint estándar `/coins/{id}/ohlc`.
Si no se envía pool ni `provider_id` y tampoco hay una clave configurada,
responde 404 con un mensaje explícito.

## Ejecución local

```bash
cargo run --release --manifest-path bin/market/Cargo.toml
```

La UI puede usar `/live/market/...` cuando el endpoint equivalente
`/live/feed/...` no tiene una ruta dedicada para ese par `source-symbol`.
