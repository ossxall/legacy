# UI · OHLCV

`ui` consume el servicio `bin/feed`: history OHLCV por HTTP y velas vivas
por WebSocket. Para iniciar el feed desde la raíz del repositorio:

```bash
bin/feed/.venv/bin/python bin/feed/run.py
```

Inicia la interfaz con:

```bash
cargo run --manifest-path bin/ui/Cargo.toml
```

Por defecto, la UI conecta a `http://127.0.0.1:8788` y utiliza:

- `GET /live/feed/klines?source=binance&symbol=BTCUSDT&timeframe=1m&limit=1000`
  para history.
- `ws://127.0.0.1:8788/live/feed/ws?source=binance&symbol=BTCUSDT&timeframe=1m`
  para el snapshot inicial y actualizaciones live.

Configura otra dirección base con `UI_FEED_URL` (por ejemplo,
`http://localhost:8788`). Para indicar un endpoint WebSocket completo,
define `UI_FEED_WEBSOCKET_URL`. El símbolo inicial puede fijarse con
`UI_SYMBOL`. Si `/live/feed` responde 404, 502 o 503 para un par `source-symbol`,
la UI solicita historial y WebSocket automáticamente a `/live/market`. El fallback se
deriva del host de `UI_FEED_URL`; define `UI_MARKET_URL` o
`UI_MARKET_WEBSOCKET_URL` solo si `market` usa otro host. `UI_SYMBOLS_URL`
apunta al endpoint JSON base de `symbols`; la UI
consulta `GET /symbols` y construye los catálogos a partir de las fuentes que
devuelve el JSON, sin una lista fija de catálogos. Por defecto usa
`http://127.0.0.1:8790/symbols`. Al ejecutar la UI
fuera del clúster, expón el servicio con
`kubectl port-forward service/symbols 8790:8790`; la UI consulta el catálogo en
segundo plano y lo actualiza cada minuto. El selector ofrece los catálogos
devueltos que tienen un feed disponible; Binance Futures usa `binance-futures`
(compatible con el alias `binance`) y Binance Spot usa `binance-spot`. En Kubernetes,
`BTCUSDT` Spot tiene un feed dedicado y los demás pares usan el fallback de
`market`. Los catálogos Binance se ordenan por volumen cotizado de las últimas
24 horas. Twelve Data conserva su símbolo configurado localmente.
En Minikube, Traefik publica el endpoint `/symbols` sobre el mismo host que
`/live/feed`; configura `UI_SYMBOLS_URL` con ese host.
La UI carga opcionalmente `.env` desde la raíz del proyecto y
`bin/ui/.env` y `bin/ui/.env.dev`, en ese orden; los archivos locales tienen
prioridad sobre el de la raíz, y las variables exportadas en el entorno tienen
prioridad sobre todos los archivos. `bin/ui/.env.dev` es adecuado para la
configuración local y no se versiona. La UI permite elegir Binance o Twelve
Data. Los catálogos pueden incluir pares sin un feed dedicado; la UI los
consulta mediante Market. Las consultas sin feed disponible ni fallback en
market aparecerán como errores de red en «Estado y logs». En el overlay
Kubernetes actual, Twelve Data
dispone de `EUR/USD`. La UI ofrece timeframes desde `1m` hasta `1w`; el feed
también admite `1M`, que no se ofrece en la UI porque su duración depende del
mes calendario.

## Datos y gráficos

Las velas contienen únicamente timestamp y OHLCV (`open_time`, `open`, `high`,
`low`, `close`, `volume`); `is_closed` se conserva como metadato de finalización.
History y live se reconcilian por timestamp en el worker de mercado de cada
pestaña. Cada snapshot ordenado es inmutable y compartido con sus Charts mediante
`Arc`. Los datos live actualizan la vela abierta; una vela cerrada no vuelve a
abrirse por una actualización atrasada.
La UI conserva los literales decimales OHLCV para mostrarlos sin redondeo; solo
convierte a `f64` en los límites de dibujo y cálculo de indicadores.

El catálogo de Charts incluye:

- **Main · OHLCV**: velas, volumen y EMA 55/200.
- **Squeeze Momentum**: momentum, estados de squeeze y divergencias.
- **ADX · Dirección**: ADX 14 y líneas direccionales opcionales, calculadas desde
  high, low y close.
- **RSI · Fuerza relativa**: RSI 14 calculado con TA-Lib, niveles de sobreventa
  y sobrecompra, y divergencias alcistas/bajistas marcadas con líneas.

Cada pestaña conserva sus Charts, su feed y sus snapshots. Los cálculos de EMA,
RSI, ADX y Squeeze se ejecutan fuera del render en un worker de indicadores por
pestaña, que publica resultados inmutables asociados a la generación del snapshot
de mercado. La página 1 muestra Main y Squeeze; la página 2 incluye RSI y ADX.
Los demás Charts se distribuyen en las páginas siguientes, hasta cuatro por
página; el máximo por pestaña sigue siendo de ocho Charts. Sus ventanas se pueden
redimensionar y mover, y los controles de página permiten navegar entre ellas.

La carga inicial solicita suficiente historia para calentar la EMA 200 (1.000
velas). «Cargar 50 velas más» aumenta la consulta hasta el máximo de 1.500 del
feed. Las respuestas HTTP y los mensajes WebSocket se reconcilian por timestamp.
El botón «Logs» muestra configuración de endpoints, estado de conexiones,
operaciones de history y errores; no registra cada actualización live.

```text
                  ┌────────────────────────────┐
                  │ bin/feed · HTTP / WebSocket│
                  └──────────────┬─────────────┘
                                 │ OHLCV
                                 ▼
                  ┌────────────────────────────┐
                  │ Worker de mercado por tab  │
                  │ parsea y reconcilia velas  │
                  └────────┬────────────┬──────┘
                           │            │ señal coalescida
       watch: Arc<ChartSnapshot>        ▼
                           │    ┌────────────────────────────┐
                           │    │ Worker de indicadores       │◄── plan de Charts
                           │    │ EMA, RSI, ADX y Squeeze      │
                           │    └────────────┬───────────────┘
                           │                 │
                           │      watch: Arc<IndicatorSnapshot>
                           ▼                 ▼
                  ┌────────────────────────────┐
                  │ ChartApp / render          │
                  │ Main, RSI, ADX y Squeeze   │
                  └────────────────────────────┘
```
