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
- `GET /live/market/health`
- `GET /live/market/status`
- `GET /livez` y `GET /readyz` para probes

El contrato JSON y los timeframes (`1m`, `3m`, `5m`, `15m`, `30m`, `1h`, `2h`,
`4h`, `6h`, `8h`, `12h`, `1d`, `3d`, `1w`, `1M`) coinciden con `bin/feed`.
Las velas fuente son de `1m`; los intervalos mayores se resamplean de la
respuesta directa del proveedor. El historial se devuelve en orden cronológico.
El WebSocket emite un `snapshot` inicial y luego eventos `candle`. Binance usa
su WebSocket; Twelve Data sondea su API REST.

Los valores OHLCV se parsean, agregan y serializan con decimales exactos, sin
pasar por `f64` en el servidor. Se conserva la escala decimal del proveedor,
incluidos los ceros finales, tanto en las respuestas REST como en WebSocket.
Si un valor excede la precisión decimal soportada, se rechaza en vez de
redondearlo silenciosamente.

Fuentes admitidas: Binance USDⓈ-M Futures (`binance-futures`, compatible con el
alias `binance`), Binance Spot (`binance-spot`) y Twelve Data (`twelvedata`).
`/symbols` proporciona los catálogos Binance. En WebSocket, los errores se envían
en un mensaje `{"type":"error","error":"..."}`.

## Configuración

| Variable | Predeterminado | Uso |
| --- | --- | --- |
| `MARKET_STATUS_HOST` | `0.0.0.0` | Dirección HTTP |
| `MARKET_STATUS_PORT` | `8789` | Puerto HTTP y WebSocket |
| `MARKET_REST_TIMEOUT` | `20` | Timeout REST en segundos |
| `MARKET_REST_POLL_INTERVAL` | `60` | Segundos entre sondeos de Twelve Data |
| `MARKET_WS_CONNECT_TIMEOUT` | `10` | Timeout de conexión al WebSocket de Binance |
| `MARKET_TWELVEDATA_API_KEY` | — | API key para `source=twelvedata` |
| `MARKET_LOG_LEVEL` | `info` | `trace`, `debug`, `info`, `warn` o `error` |

`FEED_TWELVEDATA_API_KEY` se acepta como compatibilidad si no está definida
`MARKET_TWELVEDATA_API_KEY`.
La configuración local se carga desde `.env`, `bin/market/.env` y
`bin/market/.env.dev`.

## Ejecución local

```bash
cargo run --release --manifest-path bin/market/Cargo.toml
```

La UI puede usar `/live/market/...` cuando el endpoint equivalente
`/live/feed/...` no tiene una ruta dedicada para ese par `source-symbol`.
