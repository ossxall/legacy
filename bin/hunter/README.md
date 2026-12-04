# Hunter Squeeze

`run.sh` crea `.venv`, instala los requisitos y lee la configuración de
`.env.dev`. Si no se indica un modo, usa `HUNTER_MODE=test`.

- **test**: abre la UI interactiva de Matplotlib en el navegador. Los gráficos
  se consultan al seleccionar símbolos.
- **normal**: recorre los símbolos de Binance Spot y Futures, calcula el Squeeze
  y envía cada gráfico como foto a los usuarios suscritos del bot, con 60 s entre
  símbolos.

Para cambiar de modo, edita `HUNTER_MODE` en `.env.dev` o pasa `--mode test` /
`--mode normal` a `run.sh`.

El modo normal requiere `HUNTER_TELEGRAM_BOT_TOKEN` (también se acepta
`MONITOR_TELEGRAM_BOT_TOKEN`). Los destinatarios se leen de la lista compartida
que mantiene el bot con `/subscribe`; si aún no hay usuarios, Hunter espera y
revisa la lista cada 5 s. No se necesita configurar un `chat_id`.
Para cambiar el intervalo, usa `HUNTER_SYMBOL_INTERVAL_SECONDS` en `.env.dev`.
Envía `/subscribe` al bot para activar los envíos; no hace falta autenticarse.
Tras actualizar el monitor, vuelve a enviar `/subscribe` para guardar tu ID.
`/unsubscribe` deja de recibir avisos y gráficos. No guardes el token en
`.env.example`.

Las URLs y demás variables disponibles están en `.env.example`.
