"""Bot de Telegram y consulta asíncrona de endpoints JSON de salud."""

from __future__ import annotations

import asyncio
import ipaddress
import json
import logging
import os
import sqlite3
from dataclasses import dataclass
from http import HTTPStatus
from pathlib import Path
from typing import Any
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

from .config import MonitorConfig, load_config
from .subscribers import SubscriberStore

logger = logging.getLogger(__name__)
PUBLIC_IP_URL = "https://api.ipify.org"


def _utf16_length(text: str) -> int:
    """Telegram limita el texto por unidades UTF-16, no por bytes UTF-8."""
    return len(text.encode("utf-16-le")) // 2


def _truncate_utf16(text: str, max_units: int) -> str:
    units = 0
    for index, character in enumerate(text):
        units += 2 if ord(character) > 0xFFFF else 1
        if units > max_units:
            return text[:index]
    return text


def _count_label(count: int, singular: str, plural: str) -> str:
    return f"{count} {singular if count == 1 else plural}"


def _json_entry_lines(label: str, value: Any, prefix: str, is_last: bool) -> list[str]:
    connector = "└─ " if is_last else "├─ "
    branch = prefix + connector

    if isinstance(value, dict):
        if not value:
            return [f"{branch}{label} · objeto vacío {{}}"]
        count = _count_label(len(value), "campo", "campos")
        lines = [f"{branch}{label} · objeto ({count})"]
        child_prefix = prefix + ("   " if is_last else "│  ")
        items = list(value.items())
        for index, (key, child) in enumerate(items):
            lines.extend(
                _json_entry_lines(
                    json.dumps(str(key), ensure_ascii=False),
                    child,
                    child_prefix,
                    index == len(items) - 1,
                )
            )
        return lines

    if isinstance(value, list):
        if not value:
            return [f"{branch}{label} · lista vacía []"]
        count = _count_label(len(value), "elemento", "elementos")
        lines = [f"{branch}{label} · lista ({count})"]
        child_prefix = prefix + ("   " if is_last else "│  ")
        for index, child in enumerate(value):
            lines.extend(
                _json_entry_lines(
                    f"[{index}]",
                    child,
                    child_prefix,
                    index == len(value) - 1,
                )
            )
        return lines

    scalar = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    return [f"{branch}{label}: {scalar}"]


def render_json_tree(payload: Any) -> str:
    """Representa recursivamente todos los campos de un valor JSON."""
    if isinstance(payload, dict):
        count = _count_label(len(payload), "campo", "campos")
        lines = [f"📦 Respuesta JSON · objeto ({count})"]
        items = list(payload.items())
        for index, (key, value) in enumerate(items):
            lines.extend(
                _json_entry_lines(
                    json.dumps(str(key), ensure_ascii=False),
                    value,
                    "",
                    index == len(items) - 1,
                )
            )
        return "\n".join(lines)

    if isinstance(payload, list):
        count = _count_label(len(payload), "elemento", "elementos")
        lines = [f"📦 Respuesta JSON · lista ({count})"]
        for index, value in enumerate(payload):
            lines.extend(
                _json_entry_lines(
                    f"[{index}]",
                    value,
                    "",
                    index == len(payload) - 1,
                )
            )
        return "\n".join(lines)

    return "\n".join(
        [
            "📦 Respuesta JSON · valor",
            *_json_entry_lines("valor", payload, "", True),
        ]
    )


@dataclass(frozen=True)
class CheckResult:
    status_code: int | None
    payload: Any = None
    raw_body: str | None = None
    error: str | None = None
    response_truncated: bool = False


def fetch_endpoint(
    url: str, timeout_seconds: float, max_response_bytes: int
) -> CheckResult:
    """Hace GET al endpoint y lee JSON sin depender de su esquema."""
    request = Request(
        url,
        headers={
            "Accept": "application/json",
            "User-Agent": "live-monitor/1.0",
        },
        method="GET",
    )
    try:
        with urlopen(request, timeout=timeout_seconds) as response:
            status_code = response.getcode()
            body = response.read(max_response_bytes + 1)
    except HTTPError as exc:
        status_code = exc.code
        try:
            body = exc.read(max_response_bytes + 1)
        except OSError:
            body = b""
        finally:
            exc.close()
    except (OSError, URLError, TimeoutError, ValueError) as exc:
        reason = getattr(exc, "reason", None)
        return CheckResult(
            status_code=None,
            error=str(reason or exc)[:300],
        )

    truncated = len(body) > max_response_bytes
    body = body[:max_response_bytes]
    text = body.decode("utf-8", errors="replace")
    try:
        payload = json.loads(text)
    except (json.JSONDecodeError, TypeError):
        return CheckResult(
            status_code=status_code,
            raw_body=text,
            response_truncated=truncated,
        )
    return CheckResult(
        status_code=status_code,
        payload=payload,
        response_truncated=truncated,
    )


def fetch_public_ip(timeout_seconds: float) -> str:
    """Consulta y valida la IP pública de salida del servidor."""
    request = Request(
        PUBLIC_IP_URL,
        headers={
            "Accept": "text/plain",
            "User-Agent": "live-monitor/1.0",
        },
    )
    try:
        with urlopen(request, timeout=timeout_seconds) as response:
            status_code = response.getcode()
            body = response.read(129)
    except (HTTPError, OSError, URLError, TimeoutError, ValueError) as exc:
        status_code = getattr(exc, "code", None)
        if status_code is not None:
            detail = f"HTTP {status_code}"
        else:
            reason = getattr(exc, "reason", None)
            detail = str(reason or exc)[:200]
        raise RuntimeError(f"No se pudo consultar api.ipify.org: {detail}") from None

    if status_code != 200:
        raise RuntimeError(f"api.ipify.org respondió HTTP {status_code}")
    if len(body) > 128:
        raise RuntimeError("api.ipify.org devolvió una respuesta no válida")
    try:
        return str(ipaddress.ip_address(body.decode("ascii").strip()))
    except ValueError:
        raise RuntimeError("api.ipify.org no devolvió una dirección IP válida") from None


def format_result(service: str, url: str, result: CheckResult) -> str:
    """Crea una cabecera estable y un árbol con todos los datos de respuesta."""
    if result.status_code is None:
        lines = [
            f"❌ Monitor · {service} · sin respuesta HTTP",
            f"Endpoint: {url}",
            f"Error: {result.error or 'error de conexión'}",
        ]
    else:
        try:
            reason = HTTPStatus(result.status_code).phrase
        except ValueError:
            reason = "HTTP"
        icon = "✅" if 200 <= result.status_code < 300 else "❌"
        lines = [
            f"{icon} Monitor · {service}",
            f"HTTP: {result.status_code} {reason}",
            f"Endpoint: {url}",
        ]
        if result.raw_body is not None:
            lines.extend(["Respuesta:", result.raw_body or "(cuerpo vacío)"])
        else:
            lines.append(render_json_tree(result.payload))

    if result.response_truncated:
        lines.append("… respuesta recortada por superar el límite configurado")

    return "\n".join(lines)


class SignalDBMonitor:
    """Lee en solo lectura las nuevas filas de ``signals``."""

    def __init__(self, path: Path):
        self.path = path
        self.last_seen_id: int | None = None

    def read_new_signals(self) -> list[dict[str, Any]]:
        if not self.path.is_file():
            return []

        database_uri = f"{self.path.resolve().as_uri()}?mode=ro"
        with sqlite3.connect(database_uri, uri=True, timeout=1) as connection:
            exists = connection.execute(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'signals'"
            ).fetchone()
            if exists is None:
                return []

            max_id = connection.execute("SELECT MAX(id) FROM signals").fetchone()[0]
            current_max_id = int(max_id or 0)
            if self.last_seen_id is None or current_max_id < self.last_seen_id:
                # No reenviar el historial al iniciar ni tras recrear la base.
                self.last_seen_id = current_max_id
                return []

            cursor = connection.execute(
                """
                SELECT *
                FROM signals
                WHERE id > ?
                ORDER BY id
                """,
                (self.last_seen_id,),
            )
            names = [column[0] for column in cursor.description]
            rows = [dict(zip(names, row)) for row in cursor.fetchall()]
            if rows:
                self.last_seen_id = int(rows[-1]["id"])
            return rows


def read_latest_signal(path: Path) -> dict[str, Any] | None:
    """Devuelve la última fila de ``signals`` sin abrir la base para escritura."""
    if not path.is_file():
        return None

    database_uri = f"{path.resolve().as_uri()}?mode=ro"
    with sqlite3.connect(database_uri, uri=True, timeout=1) as connection:
        exists = connection.execute(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'signals'"
        ).fetchone()
        if exists is None:
            return None
        cursor = connection.execute(
            """
            SELECT *
            FROM signals
            ORDER BY id DESC
            LIMIT 1
            """
        )
        row = cursor.fetchone()
        if row is None:
            return None
        return _normalize_signal_attributes(
            dict(zip((column[0] for column in cursor.description), row))
        )


def _normalize_signal_attributes(signal: dict[str, Any]) -> dict[str, Any]:
    """Hace representables los valores SQLite y expande columnas JSON conocidas."""
    normalized: dict[str, Any] = {}
    for name, value in signal.items():
        if isinstance(value, bytes):
            value = value.decode("utf-8", errors="replace")
        if isinstance(value, str) and value.lstrip().startswith(("{", "[")):
            try:
                value = json.loads(value)
            except json.JSONDecodeError:
                pass
        normalized[str(name)] = value
    return normalized


def format_signal_notification(signal: dict[str, Any]) -> str:
    """Representa todos los atributos de una señal, sin asumir su estructura."""
    attributes = _normalize_signal_attributes(signal)
    return "\n".join(
        ["🔔 Nuevo evento · signal.db", render_json_tree(attributes)]
    )


def format_latest_signal(signal: dict[str, Any]) -> str:
    """Presenta todos los campos de la última señal con un árbol JSON legible."""
    attributes = _normalize_signal_attributes(signal)
    return "\n".join(
        ["🔔 Último evento · signal.db", render_json_tree(attributes)]
    )


async def watch_signal_changes(
    bot: Any,
    config: MonitorConfig,
    subscribers: set[int],
    stop_event: asyncio.Event,
) -> None:
    """Sondea signal.db y notifica filas nuevas a los usuarios suscritos."""
    monitor = SignalDBMonitor(config.signal_db)
    while not stop_event.is_set():
        try:
            new_signals = await asyncio.to_thread(monitor.read_new_signals)
        except (OSError, sqlite3.Error):
            logger.exception("No se pudo leer signal.db en %s", config.signal_db)
            new_signals = []

        for signal in new_signals:
            notification = format_signal_notification(signal)
            for user_id in tuple(subscribers):
                try:
                    for page in paginate_message(
                        notification, config.max_message_chars
                    ):
                        await bot.send_message(chat_id=user_id, text=page)
                except Exception:
                    logger.exception(
                        "No se pudo enviar una señal nueva al usuario %s", user_id
                    )

        try:
            await asyncio.wait_for(
                stop_event.wait(), timeout=config.signal_poll_interval_seconds
            )
        except asyncio.TimeoutError:
            pass


def _split_text(text: str, max_units: int) -> list[str]:
    """Divide texto sin perder caracteres y respetando el límite UTF-16."""
    if not text:
        return [""]

    chunks: list[str] = []
    current = ""
    for line in text.splitlines(keepends=True):
        remainder = line
        while remainder:
            available = max_units - _utf16_length(current)
            if _utf16_length(remainder) <= available:
                current += remainder
                remainder = ""
            elif current:
                chunks.append(current)
                current = ""
            else:
                part = _truncate_utf16(remainder, max_units)
                chunks.append(part)
                remainder = remainder[len(part) :]
    if current:
        chunks.append(current)
    return chunks


def paginate_message(text: str, max_chars: int = 3900) -> list[str]:
    """Parte una respuesta larga en mensajes Telegram sin descartar contenido."""
    if max_chars < 64:
        raise ValueError("max_chars debe ser al menos 64")
    body_chunks = _split_text(text, max_chars - 32)
    total = len(body_chunks)
    return [
        f"📄 {index}/{total}\n{chunk}"
        for index, chunk in enumerate(body_chunks, start=1)
    ]


def create_dispatcher(
    config: MonitorConfig,
    subscribers: set[int] | None = None,
    persist_subscribers=None,
):
    """Crea handlers de aiogram; el módulo puede probarse sin importar aiogram."""
    from aiogram import Dispatcher, F, Router
    from aiogram.filters import Command
    from aiogram.filters.command import CommandObject
    from aiogram.types import BufferedInputFile, Message

    router = Router(name="live-monitor")
    signal_subscribers = subscribers if subscribers is not None else set()

    def persist_signal_subscribers() -> bool:
        if persist_subscribers is None:
            return True
        try:
            persist_subscribers(signal_subscribers)
        except Exception:
            logger.exception("No se pudo persistir la lista de suscriptores")
            return False
        return True

    @router.message(Command("start", "help"))
    async def show_help(message: Message) -> None:
        services = ", ".join(sorted(config.services))
        await message.answer(
            "Monitor de salud de servicios live. No requiere autenticación.\n"
            f"Comando: /status <servicio>\n"
            f"Servicios: {services}\n"
            "También puedes usar /status all, /status ip, /subscribe o /subscribo, "
            "/unsubscribe y /subscribe-test."
        )

    @router.message(Command("logout"))
    async def logout(message: Message) -> None:
        user = message.from_user
        if user is not None:
            was_subscribed = user.id in signal_subscribers
            signal_subscribers.discard(user.id)
            if was_subscribed and not persist_signal_subscribers():
                signal_subscribers.add(user.id)
        await message.answer("Se cerró la suscripción a avisos y gráficos.")

    @router.message(Command("subscribe", "subscribo"))
    async def subscribe_to_signals(message: Message) -> None:
        logger.info("/subscribe recibido")
        if message.chat.type != "private":
            await message.answer("Usa /subscribe en un chat privado con el bot.")
            return
        user = message.from_user
        if user is None:
            await message.answer("No se pudo identificar tu usuario de Telegram.")
            return
        was_subscribed = user.id in signal_subscribers
        signal_subscribers.add(user.id)
        if not persist_signal_subscribers():
            if not was_subscribed:
                signal_subscribers.discard(user.id)
            await message.answer("No se pudo guardar la suscripción. Inténtalo otra vez.")
            return
        await message.answer(
            "Suscripción activada. Recibirás los avisos del monitor y los gráficos "
            "de Hunter en modo normal."
        )
        try:
            try:
                from ..visualize_squeeze import make_example_chart_image
            except ImportError:
                from visualize_squeeze import make_example_chart_image

            image = await asyncio.to_thread(make_example_chart_image)
            await message.answer_photo(
                photo=BufferedInputFile(image, filename="hunter-ejemplo.png"),
                caption=(
                    "Ejemplo del gráfico que recibirás. Usa velas OHLCV sintéticas "
                    "y muestra una señal de prueba; no son datos ni una señal real. "
                    "El área azul y las líneas INICIO/FIN marcan el tramo evaluado."
                ),
            )
        except Exception:
            logger.exception("No se pudo enviar el gráfico de ejemplo de Hunter")
            await message.answer(
                "La suscripción quedó activa, pero no se pudo enviar la imagen "
                "de ejemplo."
            )

    @router.message(Command("unsubscribe"))
    async def unsubscribe_from_signals(message: Message) -> None:
        logger.info("/unsubscribe recibido")
        if message.chat.type != "private":
            await message.answer("Usa /unsubscribe en un chat privado con el bot.")
            return
        user = message.from_user
        if user is None:
            await message.answer("No se pudo identificar tu usuario de Telegram.")
            return
        if user.id not in signal_subscribers:
            await message.answer("No tienes una suscripción activa.")
            return

        signal_subscribers.remove(user.id)
        if not persist_signal_subscribers():
            signal_subscribers.add(user.id)
            await message.answer("No se pudo guardar la baja. Inténtalo otra vez.")
            return
        await message.answer(
            "Suscripción desactivada. Ya no recibirás avisos ni gráficos de Hunter."
        )

    @router.message(
        F.text.regexp(r"^/subscribe-test(?:@[A-Za-z0-9_]+)?(?:\s|$)")
    )
    async def show_latest_signal(message: Message) -> None:
        if message.chat.type != "private":
            await message.answer("Por seguridad, usa el monitor en un chat privado.")
            return
        await message.answer("⏳ Esperando 5 segundos antes de consultar signal.db…")
        await asyncio.sleep(5)
        try:
            latest_signal = await asyncio.to_thread(
                read_latest_signal, config.signal_db
            )
        except (OSError, sqlite3.Error):
            logger.exception("No se pudo leer la última señal de %s", config.signal_db)
            await message.answer("No se pudo leer signal.db. Revisa los logs del monitor.")
            return
        if latest_signal is None:
            await message.answer("Todavía no hay señales en signal.db.")
            return
        for page in paginate_message(
            format_latest_signal(latest_signal), config.max_message_chars
        ):
            await message.answer(page)

    @router.message(Command("status"))
    async def show_status(message: Message, command: CommandObject) -> None:
        if message.chat.type != "private":
            await message.answer("Por seguridad, usa el monitor en un chat privado.")
            return
        service_name = (command.args or "").strip().lower()
        if not service_name:
            await message.answer(
                "Indica un servicio. Uso: /status <servicio>\n"
                f"Servicios: {', '.join(sorted(config.services))}\n"
                "También puedes usar /status ip."
            )
            return

        if service_name == "ip":
            try:
                public_ip = await asyncio.to_thread(
                    fetch_public_ip, config.request_timeout_seconds
                )
            except RuntimeError as exc:
                logger.warning("No se pudo consultar la IP pública: %s", exc)
                await message.answer(f"❌ {exc}")
                return
            await message.answer(f"🌐 IP pública de salida del VPS: {public_ip}")
            return

        if service_name == "all":
            selected = list(config.services.values())
        else:
            service = config.services.get(service_name)
            if service is None:
                await message.answer(
                    f"Servicio desconocido: {service_name}\n"
                    f"Disponibles: {', '.join(sorted(config.services))}"
                )
                return
            selected = [service]

        results = await asyncio.gather(
            *(
                asyncio.to_thread(
                    fetch_endpoint,
                    service.url,
                    config.request_timeout_seconds,
                    config.max_response_bytes,
                )
                for service in selected
            ),
            return_exceptions=True,
        )
        for service, result in zip(selected, results):
            if isinstance(result, BaseException):
                logger.exception(
                    "Falló la consulta de salud para %s",
                    service.name,
                    exc_info=result,
                )
                result = CheckResult(
                    status_code=None,
                    error="error inesperado al consultar el endpoint",
                )
            formatted = format_result(service.name, service.url, result)
            for page in paginate_message(formatted, config.max_message_chars):
                await message.answer(page)

    dispatcher = Dispatcher()
    dispatcher.include_router(router)
    return dispatcher


async def run() -> None:
    from aiogram import Bot
    from aiogram.exceptions import TelegramConflictError, TelegramUnauthorizedError

    config = load_config()
    bot = Bot(token=config.token)
    subscriber_store = SubscriberStore()
    try:
        subscribers = subscriber_store.load()
    except RuntimeError as error:
        logger.error("%s", error)
        await bot.session.close()
        raise SystemExit(1) from None
    logger.info(
        "Suscriptores restaurados: %d desde %s",
        len(subscribers),
        subscriber_store.path,
    )

    def persist_subscribers(chat_ids: set[int]) -> None:
        subscriber_store.save(chat_ids)
        logger.info(
            "Suscriptores guardados: %d en %s",
            len(chat_ids),
            subscriber_store.path,
        )

    dispatcher = create_dispatcher(config, subscribers, persist_subscribers)
    stop_signal_monitor = asyncio.Event()
    signal_monitor_task: asyncio.Task | None = None
    hunter_scan_task: asyncio.Task | None = None
    try:
        # Verifica las credenciales antes de iniciar el polling para poder dar
        # una instrucción útil si Telegram rechaza el token configurado.
        bot_info = await bot.get_me()
        logger.info(
            "Bot Telegram conectado%s",
            f" (@{bot_info.username})" if bot_info.username else "",
        )
        signal_monitor_task = asyncio.create_task(
            watch_signal_changes(bot, config, subscribers, stop_signal_monitor)
        )
        if os.getenv("HUNTER_MODE", "test").strip().lower() == "normal":
            try:
                from ..visualize_squeeze import run_telegram_scanner
            except ImportError:
                from visualize_squeeze import run_telegram_scanner

            async def run_scanner() -> None:
                try:
                    await run_telegram_scanner(
                        bot,
                        subscribers,
                        stop_signal_monitor,
                    )
                except asyncio.CancelledError:
                    raise
                except Exception:
                    logger.exception("El escáner de Hunter terminó con un error")

            hunter_scan_task = asyncio.create_task(
                run_scanner()
            )
            logger.info("Escáner de imágenes integrado en el bot")
        await dispatcher.start_polling(
            bot,
            polling_timeout=config.polling_timeout_seconds,
            allowed_updates=dispatcher.resolve_used_update_types(),
        )
    except TelegramUnauthorizedError:
        logger.error(
            "Telegram rechazó el token. Revisa MONITOR_TELEGRAM_BOT_TOKEN "
            "en el archivo .env correspondiente al valor de APP_ENV."
        )
        raise SystemExit(1) from None
    except TelegramConflictError:
        logger.error(
            "Otro proceso ya está consultando Telegram con este token. "
            "Deja un solo proceso de polling activo."
        )
        raise SystemExit(1) from None
    finally:
        stop_signal_monitor.set()
        for task in (signal_monitor_task, hunter_scan_task):
            if task is None:
                continue
            task.cancel()
            try:
                await task
            except asyncio.CancelledError:
                pass
        await bot.session.close()
