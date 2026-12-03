# Symbols service

Servicio Python que mantiene catálogos de Binance en SQLite. No requiere
dependencias externas; usa la biblioteca estándar y las APIs públicas de
Binance.

## Fuentes y ranking

- **`binance-futures`**: contratos perpetuos USDⓈ-M activos de
  `/fapi/v1/exchangeInfo`, ordenados por `quoteVolume` de
  `/fapi/v1/ticker/24hr`.
- **`binance-spot`**: pares Spot activos que permiten trading Spot de
  `/api/v3/exchangeInfo`, ordenados por `quoteVolume` de
  `/api/v3/ticker/24hr`.

Los símbolos conservan el formato exacto de Binance (por ejemplo, `BTCUSDT`).
El volumen guardado como `quote_volume_24h` es el volumen de las últimas 24 horas
en la moneda cotizada del par, tal como lo devuelve Binance. No se convierte a
una divisa común: los volúmenes de pares con distintas monedas cotizadas no son
directamente comparables.

Se guardan todos los mercados activos que tengan un volumen 24 h válido; no hay
un límite por cantidad. Los resultados se ordenan por volumen, con el símbolo
como desempate. Cada catálogo se actualiza de forma independiente, así que un
fallo en Futures no impide refrescar Spot, y viceversa.

## Configuración y ejecución

Configura las variables en `bin/symbols/.env` (puedes copiar
`.env.example`) o en el entorno:

| Variable | Default | Descripción |
| --- | --- | --- |
| `SYMBOLS_SOURCES` | `binance-futures,binance-spot` | Fuentes a actualizar |
| `SYMBOLS_REFRESH_INTERVAL_SECONDS` | `604800` | Intervalo exitoso (una semana) |
| `SYMBOLS_RETRY_INTERVAL_SECONDS` | `300` | Espera tras una actualización fallida |
| `SYMBOLS_DB_PATH` | `bin/symbols/data/symbols.db` | Archivo SQLite |
| `SYMBOLS_HTTP_HOST` | `127.0.0.1` | Dirección de escucha HTTP |
| `SYMBOLS_HTTP_PORT` | `8790` | Puerto HTTP |

Inicia el servicio periódico:

```bash
bin/symbols/run.sh
```

Opciones de línea de comandos como `--interval`, `--sources` y `--db`
sobrescriben la configuración del entorno. `--top` y `SYMBOLS_TOP_N` se aceptan
por compatibilidad, pero se ignoran. Para una sola actualización:

```bash
bin/symbols/run.sh --once
```

Para leer los valores guardados (uno por línea):

```bash
bin/symbols/run.sh --list binance-futures
bin/symbols/run.sh --list binance-spot
```

## API HTTP

Inicia el servidor de solo lectura en otro proceso:

```bash
python3 bin/symbols/server.py
```

Endpoints:

- `GET /symbols?source=binance-futures` o `GET /symbols/binance-futures`:
  contratos Futures.
- `GET /symbols?source=binance-spot` o `GET /symbols/binance-spot`: pares Spot.
- `GET /symbols`: devuelve ambos catálogos, aislados en el JSON.
- `GET /health`: confirma que el servidor está activo.
- `GET /readyz`: confirma que SQLite está disponible para consultas.

Las respuestas de símbolos contienen `source`, `count`, `symbols`, `records`,
`requested_top_n` y `updated_at`. `requested_top_n` es `null` para los catálogos
actualizados sin límite. Cada registro incluye `rank`, `symbol`,
`quote_volume_24h` y `price_tick_size`, tomado del filtro `PRICE_FILTER` de
Binance (o `null` si no está disponible). `source_data` se devuelve como `null`
por defecto para no cargar ni serializar los payloads originales. Para
solicitarlos explícitamente, usa `include_source_data=true` en la ruta de consulta:

```bash
curl 'http://127.0.0.1:8790/symbols?source=binance-futures&include_source_data=true'
```

La respuesta completa puede consumir mucha memoria; no la uses en comprobaciones
de salud ni en clientes que solo necesitan los campos resumidos.

El servidor usa el mismo `SYMBOLS_DB_PATH` que el proceso de actualización y
escucha solo en localhost por defecto. Configura `SYMBOLS_HTTP_HOST=0.0.0.0`
si necesitas aceptar conexiones desde otras interfaces.

## Kubernetes

Los manifiestos de `infra/k8s/base` incluyen un `Deployment` con el actualizador
y la API en el mismo Pod, un `Service` interno y un PVC de 1 GiB para SQLite.
Así los dos procesos comparten el archivo de base de datos, y el PVC conserva
los datos cuando el Pod se recrea. El despliegue usa una réplica porque SQLite
en un volumen `ReadWriteOnce` no está pensado para varias instancias escritoras.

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

- `symbols`: fuente, ranking, símbolo, `quote_volume_24h`, payload de origen y
  hora de actualización. El reemplazo se hace en una transacción por fuente;
  refrescar un catálogo Binance no borra el otro. Las bases antiguas agregan
  automáticamente la columna de volumen; hasta refrescarse, sus volúmenes
  previos quedan como desconocidos (`0`). Los datos antiguos de `binance` se
  migran a `binance-futures`; se descartan filas de fuentes que ya no están
  admitidas.
- `source_updates`: hora de última actualización, metadato de límite heredado
  (cero para las actualizaciones sin límite) y cantidad guardada para cada fuente.
