# Hunter Squeeze

`run.sh` crea `.venv`, instala los requisitos y lee la configuración de
`.env.dev`. Si no se indica un modo, usa `HUNTER_MODE=test`.

- **test**: abre la UI interactiva de Matplotlib en el navegador. Los gráficos
  se consultan al seleccionar símbolos.
- **normal**: recorre los símbolos de Binance Spot y Futures, calcula el Squeeze
  y arranca el bot monitor y el escáner juntos. Solo envía imágenes a los
  suscriptores cuando detecta un cambio de color en un valle del histograma:
  el valle que se está formando: todas sus barras deben ser rojas antes de que
  la última pase a rojo oscuro, o verde lima antes de que pase a verde oscuro.
  El valle se delimita por el cruce del cero, así que los valles históricos no
  afectan la detección. En los gráficos, el tramo activo se sombrea en azul y
  se marca con `INICIO` y `FIN`, incluso mientras aún se está formando. Una
  misma señal por vela no se reenvía en cada ciclo.

Para cambiar de modo, edita `HUNTER_MODE` en `.env.dev` o pasa `--mode test` /
`--mode normal` a `run.sh`.

El modo normal requiere `HUNTER_TELEGRAM_BOT_TOKEN` (también se acepta
`MONITOR_TELEGRAM_BOT_TOKEN`). El bot y el escáner comparten la misma lista
activa de `/subscribe`; si aún no hay suscriptores, el escáner espera. No se
necesita configurar un `chat_id`.
Para cambiar el intervalo, usa `HUNTER_SYMBOL_INTERVAL_SECONDS` en `.env.dev`.
En modo normal, Hunter guarda en SQLite el catálogo recibido de `/symbols` y el
índice del símbolo que está consultando. Al reiniciar, reanuda desde ese índice;
si el catálogo recibido cambió, empieza desde el primero. La ruta por defecto es
`bin/hunter/data/hunter.db` y se puede cambiar con `HUNTER_DB_PATH`.
Envía `/subscribe` al bot para activar los envíos; no hace falta autenticarse.
Usa una sola instancia de polling por token. También puedes iniciar únicamente
el bot con `bin/hunter/monitor/run.sh`. `/unsubscribe` deja de recibir avisos y
gráficos. No guardes el token en `.env.example`.

Las URLs y demás variables disponibles están en `.env.example`.
