"""Time-based reference watchlists for global markets, displayed in Colombia time."""

from __future__ import annotations

from datetime import datetime
from zoneinfo import ZoneInfo


COT = ZoneInfo("America/Bogota")
NEW_YORK = "America/New_York"
LONDON = "Europe/London"
BERLIN = "Europe/Berlin"
SYDNEY = "Australia/Sydney"
TOKYO = "Asia/Tokyo"
HONG_KONG = "Asia/Hong_Kong"
CHICAGO = "America/Chicago"

FOREX_SESSIONS = (
    ("Sídney", SYDNEY, 8 * 60, 17 * 60, ("AUD/USD", "NZD/USD", "AUD/JPY")),
    (
        "Tokio",
        TOKYO,
        9 * 60,
        18 * 60,
        ("USD/JPY", "EUR/JPY", "AUD/JPY", "USD/CNH"),
    ),
    (
        "Londres",
        LONDON,
        8 * 60,
        17 * 60,
        ("EUR/USD", "GBP/USD", "EUR/GBP", "GBP/JPY", "EUR/CHF", "USD/CHF"),
    ),
    (
        "Nueva York",
        NEW_YORK,
        8 * 60,
        17 * 60,
        ("EUR/USD", "USD/CAD", "USD/JPY", "GBP/USD", "USD/MXN"),
    ),
)

FOREX_MAJORS = (
    "EUR/USD",
    "USD/JPY",
    "GBP/USD",
    "USD/CHF",
    "AUD/USD",
    "USD/CAD",
    "NZD/USD",
)
FOREX_CROSSES = (
    "EUR/JPY",
    "GBP/JPY",
    "EUR/GBP",
    "EUR/CHF",
    "AUD/JPY",
    "EUR/AUD",
    "GBP/CHF",
)
FOREX_EXOTICS = ("USD/MXN", "USD/CNH", "USD/ZAR", "USD/TRY", "USD/SGD", "USD/BRL")
CRYPTO_PAIRS = (
    "BTC/USDT",
    "ETH/USDT",
    "SOL/USDT",
    "XRP/USDT",
    "BNB/USDT",
    "DOGE/USDT",
    "BTC/USD",
    "ETH/USD",
    "ETH/BTC",
    "LINK/USDT",
    "ADA/USDT",
    "AVAX/USDT",
)


def _minute_of_day(value: datetime) -> int:
    return value.hour * 60 + value.minute


def _in_window(
    cot_time: datetime,
    timezone_name: str,
    start_minute: int,
    end_minute: int,
    weekdays: set[int] | frozenset[int] = frozenset(range(5)),
) -> bool:
    """Check a local-market time window, handling overnight windows and DST."""
    local = cot_time.astimezone(ZoneInfo(timezone_name))
    minute = _minute_of_day(local)
    if start_minute < end_minute:
        return local.weekday() in weekdays and start_minute <= minute < end_minute

    # For overnight sessions, the after-midnight portion belongs to the prior
    # trading day's session.
    return (
        local.weekday() in weekdays and minute >= start_minute
    ) or (
        (local.weekday() - 1) % 7 in weekdays and minute < end_minute
    )


def _forex_is_open(cot_time: datetime) -> bool:
    """FX opens Sunday at 17:00 New York time and closes Friday at 17:00."""
    new_york = cot_time.astimezone(ZoneInfo(NEW_YORK))
    minute = _minute_of_day(new_york)
    if new_york.weekday() == 6:
        return minute >= 17 * 60
    if new_york.weekday() in (0, 1, 2, 3):
        return True
    if new_york.weekday() == 4:
        return minute < 17 * 60
    return False


def _cme_futures_are_open(cot_time: datetime) -> bool:
    """Approximate CME equity-futures hours in Chicago time, including the break."""
    chicago = cot_time.astimezone(ZoneInfo(CHICAGO))
    minute = _minute_of_day(chicago)
    if chicago.weekday() == 6:
        return minute >= 17 * 60
    if chicago.weekday() in (0, 1, 2, 3):
        return not 16 * 60 <= minute < 17 * 60
    if chicago.weekday() == 4:
        return minute < 16 * 60
    return False


def _format_symbols(symbols: tuple[str, ...] | list[str]) -> str:
    return ", ".join(symbols)


def _cash_market_status(
    cot_time: datetime,
    timezone_name: str,
    open_minute: int,
    close_minute: int,
    peak_windows: tuple[tuple[int, int], ...],
) -> str | None:
    local = cot_time.astimezone(ZoneInfo(timezone_name))
    minute = _minute_of_day(local)
    if local.weekday() >= 5 or not open_minute <= minute < close_minute:
        return None
    if any(start <= minute < end for start, end in peak_windows):
        return "abierto · ventana de mayor liquidez"
    return "abierto · fuera de la ventana pico"


def _append_forex(lines: list[str], cot_time: datetime) -> None:
    lines.append("FOREX")
    if not _forex_is_open(cot_time):
        lines.append(
            "  Mercado cerrado ahora; la semana FX abre domingo y cierra viernes "
            "(horarios basados en Nueva York y sujetos a DST)."
        )
        return

    active_sessions = []
    for name, timezone_name, start, end, symbols in FOREX_SESSIONS:
        if _in_window(cot_time, timezone_name, start, end):
            active_sessions.append(name)
            lines.append(f"  Sesión {name}: {_format_symbols(symbols)}")

    london_active = _in_window(cot_time, LONDON, 8 * 60, 17 * 60)
    new_york_active = _in_window(cot_time, NEW_YORK, 8 * 60, 17 * 60)
    if london_active and new_york_active:
        lines.append(
            "  Solape Londres–Nueva York (máxima liquidez): "
            "EUR/USD, GBP/USD, USD/JPY, USD/CAD"
        )
    if not active_sessions:
        lines.append("  Sin sesión principal activa en este momento.")

    lines.append(f"  Majors: {_format_symbols(FOREX_MAJORS)}")
    lines.append(f"  Cruces líquidos: {_format_symbols(FOREX_CROSSES)}")
    lines.append(f"  Exóticos: {_format_symbols(FOREX_EXOTICS)}")

    if _in_window(cot_time, "America/Bogota", 8 * 60, 13 * 60):
        lines.append(
            "  USD/COP (SET-FX spot): ventana local 08:00–13:00; "
            "mejor referencia 08:00–10:00."
        )
    else:
        lines.append(
            "  USD/COP fuera del horario SET-FX spot; CFDs/NDFs pueden tener "
            "spreads más amplios."
        )


def _append_equities_and_indices(lines: list[str], cot_time: datetime) -> None:
    lines.append("ACCIONES, ETF E ÍNDICES")
    new_york = cot_time.astimezone(ZoneInfo(NEW_YORK))
    ny_minute = _minute_of_day(new_york)
    if new_york.weekday() < 5:
        if 4 * 60 <= ny_minute < 9 * 60 + 30:
            phase = "premarket"
        elif 9 * 60 + 30 <= ny_minute < 16 * 60:
            phase = "sesión regular"
            if 9 * 60 + 30 <= ny_minute < 11 * 60 or 15 * 60 <= ny_minute < 16 * 60:
                phase += " · ventana de mayor liquidez"
            elif 12 * 60 <= ny_minute < 14 * 60:
                phase += " · normalmente más lenta"
        elif 16 * 60 <= ny_minute < 20 * 60:
            phase = "after-hours"
        else:
            phase = ""
        if phase:
            lines.append(
                f"  EE.UU. · {phase}: NVDA, TSLA, AAPL, MSFT, AMZN, META, "
                "GOOGL, AMD, AVGO, EC, CIB; ETF: SPY, QQQ, IWM, TLT, "
                "GLD, SLV, XLF, XLE, SMH"
            )
    if _in_window(
        cot_time,
        NEW_YORK,
        20 * 60,
        4 * 60,
        frozenset((6, 0, 1, 2, 3)),
    ):
        lines.append(
            "  Acciones EE.UU. · overnight (disponibilidad depende del broker): "
            "NVDA, TSLA, AAPL, MSFT, AMZN, META, GOOGL, AMD, AVGO"
        )

    if _cme_futures_are_open(cot_time):
        lines.append(
            "  Futuros CME de índices abiertos (pausa diaria 16:00–17:00 Chicago): "
            "ES/MES, NQ/MNQ, YM, RTY"
        )

    status = _cash_market_status(
        cot_time,
        NEW_YORK,
        9 * 60 + 30,
        16 * 60,
        ((9 * 60 + 30, 11 * 60 + 30), (15 * 60, 16 * 60)),
    )
    if status:
        lines.append(
            f"  Índices EE.UU. · {status}: ES/MES, SPX/SPY, NQ/MNQ, "
            "NDX/QQQ, YM, RTY/IWM"
        )

    status = _cash_market_status(
        cot_time,
        BERLIN,
        9 * 60,
        17 * 60 + 30,
        ((9 * 60, 11 * 60), (14 * 60 + 30, 17 * 60 + 30)),
    )
    if status:
        lines.append(f"  DAX / CAC 40 / Euro Stoxx 50 · {status}: FDAX, FESX")

    status = _cash_market_status(
        cot_time,
        LONDON,
        8 * 60,
        16 * 60 + 30,
        ((8 * 60, 10 * 60), (13 * 60 + 30, 16 * 60 + 30)),
    )
    if status:
        lines.append(f"  FTSE 100 · {status}: UK100")

    if (
        _in_window(cot_time, TOKYO, 9 * 60, 11 * 60 + 30)
        or _in_window(cot_time, TOKYO, 12 * 60 + 30, 15 * 60 + 30)
    ):
        peak = _in_window(cot_time, TOKYO, 9 * 60, 11 * 60)
        suffix = " · ventana de mayor liquidez" if peak else ""
        lines.append(f"  Nikkei 225 · sesión abierta{suffix}: JP225")

    if (
        _in_window(cot_time, HONG_KONG, 9 * 60 + 30, 12 * 60)
        or _in_window(cot_time, HONG_KONG, 13 * 60, 16 * 60)
    ):
        peak = _in_window(cot_time, HONG_KONG, 9 * 60 + 30, 11 * 60)
        suffix = " · ventana de mayor liquidez" if peak else ""
        lines.append(f"  Hang Seng · sesión abierta{suffix}: HK50")

    status = _cash_market_status(
        cot_time,
        "America/Bogota",
        9 * 60 + 30,
        16 * 60,
        (),
    )
    if status:
        lines.append(
            "  COLCAP / BVC · sesión abierta (liquidez relativamente baja): "
            "Ecopetrol, Bancolombia, ISA"
        )


def _append_commodities(lines: list[str], cot_time: datetime) -> None:
    lines.append("MATERIAS PRIMAS · ventanas de referencia")
    active = []
    if _in_window(cot_time, LONDON, 8 * 60, 10 * 60) or _in_window(
        cot_time, NEW_YORK, 8 * 60 + 20, 13 * 60 + 30
    ):
        active.append("Oro: XAU/USD, GC")
    if _in_window(cot_time, LONDON, 8 * 60, 10 * 60) or _in_window(
        cot_time, NEW_YORK, 8 * 60 + 25, 13 * 60 + 25
    ):
        active.append("Plata: XAG/USD, SI")
    if _in_window(cot_time, NEW_YORK, 8 * 60, 14 * 60 + 30):
        active.extend(("Petróleo WTI: CL", "Gas natural: NG"))
        if cot_time.astimezone(ZoneInfo(NEW_YORK)).weekday() == 2:
            active.append("Miércoles: inventario EIA de petróleo suele publicarse 10:30 ET")
        elif cot_time.astimezone(ZoneInfo(NEW_YORK)).weekday() == 3:
            active.append("Jueves: inventario EIA de gas natural suele publicarse 10:30 ET")
    if _in_window(cot_time, LONDON, 8 * 60, 19 * 60 + 30):
        active.append("Brent: UKOIL")
    if _in_window(cot_time, NEW_YORK, 8 * 60 + 10, 13 * 60):
        active.append("Cobre: HG")
    if _in_window(cot_time, CHICAGO, 8 * 60 + 30, 13 * 60 + 20):
        active.append("Maíz / soya / trigo: ZC, ZS, ZW")
    if _in_window(cot_time, NEW_YORK, 4 * 60 + 15, 13 * 60 + 30):
        active.append("Café (horario aproximado): KC")
    lines.extend(f"  {item}" for item in active)
    if not active:
        lines.append("  Fuera de las ventanas de mejor liquidez indicadas.")


def _append_bonds(lines: list[str], cot_time: datetime) -> None:
    lines.append("BONOS Y TASAS")
    if _in_window(cot_time, NEW_YORK, 7 * 60, 15 * 60):
        lines.append("  Treasuries EE.UU.: ZN, ZB, ZF (datos macro suelen moverlos)")
    if _in_window(cot_time, BERLIN, 9 * 60, 17 * 60):
        lines.append("  Bund alemán: FGBL")


def _append_crypto(lines: list[str], cot_time: datetime) -> None:
    lines.append("CRIPTOMONEDAS · mercado 24/7")
    if not _forex_is_open(cot_time):
        activity = "fin de semana: suele bajar la liquidez; CME está cerrado"
    elif 17 <= cot_time.hour < 19 or 0 <= cot_time.hour < 3:
        activity = "franja generalmente más lenta"
    elif 19 <= cot_time.hour < 23:
        activity = "segunda ventana de actividad (Asia)"
    elif _in_window(cot_time, LONDON, 8 * 60, 17 * 60) and _in_window(
        cot_time, NEW_YORK, 8 * 60, 17 * 60
    ):
        activity = "solape Londres–Nueva York: ventana de alta actividad"
    elif _in_window(cot_time, NEW_YORK, 9 * 60 + 30, 16 * 60):
        activity = "sesión regular de acciones de EE.UU."
    else:
        activity = "actividad variable durante el día"
    lines.append(f"  {activity}: {_format_symbols(CRYPTO_PAIRS)}")

    if cot_time.hour in (3, 11, 19):
        lines.append(
            "  Hora de funding de perpetuos alrededor de esta hora "
            "(03:00, 11:00 o 19:00 COT; confirma el horario del exchange)."
        )
    if _cme_futures_are_open(cot_time):
        lines.append("  Futuros CME BTC/ETH: sesión abierta.")


def format_market_recommendations(cot_time: datetime) -> str:
    """Format the user-provided market schedule for an aware datetime in any zone."""
    if cot_time.tzinfo is None:
        raise ValueError("cot_time debe incluir zona horaria.")
    cot_time = cot_time.astimezone(COT)
    lines = [
        "\nReferencia multi-mercado (horarios mostrados en Colombia, COT):",
        "Los horarios de EE.UU., Reino Unido, Europa y Australia se ajustan "
        "automáticamente por horario de verano.",
    ]

    _append_forex(lines, cot_time)
    _append_equities_and_indices(lines, cot_time)
    _append_commodities(lines, cot_time)
    _append_bonds(lines, cot_time)
    _append_crypto(lines, cot_time)

    if (cot_time.month == 12 and cot_time.day >= 24) or (
        cot_time.month == 1 and cot_time.day <= 2
    ):
        lines.append(
            "\nAviso estacional: entre el 24 de diciembre y el 2 de enero "
            "la liquidez suele reducirse; confirma cierres y horarios especiales."
        )
    lines.append(
        "Referencia informativa, no asesoría financiera. No se consultan "
        "festivos ni calendarios de noticias; los horarios de CFD dependen del broker."
    )
    return "\n".join(lines)
