"""Persistencia compartida de los usuarios suscritos al bot monitor."""

from __future__ import annotations

import json
import os
from pathlib import Path


DEFAULT_SUBSCRIBERS_PATH = Path(__file__).resolve().parent / "data" / "subscribers.json"


def subscribers_path() -> Path:
    configured = os.getenv("MONITOR_SUBSCRIBERS_FILE", "").strip()
    if not configured:
        return DEFAULT_SUBSCRIBERS_PATH
    path = Path(configured).expanduser()
    if not path.is_absolute():
        path = Path(__file__).resolve().parents[1] / path
    return path


class SubscriberStore:
    """Guarda IDs de chats en JSON con reemplazo atómico entre procesos."""

    def __init__(self, path: str | Path | None = None) -> None:
        self.path = Path(path) if path is not None else subscribers_path()

    def load(self) -> set[int]:
        try:
            payload = json.loads(self.path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return set()
        except (OSError, json.JSONDecodeError) as error:
            raise RuntimeError(
                f"no se pudo leer la lista de suscriptores {self.path}: {error}"
            ) from None

        chat_ids = payload.get("chat_ids") if isinstance(payload, dict) else None
        if not isinstance(chat_ids, list) or any(
            isinstance(chat_id, bool) or not isinstance(chat_id, int)
            for chat_id in chat_ids
        ):
            raise RuntimeError(f"formato inválido en {self.path}")
        return set(chat_ids)

    def save(self, chat_ids: set[int]) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        temporary_path = self.path.with_name(f".{self.path.name}.tmp")
        try:
            temporary_path.write_text(
                json.dumps({"chat_ids": sorted(chat_ids)}, indent=2) + "\n",
                encoding="utf-8",
            )
            temporary_path.chmod(0o600)
            temporary_path.replace(self.path)
        except OSError as error:
            try:
                temporary_path.unlink(missing_ok=True)
            except OSError:
                pass
            raise RuntimeError(
                f"no se pudo guardar la lista de suscriptores {self.path}: {error}"
            ) from None
