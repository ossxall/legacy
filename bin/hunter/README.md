# Hunter Squeeze

`run.sh` crea `.venv`, instala los requisitos y lee la configuración de
`.env.dev`. Si no se indica un modo, usa `HUNTER_MODE=test`.

- **test**: abre la UI interactiva de Matplotlib en el navegador. Los gráficos
  se consultan al seleccionar símbolos.
- **normal**: recorre los símbolos de Binance Spot/Futures y los de Twelve Data
  incluidos en `bin/hunter/forex.txt`, calcula el Squeeze y arranca juntos el
  bot monitor y el escáner. Solo envía imágenes a los suscriptores cuando detecta
  una de estas señales:

  1. **Valle rojo**: una o más barras negativas consecutivas son rojas (`red`) y
     la barra actual cruza a positivo, en verde (`lime` o `green`). Si el tramo
     negativo contiene barras de otro color, se descarta.
  2. **Valle verde**: una o más barras positivas consecutivas son verde lima
     (`lime`) y la barra actual pasa a verde oscuro (`green`).
  3. **Sin señal**: no se usan patrones de valles históricos; la señal solo se
     emite cuando el patrón termina en la barra actual. En los gráficos, el tramo
     detectado se sombrea en azul y se marca con `INICIO` y `FIN`. Una misma
     señal por vela no se reenvía en cada ciclo.

Para cambiar de modo, edita `HUNTER_MODE` en `.env.dev` o pasa `--mode test` /
`--mode normal` a `run.sh`.

El modo normal requiere `HUNTER_TELEGRAM_BOT_TOKEN` (también se acepta
`MONITOR_TELEGRAM_BOT_TOKEN`). El bot y el escáner comparten la misma lista
activa de `/subscribe`; si aún no hay suscriptores, el escáner espera. No se
necesita configurar un `chat_id`.
Para cambiar el intervalo, usa `HUNTER_SYMBOL_INTERVAL_SECONDS` en `.env.dev`.
En ambos modos, Hunter toma los catálogos de `/symbols`, pero solo consulta velas
en `/live/market/klines` para Twelve Data si el par aparece en
`bin/hunter/forex.txt` (un par por línea). El filtro se aplica antes de consultar
el mercado y también a catálogos antiguos guardados en SQLite. En modo normal,
Hunter guarda en SQLite el catálogo filtrado y el índice del símbolo que está
consultando. Al reiniciar, reanuda desde ese índice; si el catálogo recibido
cambió, empieza desde el primero. La ruta por defecto es
`bin/hunter/data/hunter.db` y se puede cambiar con `HUNTER_DB_PATH`.
Antes de guardarlos, ordena los símbolos Binance que aparecen entre los 100
primeros de CoinGecko por capitalización; conserva el resto detrás, en el orden
recibido.
Envía `/subscribe` al bot para activar los envíos; no hace falta autenticarse.
Usa una sola instancia de polling por token. También puedes iniciar únicamente
el bot con `bin/hunter/monitor/run.sh`. `/unsubscribe` deja de recibir avisos y
gráficos. No guardes el token en `.env.example`.

Las URLs y demás variables disponibles están en `.env.example`.
