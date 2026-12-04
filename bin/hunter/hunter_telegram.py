"""Cliente mínimo para enviar imágenes mediante Telegram Bot API."""

from __future__ import annotations

import json
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen
from uuid import uuid4


DEFAULT_TELEGRAM_API_URL = "https://api.telegram.org"


def send_photo(
    token: str,
    chat_id: str,
    photo: bytes,
    caption: str,
    *,
    api_url: str = DEFAULT_TELEGRAM_API_URL,
    timeout: float = 30,
) -> None:
    """Envía un PNG a un chat usando el endpoint ``sendPhoto`` de Telegram."""
    token = token.strip()
    chat_id = chat_id.strip()
    if not token:
        raise RuntimeError("falta el token del bot de Telegram")
    if not chat_id:
        raise RuntimeError("falta el destinatario de Telegram")

    boundary = f"----hunter-{uuid4().hex}"
    fields = {
        "chat_id": chat_id,
        "caption": caption[:1024],
    }
    parts = []
    for name, value in fields.items():
        parts.extend(
            (
                f"--{boundary}\r\n".encode(),
                (
                    f'Content-Disposition: form-data; name="{name}"\r\n\r\n'
                ).encode(),
                value.encode("utf-8"),
                b"\r\n",
            )
        )
    parts.extend(
        (
            f"--{boundary}\r\n".encode(),
            b'Content-Disposition: form-data; name="photo"; filename="squeeze.png"\r\n',
            b"Content-Type: image/png\r\n\r\n",
            photo,
            b"\r\n",
            f"--{boundary}--\r\n".encode(),
        )
    )
    request = Request(
        f"{api_url.rstrip('/')}/bot{token}/sendPhoto",
        data=b"".join(parts),
        headers={"Content-Type": f"multipart/form-data; boundary={boundary}"},
        method="POST",
    )
    try:
        with urlopen(request, timeout=timeout) as response:
            payload = json.loads(response.read().decode("utf-8"))
    except HTTPError as error:
        description = _telegram_description(error.read())
        detail = f": {description}" if description else ""
        raise RuntimeError(f"Telegram respondió HTTP {error.code}{detail}") from None
    except URLError as error:
        raise RuntimeError(f"no se pudo conectar con Telegram: {error.reason}") from None
    except TimeoutError:
        raise RuntimeError(f"timeout esperando a Telegram tras {timeout:g} s") from None
    except (json.JSONDecodeError, UnicodeDecodeError) as error:
        raise RuntimeError(f"respuesta inválida de Telegram: {error}") from None

    if not isinstance(payload, dict) or payload.get("ok") is not True:
        description = (
            payload.get("description", "Telegram rechazó la petición")
            if isinstance(payload, dict)
            else "respuesta JSON no válida"
        )
        raise RuntimeError(str(description))


def _telegram_description(body: bytes) -> str:
    try:
        payload = json.loads(body.decode("utf-8"))
    except (json.JSONDecodeError, UnicodeDecodeError):
        return ""
    if isinstance(payload, dict):
        return str(payload.get("description", ""))
    return ""
