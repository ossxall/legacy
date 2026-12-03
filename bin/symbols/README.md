# Symbols service

Servicio Python que mantiene rankings de símbolos por capitalización de mercado
en SQLite. No requiere dependencias externas; usa la biblioteca estándar.

## Fuentes y ranking

- **`coingecko`**: consulta `/coins/markets` ordenado por `market_cap_desc` y
  conserva los símbolos tal como los devuelve CoinGecko, incluida su
  combinación original de mayúsculas y minúsculas. Para cada ticker busca pools
  en CoinGecko Onchain, asocia el token por su `coingecko_coin_id` exacto y
  conserva ranking, `provider_id`, red y dirección del pool en SQLite. También
  persiste el payload original de mercados y la respuesta completa de búsqueda
  de pools para cada símbolo. Si CoinGecko no encuentra un pool para una moneda,
  sus campos de pool quedan vacíos, pero la respuesta de búsqueda se conserva.
  Si la consulta de pools falla, se guarda igualmente el ranking sin pool y se
  registra una advertencia. Requiere `COINGECKO_API_KEY`.
- **`binance`**: Binance Futures USDⓈ-M no ofrece capitalización de mercado.
  Por eso, el servicio cruza el ranking de capitalización de CoinGecko con los
  contratos perpetuos activos de `/fapi/v1/exchangeInfo` y guarda el campo
  `symbol` de Binance sin modificarlo (por ejemplo, `BTCUSDT`). También requiere
  una API key de CoinGecko para construir ese ranking. Persiste además los datos
  originales del mercado CoinGecko y del contrato Binance asociado. Si un ticker
  coincide con varias monedas, o varios tickers/alias pueden corresponder al
  mismo contrato, se excluye para no asociarlo arbitrariamente. La ambigüedad se
  comprueba con el listado completo de CoinGecko; si no se puede verificar, se
  aborta la actualización para conservar los datos existentes.

`--top` es un entero y aplica a cada fuente. CoinGecko pagina hasta completar
la cantidad solicitada. Para Binance, se recorren páginas adicionales de
CoinGecko cuando hace falta para encontrar suficientes contratos listados. Si
una fuente tiene menos símbolos disponibles, se guardan todos los encontrados
y se emite una advertencia. Los símbolos de CoinGecko que coinciden entre
monedas distintas se conservan como filas independientes.

Las consultas a CoinGecko son secuenciales, con 250 monedas por página, una
pausa configurable (2.1 segundos por defecto) y reintentos que respetan
`Retry-After` en respuestas `429`/`418` y errores temporales. También se busca
un pool Onchain por cada ticker CoinGecko distinto, usando la misma pausa; por
eso la primera actualización puede tardar según el tamaño del catálogo.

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
- `GET /readyz`: confirma que SQLite está disponible para consultas.

Las respuestas normales de símbolos contienen `source`, `count`, `symbols`,
`records`, `requested_top_n` y `updated_at`. `symbols` mantiene la lista de
tickers para compatibilidad; `records` incluye para cada elemento su ranking,
`market_cap`, `provider_id` y, para CoinGecko, `network` y `pool_address`.
`source_data` se devuelve como `null` por defecto para no cargar ni serializar
los payloads originales, que pueden ser grandes. Para solicitarlos explícitamente,
usa `include_source_data=true` en la ruta de consulta:

```bash
curl 'http://127.0.0.1:8790/symbols?source=coingecko&include_source_data=true'
```

La respuesta completa puede consumir mucha memoria y generar decenas de MiB; no
la uses en comprobaciones de salud ni en clientes que solo necesitan los campos
resumidos.
Por ejemplo:

```bash
curl 'http://127.0.0.1:8790/symbols?source=binance'
```

El servidor usa el mismo `SYMBOLS_DB_PATH` que el proceso de actualización y
escucha solo en localhost por defecto. Configura `SYMBOLS_HTTP_HOST=0.0.0.0`
si necesitas aceptar conexiones desde otras interfaces.

## Kubernetes

Los manifiestos de `infra/k8s/base` incluyen un `Deployment` con el actualizador
y la API en el mismo Pod, un `Service` interno y un PVC de 1 GiB para SQLite.
Así los dos procesos comparten el archivo de base de datos, y el PVC conserva
los datos cuando el Pod se recrea. El despliegue usa una réplica porque SQLite
en un volumen `ReadWriteOnce` no está pensado para varias instancias escritoras.

Guarda la clave fuera del repositorio y créala en el mismo namespace antes de
desplegar:

```bash
kubectl create secret generic symbols-credentials \
  --from-literal=COINGECKO_API_KEY="$COINGECKO_API_KEY"
```

Para el entorno local con Minikube, `./dev.sh` construye la imagen
`microstructure/symbols:dev` usando el Docker local, la carga en Minikube y
aplica `infra/k8s/dev` con Skaffold. Para aplicar los manifiestos manualmente,
construye/carga la imagen en el runtime del clúster y ejecuta:

```bash
docker build -t microstructure/symbols:dev -f bin/symbols/Dockerfile .
minikube image load --daemon microstructure/symbols:dev
kubectl apply -k infra/k8s/dev
kubectl port-forward service/symbols 8790:8790
```

La API queda disponible dentro del clúster como `http://symbols:8790`. La
configuración de la imagen se puede sobrescribir en la ConfigMap
`symbols-defaults`. Para producción, `infra/k8s/prod` incluye los mismos
recursos: configura allí una imagen publicada en un registry y aplica
`kubectl apply -k infra/k8s/prod`.

## SQLite

El archivo contiene dos tablas:

- `symbols`: `source`, `rank`, `symbol`, `market_cap`, `provider_id` y
  `network`, `pool_address`, `source_data_json` y `updated_at`. `source_data_json`
  conserva los payloads originales de las API asociados a cada símbolo. El
  reemplazo se hace en una transacción por fuente; refrescar Binance no borra
  CoinGecko ni viceversa. Las nuevas columnas se agregan automáticamente a
  bases de datos existentes.
- `source_updates`: hora de última actualización, top solicitado y cantidad
  guardada para cada fuente.
