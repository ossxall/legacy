"""Carga de configuración de los perfiles directos dev/prod de Hunter."""

from __future__ import annotations

import os
from pathlib import Path


def load_direct_profile(root: Path, service: str) -> None:
    """Carga ``.env.dev`` o ``.env.prod`` sin sustituir el entorno exportado."""
    profile = os.getenv("APP_ENV", "dev").strip().lower()
    if profile not in {"dev", "prod"}:
        raise ValueError(f"APP_ENV no válido para {service}: {profile!r}")

    env_path = root / f".env.{profile}"
    try:
        lines = env_path.read_text(encoding="utf-8").splitlines()
    except FileNotFoundError:
        return
    except OSError as error:
        raise RuntimeError(f"No se pudo leer {env_path}: {error}") from None

    for raw_line in lines:
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("export "):
            line = line[7:].lstrip()
        name, separator, value = line.partition("=")
        name = name.strip()
        if not separator or not name:
            continue
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in ("'", '"'):
            value = value[1:-1]
        else:
            value = value.split(" #", 1)[0].strip()
        os.environ.setdefault(name, value)


def validate_prod_environment(service: str) -> None:
    """Valida que producción tenga el token requerido, sin pedir contraseña."""
    if os.getenv("APP_ENV", "dev").strip().lower() != "prod":
        return
    if not (
        os.getenv("MONITOR_TELEGRAM_BOT_TOKEN", "").strip()
        or os.getenv("HUNTER_TELEGRAM_BOT_TOKEN", "").strip()
    ):
        raise ValueError(
            f"Falta el token de Telegram para {service}; configura "
            "MONITOR_TELEGRAM_BOT_TOKEN."
        )
