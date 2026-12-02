#!/usr/bin/env python3
"""Volume profile 3D en vivo (Binance USDⓈ-M Futures), ventana móvil de 24 h.

Instalar:  pip install requests numpy dash plotly
Ejecutar:  python volume_profile.py --symbol BTCUSDT
Abrir:     http://127.0.0.1:8050

Los ticks se guardan en SQLite (ticks_<SYMBOL>.db, junto al script). Al
reiniciar se recargan y la descarga continúa desde el último guardado.

Ejes: X = precio, Y = hora (UTC), Z = volumen (en activo base).

La hoja flotante resume la tendencia de las últimas --horizonte horas: sube
hacia el presente si es alcista y baja si es bajista. Su altura no es volumen.
Describe lo ya ocurrido; no predice el precio.
"""
import argparse
import re
import sqlite3
import threading
import time
from collections import defaultdict
from pathlib import Path

import numpy as np
import plotly.graph_objects as go
import requests
from dash import Dash, Input, Output, dcc, html
from plotly.subplots import make_subplots

from collector_utils import (
    DB_PRUNE_ACTIVE_INTERVAL,
    DB_PRUNE_IDLE_INTERVAL,
    DB_RETENTION_MS,
    prune_old_ticks,
    wait_for_retry,
)

URL = "https://fapi.binance.com/fapi/v1/aggTrades"
MIN_MS = 60_000
HORA_MS = 60 * MIN_MS
VENTANA_MS = 24 * HORA_MS
PAUSA = 0.6  # s entre llamadas (cada una pesa 20)
# La API solo entrega las últimas 48 h; se deja 1 h de margen para reanudar
MAX_REANUDAR_MS = 47 * HORA_MS
MAX_ATRASO_MS = 5 * MIN_MS  # con datos más viejos no se muestra la hoja
UMBRAL = 0.4  # |puntaje| menor que esto = lateral
PESOS = {"Pendiente del precio": 0.35, "Precio vs VWAP": 0.20,
         "Delta de agresión": 0.30, "Migración del VWAP": 0.15}
VERDE, ROJO, GRIS = "#26a69a", "#ef5350", "#9e9e9e"


def ahora_ms():
    return int(time.time() * 1000)


class Ventana:
    """Guarda volumen por (minuto, precio) y descarta lo anterior a 24 h."""

    def __init__(self, symbol, db_path):
        self.symbol = symbol
        self.db_path = db_path
        self.db = None  # se abre en el hilo de descarga
        self.minutos = defaultdict(lambda: defaultdict(float))
        self.delta = defaultdict(float)  # compras - ventas agresivas por minuto
        self.cierre = {}  # último precio de cada minuto
        self.lock = threading.Lock()
        self.next_id = None
        self.ultimo_ts = None
        self.cargando = True
        self.error = None
        self.session = requests.Session()
        self.next_db_prune = 0.0

    def _get(self, **params):
        params.update(symbol=self.symbol, limit=1000)
        while True:
            r = self.session.get(URL, params=params, timeout=15)
            if r.status_code in (418, 429):  # límite de peticiones
                wait_for_retry(r.headers.get("Retry-After"))
                continue
            if not r.ok:
                raise RuntimeError(f"HTTP {r.status_code}: {r.text[:200]}")
            time.sleep(PAUSA)
            return r.json()

    def _abrir_db(self):
        """Abre la base y recarga en memoria lo guardado de las últimas 24 h."""
        db = sqlite3.connect(self.db_path, timeout=30)
        try:
            db.execute("PRAGMA journal_mode=WAL")
            db.execute("PRAGMA busy_timeout=30000")
            db.execute("""CREATE TABLE IF NOT EXISTS ticks (
                a INTEGER PRIMARY KEY,   -- id del aggTrade
                T INTEGER NOT NULL,      -- timestamp en ms (UTC)
                p REAL NOT NULL,         -- precio
                q REAL NOT NULL,         -- cantidad
                m INTEGER NOT NULL       -- 1 = el comprador era maker
            )""")
            db.execute("CREATE INDEX IF NOT EXISTS idx_ticks_T ON ticks (T)")

            minutos = defaultdict(lambda: defaultdict(float))
            delta = defaultdict(float)
            cierre = {}
            ultimo = None
            db.execute("BEGIN")
            ultimo = db.execute(
                "SELECT a, T FROM ticks ORDER BY a DESC LIMIT 1"
            ).fetchone()
            if ultimo is not None:
                desde = (ahora_ms() - VENTANA_MS) // MIN_MS * MIN_MS
                for minuto, precio, vol in db.execute(
                    "SELECT T / ?, p, SUM(q) FROM ticks "
                    "WHERE T >= ? GROUP BY 1, 2",
                    (MIN_MS, desde),
                ):
                    minutos[minuto][precio] = vol
                for minuto, d in db.execute(
                    "SELECT T / ?, SUM(CASE WHEN m THEN -q ELSE q END) "
                    "FROM ticks WHERE T >= ? GROUP BY 1",
                    (MIN_MS, desde),
                ):
                    delta[minuto] = d
                for minuto, precio in db.execute(
                    "SELECT T / ?, p FROM ticks WHERE a IN "
                    "(SELECT MAX(a) FROM ticks WHERE T >= ? GROUP BY T / ?)",
                    (MIN_MS, desde, MIN_MS),
                ):
                    cierre[minuto] = precio
            db.commit()
        except Exception:
            try:
                db.rollback()
            finally:
                db.close()
            raise

        self.db = db
        with self.lock:
            self.minutos = minutos
            self.delta = delta
            self.cierre = cierre
            self.next_id = ultimo[0] + 1 if ultimo else None
            self.ultimo_ts = ultimo[1] if ultimo else None

    def _cerrar_db(self):
        db, self.db = self.db, None
        if db is not None:
            try:
                db.close()
            except sqlite3.Error:
                pass

    def _podar_db_si_corresponde(self):
        now = time.monotonic()
        if now < self.next_db_prune:
            return
        deleted = prune_old_ticks(self.db, ahora_ms() - DB_RETENTION_MS)
        interval = DB_PRUNE_ACTIVE_INTERVAL if deleted else DB_PRUNE_IDLE_INTERVAL
        self.next_db_prune = time.monotonic() + interval

    def _agregar(self, trades):
        # Primero a disco: si falla, next_id no avanza y se reintenta
        with self.db:
            self.db.executemany(
                "INSERT OR IGNORE INTO ticks VALUES (?, ?, ?, ?, ?)",
                [(t["a"], t["T"], float(t["p"]), float(t["q"]), int(t["m"]))
                 for t in trades])
        with self.lock:
            for t in trades:
                minuto, precio, q = t["T"] // MIN_MS, float(t["p"]), float(t["q"])
                self.minutos[minuto][precio] += q
                self.delta[minuto] += -q if t["m"] else q  # m: agredió el vendedor
                self.cierre[minuto] = precio
            self.next_id = trades[-1]["a"] + 1
            self.ultimo_ts = trades[-1]["T"]

    def _podar(self):
        limite = (ahora_ms() - VENTANA_MS) // MIN_MS
        with self.lock:
            for m in [m for m in self.minutos if m < limite]:
                del self.minutos[m]
                self.delta.pop(m, None)
                self.cierre.pop(m, None)

    def _posicionar(self):
        """Busca el primer trade de la ventana (consultas de menos de 1 h)."""
        t = ahora_ms() - VENTANA_MS
        while t < ahora_ms():
            data = self._get(startTime=t, endTime=t + HORA_MS - 1)
            if data:
                self._agregar(data)
                return
            t += HORA_MS

    def correr(self):
        """Hilo de descarga: primero rellena las 24 h y luego sigue en vivo."""
        while True:
            try:
                if self.db is None:
                    self._abrir_db()
                self._podar_db_si_corresponde()
                # Sin datos guardados, o demasiado viejos para reanudar por ID
                if self.next_id is None or self.ultimo_ts < ahora_ms() - MAX_REANUDAR_MS:
                    self.cargando = True
                    self.next_id = None
                    self._posicionar()
                    if self.next_id is None:
                        time.sleep(5)
                        continue
                data = self._get(fromId=self.next_id)
                if data:
                    self._agregar(data)
                if len(data) < 1000:  # ya estamos al día
                    self.cargando = False
                    time.sleep(2)
                self._podar()
                self.error = None
            except sqlite3.Error as e:
                self._cerrar_db()
                self.error = str(e)
                print("Error SQLite:", e)
                time.sleep(10)
            except Exception as e:
                self.error = str(e)
                print("Error:", e)
                time.sleep(10)

    def series(self):
        """Series por minuto, incluyendo la dispersión de precios intraminuto."""
        desde = (ahora_ms() - VENTANA_MS) // MIN_MS
        with self.lock:
            filas = []
            for m, niveles in sorted(self.minutos.items()):
                if m < desde:
                    continue
                vol = sum(niveles.values())
                pv = sum(p * v for p, v in niveles.items())
                vwap_minuto = pv / vol
                varianza_intra = sum(
                    (p - vwap_minuto) ** 2 * v for p, v in niveles.items())
                filas.append((m, self.cierre[m], vol, pv, self.delta[m],
                              varianza_intra))
        return np.array(filas, dtype=float).T if filas else None

    def datos(self):
        """Devuelve arrays (timestamp_ms, precio, volumen) de la ventana."""
        desde = (ahora_ms() - VENTANA_MS) // MIN_MS
        with self.lock:
            filas = [(m * MIN_MS, p, v)
                     for m, niveles in self.minutos.items() if m >= desde
                     for p, v in niveles.items()]
        if not filas:
            return None
        a = np.array(filas, dtype=float)
        return a[:, 0], a[:, 1], a[:, 2]


def calcular_superficie(ts, precio, vol, fin_ms, slice_min, bins, modo):
    """Matriz Z [franjas de tiempo x niveles de precio]."""
    inicio = fin_ms - VENTANA_MS
    n_t = VENTANA_MS // (slice_min * MIN_MS)
    # Se incluye el minuto parcial del borde izquierdo en la primera franja
    ts = np.clip(ts, inicio, fin_ms)
    lo, hi = precio.min(), precio.max()
    if lo == hi:
        lo, hi = lo * 0.999, hi * 1.001
    Z, t_edges, p_edges = np.histogram2d(
        ts, precio, bins=[n_t, bins], range=[[inicio, fin_ms], [lo, hi]], weights=vol)
    if modo == "acumulado":  # perfil en desarrollo
        Z = np.cumsum(Z, axis=0)
    return Z, t_edges, (p_edges[:-1] + p_edges[1:]) / 2


def value_area(perfil, precios, fraccion=0.70):
    """POC, VAH y VAL: se expande desde el POC hacia el vecino con más volumen."""
    poc = int(np.argmax(perfil))
    lo = hi = poc
    acum, objetivo = perfil[poc], perfil.sum() * fraccion
    while acum < objetivo and (lo > 0 or hi < len(perfil) - 1):
        abajo = perfil[lo - 1] if lo > 0 else -1
        arriba = perfil[hi + 1] if hi < len(perfil) - 1 else -1
        if arriba >= abajo:
            hi += 1
            acum += arriba
        else:
            lo -= 1
            acum += abajo
    return precios[poc], precios[hi], precios[lo]


def tendencia(series, horizonte_h):
    """Puntaje de -1 (bajista) a +1 (alcista) y el aporte de cada factor.

    Devuelve None si hay menos de 30 minutos con datos en el horizonte.
    Los pesos y escalas son heurísticos: no están optimizados ni validados.
    """
    minuto, cierre, vol, pv, delta, varianza_intra = series
    h = minuto > minuto[-1] - horizonte_h * 60
    minuto, cierre, vol, pv, delta, varianza_intra = (
        x[h] for x in (minuto, cierre, vol, pv, delta, varianza_intra))
    n = len(minuto)
    if n < 30 or vol.sum() <= 0:
        return None

    # 1) Cambio según la regresión, en unidades del ruido residual del periodo.
    log_cierre = np.log(cierre)
    tiempo = minuto - minuto[0]  # centra el eje para evitar mal condicionamiento
    dt = np.diff(tiempo)
    tiempo_centrado = tiempo - tiempo.mean()
    log_cierre_centrado = log_cierre - log_cierre.mean()
    pendiente = (np.dot(tiempo_centrado, log_cierre_centrado)
                 / np.dot(tiempo_centrado, tiempo_centrado))
    residuos = np.diff(log_cierre) - pendiente * dt
    ruido_por_raiz_minuto = np.sqrt(np.mean((residuos / np.sqrt(dt)) ** 2))
    duracion = tiempo[-1]
    ruido = ruido_por_raiz_minuto * np.sqrt(duracion)
    cambio = pendiente * duracion
    # 2) y 4) Distancias al VWAP, en desviaciones estándar ponderadas
    vwap = pv.sum() / vol.sum()
    vwap_minuto = pv / vol
    varianza = (varianza_intra.sum()
                + np.sum(vol * (vwap_minuto - vwap) ** 2)) / vol.sum()
    sigma = np.sqrt(max(float(varianza), 0.0))
    reciente = minuto > minuto[-1] - horizonte_h * 15  # último cuarto
    vwap_reciente = pv[reciente].sum() / vol[reciente].sum()

    def escalar(valor, escala):
        return float(np.tanh(valor / escala)) if escala > 0 else float(np.sign(valor))

    factores = {
        "Pendiente del precio": escalar(cambio, 2 * ruido),
        "Precio vs VWAP": escalar(cierre[-1] - vwap, 2 * sigma),
        # 3) 5 % de desequilibrio entre compras y ventas ya pesa bastante
        "Delta de agresión": escalar(delta.sum() / vol.sum(), 0.05),
        "Migración del VWAP": escalar(vwap_reciente - vwap, 2 * sigma),
    }
    puntaje = sum(PESOS[k] * v for k, v in factores.items())
    return puntaje, factores


def clasificar(puntaje):
    if puntaje > UMBRAL:
        return "ALCISTA", VERDE
    if puntaje < -UMBRAL:
        return "BAJISTA", ROJO
    return "LATERAL", GRIS


def hoja_flotante(fig, precios, horas, zmax, puntaje):
    """Plano sobre la superficie; su inclinación en el tiempo es el puntaje."""
    nombre, color = clasificar(puntaje)
    base, amplitud = 1.7 * zmax, 0.6 * zmax
    z = base + puntaje * amplitud * np.linspace(-1, 1, len(horas))
    fig.add_trace(go.Surface(
        x=[precios[0], precios[-1]], y=horas, z=np.column_stack([z, z]),
        colorscale=[[0, color], [1, color]], showscale=False, opacity=0.55,
        hovertemplate=f"Hoja de tendencia: {nombre} ({puntaje:+.2f})<extra></extra>"))
    # Línea central, con la punta marcando el presente
    centro = (precios[0] + precios[-1]) / 2
    fig.add_trace(go.Scatter3d(
        x=[centro] * len(horas), y=horas, z=z, mode="lines+markers+text",
        line=dict(color="white", width=7),
        marker=dict(size=[0] * (len(horas) - 1) + [9], color=color),
        text=[""] * (len(horas) - 1) + [nombre],
        textposition="top left", textfont=dict(color=color, size=18),
        hoverinfo="skip", showlegend=False))
    fig.update_layout(scene_zaxis_range=[0, base + 1.3 * amplitud])


def panel(series, resultado, horizonte_h):
    """Precio y VWAP, delta acumulado (CVD) y aporte de cada factor."""
    fig = make_subplots(
        rows=3, cols=1, vertical_spacing=0.1, row_heights=[0.45, 0.3, 0.25],
        subplot_titles=("Precio y VWAP (24 h)", "Delta acumulado (CVD)",
                        "Factores: -1 bajista, +1 alcista"))
    fig.update_layout(template="plotly_dark", uirevision="fija", height=700,
                      margin=dict(l=140, r=20, t=40, b=30), showlegend=False)
    if series is None:
        return fig
    minuto, cierre, vol, pv, delta, _ = series
    horas = (minuto.astype("int64") * MIN_MS).astype("datetime64[ms]")
    horas = np.datetime_as_string(horas, unit="m")
    for fila, y, nombre, color in ((1, cierre, "Precio", "white"),
                                   (1, np.cumsum(pv) / np.cumsum(vol), "VWAP", "orange"),
                                   (2, np.cumsum(delta), "CVD", "#42a5f5")):
        fig.add_trace(go.Scatter(x=horas, y=y, name=nombre, line=dict(color=color)),
                      row=fila, col=1)
    desde = max(0, np.searchsorted(minuto, minuto[-1] - horizonte_h * 60, side="right"))
    for fila in (1, 2):  # zona usada para calcular la tendencia
        fig.add_vrect(x0=horas[desde], x1=horas[-1], fillcolor="white",
                      opacity=0.08, line_width=0, row=fila, col=1)
    if resultado:
        factores = resultado[1]
        fig.add_trace(go.Bar(
            y=list(factores), x=list(factores.values()), orientation="h",
            marker_color=[VERDE if v > 0 else ROJO for v in factores.values()],
            hovertemplate="%{y}: %{x:+.2f}<extra></extra>"), row=3, col=1)
    fig.update_xaxes(range=[-1, 1], row=3, col=1)
    fig.update_yaxes(autorange="reversed", row=3, col=1)
    return fig


def figura(ventana, args):
    fig = go.Figure()
    fig.update_layout(template="plotly_dark", uirevision="fija",  # conserva la cámara
                      height=850, margin=dict(l=0, r=0, t=60, b=0))
    estado = "cargando historial" if ventana.cargando else "en vivo"
    if ventana.error:
        estado = f"error: {ventana.error[:100]}"
    datos = ventana.datos()
    if datos is None:
        fig.update_layout(title=f"{ventana.symbol}: {estado}...")
        return fig

    fin = ahora_ms()
    Z, t_edges, precios = calcular_superficie(
        *datos, fin, args.slice, args.bins, args.modo)
    horas = (t_edges[:-1].astype("int64")).astype("datetime64[ms]")
    horas = np.datetime_as_string(horas, unit="m")

    # Perfil total de 24 h (en modo acumulado es la última fila)
    perfil = Z[-1] if args.modo == "acumulado" else Z.sum(axis=0)
    poc, vah, val = value_area(perfil, precios)

    fig.add_trace(go.Surface(
        x=precios, y=horas, z=Z, colorscale="Viridis", colorbar=dict(title="Vol"),
        hovertemplate="Precio %{x:.6g}<br>%{y} UTC<br>Vol %{z:,.3f}<extra></extra>"))

    for nombre, nivel, color in (("POC", poc, "red"), ("VAH", vah, "orange"),
                                 ("VAL", val, "orange")):
        fig.add_trace(go.Scatter3d(
            x=[nivel, nivel], y=[horas[0], horas[-1]], z=[0, 0], mode="lines",
            line=dict(color=color, width=8), name=f"{nombre} {nivel:.6g}"))

    # No se clasifica con el historial incompleto ni con datos atrasados
    resultado = None
    if ventana.cargando:
        senal = "tendencia: esperando datos completos"
    elif fin - ventana.ultimo_ts > MAX_ATRASO_MS:
        senal = "tendencia: datos atrasados"
    else:
        resultado = tendencia(ventana.series(), args.horizonte)
        senal = "tendencia: datos insuficientes"
    if resultado:
        hoja_flotante(fig, precios, horas, Z.max(), resultado[0])
        senal = (f"{clasificar(resultado[0])[0]} {resultado[0]:+.2f} "
                 f"(últimas {args.horizonte:g} h)")

    atraso = ""
    if ventana.cargando and ventana.ultimo_ts:
        pct = 100 * (ventana.ultimo_ts - (fin - VENTANA_MS)) / VENTANA_MS
        atraso = f" {max(0, min(pct, 100)):.0f}%"
    fig.update_layout(
        title=(f"{ventana.symbol} · 24 h móvil · {estado}{atraso} · <b>{senal}</b><br>"
               f"POC {poc:.6g} | VAH {vah:.6g} | VAL {val:.6g}"),
        legend=dict(x=0, y=1),
        scene=dict(xaxis_title="Precio", yaxis_title="Hora (UTC)", zaxis_title="Volumen",
                   aspectratio=dict(x=1.0, y=1.6, z=0.9),
                   # Vista casi lateral: el tiempo avanza hacia la derecha
                   camera=dict(eye=dict(x=2.0, y=-0.7, z=0.7), center=dict(x=0, y=0, z=-0.1))))
    return fig


def main():
    ap = argparse.ArgumentParser(description="Volume profile 3D, 24 h móvil")
    ap.add_argument("--symbol", default="BTCUSDT")
    ap.add_argument("--slice", type=int, default=15, help="minutos por franja")
    ap.add_argument("--bins", type=int, default=80, help="niveles de precio")
    ap.add_argument("--modo", choices=["franja", "acumulado"], default="franja")
    ap.add_argument("--refresco", type=int, default=15, help="segundos")
    ap.add_argument("--port", type=int, default=8050)
    ap.add_argument("--horizonte", type=float, default=4,
                    help="horas usadas para la tendencia (0.5 a 24)")
    ap.add_argument("--db", help="archivo SQLite (por defecto ticks_<SYMBOL>.db)")
    args = ap.parse_args()
    if not 1 <= args.slice <= 720 or 1440 % args.slice:
        ap.error("--slice debe dividir 1440 (ej. 5, 10, 15, 30, 60)")
    if not 2 <= args.bins <= 1000:
        ap.error("--bins debe estar entre 2 y 1000")

    if not 0.5 <= args.horizonte <= 24:
        ap.error("--horizonte debe estar entre 0.5 y 24")
    if not 1 <= args.refresco <= 3600:
        ap.error("--refresco debe estar entre 1 y 3600 segundos")
    if not 1 <= args.port <= 65535:
        ap.error("--port debe estar entre 1 y 65535")

    symbol = args.symbol.upper()
    if not re.fullmatch(r"[A-Z0-9]{1,30}", symbol):
        ap.error("--symbol solo puede contener letras ASCII y números")
    db_path = args.db or Path(__file__).resolve().parent / f"ticks_{symbol}.db"
    ventana = Ventana(symbol, db_path)
    threading.Thread(target=ventana.correr, daemon=True).start()

    app = Dash(__name__)
    app.layout = html.Div([
        dcc.Graph(id="superficie"),
        dcc.Graph(id="panel"),
        dcc.Interval(id="reloj", interval=args.refresco * 1000),
    ], style={"backgroundColor": "#111", "minHeight": "100vh"})

    @app.callback(Output("superficie", "figure"), Output("panel", "figure"),
                  Input("reloj", "n_intervals"))
    def actualizar(_):
        series = ventana.series()
        al_dia = (series is not None and not ventana.cargando
                  and ahora_ms() - ventana.ultimo_ts <= MAX_ATRASO_MS)
        resultado = tendencia(series, args.horizonte) if al_dia else None
        return figura(ventana, args), panel(series, resultado, args.horizonte)

    app.run(port=args.port, debug=False)


if __name__ == "__main__":
    main()
