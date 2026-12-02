"""Utilidades compartidas por los recolectores de datos 3D."""

import math
import time
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime

DB_RETENTION_MS = 50 * 60 * 60 * 1000
DB_PRUNE_BATCH_SIZE = 10_000
DB_PRUNE_MAX_BATCHES = 5
DB_PRUNE_ACTIVE_INTERVAL = 60
DB_PRUNE_IDLE_INTERVAL = 60 * 60


def retry_after_seconds(value, default=60.0, now=None):
    """Interpreta Retry-After en segundos o como fecha HTTP."""
    try:
        seconds = float(value)
        if math.isfinite(seconds) and seconds >= 0:
            return max(1.0, seconds)
    except (TypeError, ValueError, OverflowError):
        pass

    try:
        retry_at = parsedate_to_datetime(str(value))
        if retry_at.tzinfo is None:
            retry_at = retry_at.replace(tzinfo=timezone.utc)
        current = now or datetime.now(timezone.utc)
        if current.tzinfo is None:
            current = current.replace(tzinfo=timezone.utc)
        seconds = (retry_at - current).total_seconds()
        if math.isfinite(seconds):
            return max(1.0, seconds)
    except (TypeError, ValueError, OverflowError):
        pass

    return default


def wait_for_retry(value, default=60.0):
    """Espera el tiempo solicitado sin que una espera larga desborde sleep()."""
    deadline = time.monotonic() + retry_after_seconds(value, default)
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return
        time.sleep(min(remaining, 60.0))


def prune_old_ticks(
    db,
    cutoff_ms,
    batch_size=DB_PRUNE_BATCH_SIZE,
    max_batches=DB_PRUNE_MAX_BATCHES,
):
    """Borra un número acotado de ticks antiguos para limitar bloqueos/WAL."""
    total_deleted = 0
    for _ in range(max_batches):
        with db:
            cursor = db.execute(
                """
                DELETE FROM ticks
                WHERE a IN (
                    SELECT a FROM ticks
                    WHERE T < ?
                    ORDER BY T
                    LIMIT ?
                )
                """,
                (cutoff_ms, batch_size),
            )
        deleted = cursor.rowcount
        if deleted <= 0:
            break
        total_deleted += deleted
        if deleted < batch_size:
            break
    return total_deleted
