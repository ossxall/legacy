# UI · OHLCV

`ui` consumes the `bin/feed` service: OHLCV history over HTTP and live candles
over WebSocket. To start the feed from the repository root:

```bash
bin/feed/.venv/bin/python bin/feed/run.py
```

Start the interface with:

```bash
cargo run --manifest-path bin/ui/Cargo.toml
```

By default, the UI connects to `http://127.0.0.1:8788` and uses:

- `GET /live/feed/klines?source=binance&symbol=BTCUSDT&timeframe=1m&limit=1000`
  for history.
- `ws://127.0.0.1:8788/live/feed/ws?source=binance&symbol=BTCUSDT&timeframe=1m`
  for the initial snapshot and live updates.

Configure another base address with `UI_FEED_URL` (for example,
`http://localhost:8788`). To specify a full WebSocket endpoint,
define `UI_FEED_WEBSOCKET_URL`. The initial symbol can be set with
`UI_SYMBOL`. If `/live/feed` responds with 404, 502, or 503 for a `source-symbol`
pair, the UI automatically requests history and WebSocket from `/live/market`. The fallback
is derived from the host in `UI_FEED_URL`; define `UI_MARKET_URL` or
`UI_MARKET_WEBSOCKET_URL` only if `market` uses another host. `UI_SYMBOLS_URL`
points to the base JSON endpoint of `symbols`; the UI
queries `GET /symbols` and builds the catalogs from the sources that
the JSON returns, without a fixed list of catalogs. By default it uses
`http://127.0.0.1:8790/symbols`. When running the UI
outside the cluster, expose the service with
`kubectl port-forward service/symbols 8790:8790`; the UI queries the catalog in
the background and updates it every minute. The selector offers the catalogs
returned that have an available feed; Binance Futures uses `binance-futures`
(compatible with the `binance` alias) and Binance Spot uses `binance-spot`. In Kubernetes,
Spot `BTCUSDT` has a dedicated feed and the other pairs use the `market`
fallback. Binance catalogs are sorted by quoted volume over the last
24 hours. Twelve Data keeps its locally configured symbol.
In Minikube, Traefik publishes the `/symbols` endpoint on the same host as
`/live/feed`; configure `UI_SYMBOLS_URL` with that host.
The UI optionally loads `.env` from the project root and
`bin/ui/.env` and `bin/ui/.env.dev`, in that order; local files take
priority over the root one, and variables exported in the environment take
priority over all files. `bin/ui/.env.dev` is suitable for local
configuration and is not versioned. The UI lets you choose Binance or Twelve
Data. Catalogs can include pairs without a dedicated feed; the UI
queries them through Market. Requests without an available feed or fallback in
market will appear as network errors in «Status and logs». In the current
Kubernetes overlay, Twelve Data
provides `EUR/USD`. The UI offers timeframes from `1m` to `1w`; the feed
also supports `1M`, which is not offered in the UI because its duration depends on the
calendar month.
At startup, choose «Intraday preset» to open tabs for `1D`, `4h`, `30m`, `5m`,
and `1m` for the selected source and symbol, or use «Load chart» to open a
single timeframe.

## Data and charts

Candles contain only a timestamp and OHLCV (`open_time`, `open`, `high`,
`low`, `close`, `volume`); `is_closed` is kept as completion metadata.
History and live are reconciled by timestamp in each tab's market
worker. Each ordered snapshot is immutable and shared with its Charts through
`Arc`. Live data updates the open candle; a closed candle is not reopened
by a delayed update.
The UI keeps the exact OHLCV decimal literals to display them without rounding; it only
converts to `f64` at the drawing limits and for indicator calculations.

The Charts catalog includes:

- **Main · OHLCV**: candles, volume, and EMA 55/200.
- **Squeeze Momentum**: momentum, squeeze states, and divergences.
- **ADX · Direction**: ADX 14 and optional directional lines, calculated from
  high, low, and close.
- **RSI · Relative strength**: RSI 14 calculated with TA-Lib, oversold
  and overbought levels, and bullish/bearish divergences marked with lines.

Each tab keeps its Charts, its feed, and its snapshots. The EMA,
RSI, ADX, and Squeeze calculations run outside render in a per-tab indicator
worker, which publishes immutable results associated with the market snapshot
generation. Page 1 shows Main and Squeeze; page 2 includes RSI and ADX.
The other Charts are distributed across the following pages, up to four per
page; the maximum per tab remains eight Charts. Their windows can be
resized and moved, and the page controls allow navigating between them.

The initial load requests enough history to warm up the EMA 200 (1,000
candles). «Load 50 more candles» increases the request up to the feed's maximum of 1,500.
HTTP responses and WebSocket messages are reconciled by timestamp.
The «Logs» button shows endpoint configuration, connection status,
history operations, and errors; it does not log every live update.

```text
                  ┌────────────────────────────┐
                  │ bin/feed · HTTP / WebSocket│
                  └──────────────┬─────────────┘
                                 │ OHLCV
                                 ▼
                  ┌────────────────────────────┐
                  │ Market worker per tab      │
                  │ parses and reconciles bars │
                  └────────┬────────────┬──────┘
                           │            │ coalesced signal
       watch: Arc<ChartSnapshot>        ▼
                           │    ┌────────────────────────────┐
                           │    │ Indicator worker            │◄── Chart plan
                           │    │ EMA, RSI, ADX, and Squeeze   │
                           │    └────────────┬───────────────┘
                           │                 │
                           │      watch: Arc<IndicatorSnapshot>
                           ▼                 ▼
                  ┌────────────────────────────┐
                  │ ChartApp / render          │
                  │ Main, RSI, ADX, and Squeeze│
                  └────────────────────────────┘
```
