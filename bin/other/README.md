# Backtest vectorbt — Binance USDⓈ-M BTCUSDT

Backtest básico de cruce de medias móviles SMA sobre velas históricas del
contrato perpetuo **BTCUSDT USDⓈ-M**. Descarga datos del endpoint público de
Binance Futures; no necesita API key.

## Instalación y uso

Desde la raíz del repositorio:

```bash
python3 -m venv .venv
source .venv/bin/activate
pip install -r bin/other/requirements.txt
python bin/other/vectorbt_backtest.py
```

El comando por defecto descarga velas de 1 hora desde 2024-01-01, opera long y
short con SMA 20/50 y guarda `backtest_results.csv` en el directorio actual.
Las señales se desplazan una vela: una señal calculada al cierre se ejecuta al
cierre de la vela siguiente.

Ejemplo con parámetros explícitos:

```bash
python bin/other/vectorbt_backtest.py \
  --interval 4h \
  --start 2023-01-01 \
  --fast 10 \
  --slow 30 \
  --direction both \
  --cash 10000 \
  --exposure 0.95 \
  --fee 0.0005 \
  --slippage 0.0002 \
  --output resultados/btcusdt.csv
```

Opciones disponibles:

```bash
python bin/other/vectorbt_backtest.py --help
```

## Supuestos y limitaciones

- Estrategia didáctica SMA 20/50, long/short; `--direction long-only` desactiva
  los cortos.
- Exposición objetivo máxima del 100% del equity por defecto (95%): no aplica
  apalancamiento.
- Comisión predeterminada de 5 bps y deslizamiento de 2 bps por orden. Ajusta la
  comisión a tu nivel/tarifa real de Binance.
- Usa cierres de velas y no modela funding, margen de mantenimiento,
  liquidaciones, reglas de tamaño de orden ni ejecución intravela. No es una
  simulación exacta de la cuenta de Binance ni una recomendación de inversión.
- El CSV contiene OHLCV, medias, señales y equity marcado a mercado.
