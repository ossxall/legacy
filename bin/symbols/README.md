# Symbols service

Servicio Python que mantiene rankings de símbolos por capitalización de mercado
en SQLite. No requiere dependencias externas; usa la biblioteca estándar.

## Fuentes y ranking

- **`coingecko`**: consulta `/coins/markets` ordenado por `market_cap_desc` y
  guarda el campo `symbol` tal como lo devuelve CoinGecko (por ejemplo,
  `btc`). Requiere `COINGECKO_API_KEY`.
- **`binance`**: Binance Futures USDⓈ-M no ofrece capitalización de mercado.
  Por eso, el servicio cruza el ranking de capitalización de CoinGecko con los
  contratos perpetuos activos de `/fapi/v1/exchangeInfo` y guarda el campo
  `symbol` de Binance sin modificarlo (por ejemplo, `BTCUSDT`). También requiere
  una API key de CoinGecko para construir ese ranking.

`--top` es un entero y aplica a cada fuente. CoinGecko pagina hasta completar
la cantidad solicitada. Para Binance, se recorren páginas adicionales de
CoinGecko cuando hace falta para encontrar suficientes contratos listados. Si
una fuente tiene menos símbolos disponibles, se guardan todos los encontrados
y se emite una advertencia. Los símbolos de CoinGecko que coinciden entre
monedas distintas se conservan como filas independientes.

Las consultas a CoinGecko son secuenciales, con 250 monedas por página, una
pausa configurable (2.1 segundos por defecto) y reintentos que respetan
`Retry-After` en respuestas `429`/`418` y errores temporales.

## Configuración y ejecución

Configura las variables en `bin/symbols/.env` (puedes copiar
`.env.example`) o en el entorno:

| Variable | Default | Descripción |
| --- | --- | --- |
| `COINGECKO_API_KEY` | — | API key obligatoria para el ranking |
| `COINGECKO_API_PLAN` | `demo` | `demo` o `pro` |
| `SYMBOLS_TOP_N` | `1000` | Cantidad de símbolos por fuente |
| `SYMBOLS_SOURCES` | `binance,coingecko` | Fuentes a actualizar |
| `SYMBOLS_REFRESH_INTERVAL_SECONDS` | `604800` | Intervalo exitoso (una semana) |
| `SYMBOLS_RETRY_INTERVAL_SECONDS` | `300` | Espera tras una actualización fallida |
| `COINGECKO_REQUEST_DELAY_SECONDS` | `2.1` | Pausa mínima entre peticiones |
| `COINGECKO_VS_CURRENCY` | `usd` | Divisa del endpoint de mercados |
| `SYMBOLS_DB_PATH` | `bin/symbols/data/symbols.db` | Archivo SQLite |
| `SYMBOLS_HTTP_HOST` | `127.0.0.1` | Dirección de escucha HTTP |
| `SYMBOLS_HTTP_PORT` | `8790` | Puerto HTTP |

Inicia el servicio periódico:

```bash
cp bin/symbols/.env.example bin/symbols/.env
# Edita COINGECKO_API_KEY en bin/symbols/.env
bin/symbols/run.sh
```

Opciones de línea de comandos como `--top`, `--interval`, `--sources` y `--db`
sobrescriben la configuración del entorno. Para una sola actualización:

```bash
bin/symbols/run.sh --once --top 1000
```

Para leer los valores guardados (uno por línea):

```bash
bin/symbols/run.sh --list binance
bin/symbols/run.sh --list coingecko
```

## API HTTP

Inicia el servidor de solo lectura en otro proceso:

```bash
python3 bin/symbols/server.py
```

Endpoints:

- `GET /symbols?source=binance` o `GET /symbols/binance`: lista de Binance.
- `GET /symbols?source=coingecko` o `GET /symbols/coingecko`: lista de CoinGecko.
- `GET /symbols`: devuelve ambas fuentes, aisladas en el JSON.
- `GET /health`: confirma que el servidor está activo.

Las respuestas de símbolos contienen `source`, `count`, `symbols`,
`requested_top_n` y `updated_at`. Por ejemplo:

```bash
curl 'http://127.0.0.1:8790/symbols?source=binance'
```

El servidor usa el mismo `SYMBOLS_DB_PATH` que el proceso de actualización y
escucha solo en localhost por defecto. Configura `SYMBOLS_HTTP_HOST=0.0.0.0`
si necesitas aceptar conexiones desde otras interfaces.

## SQLite

El archivo contiene dos tablas:

- `symbols`: `source`, `rank`, `symbol`, `market_cap`, `provider_id` y
  `updated_at`. El reemplazo se hace en una transacción por fuente; refrescar
  Binance no borra CoinGecko ni viceversa.
- `source_updates`: hora de última actualización, top solicitado y cantidad
  guardada para cada fuente.
