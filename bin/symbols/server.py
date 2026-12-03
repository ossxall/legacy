#!/usr/bin/env python3
"""API HTTP de solo lectura para consultar los símbolos guardados en SQLite."""

from __future__ import annotations

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import logging
import os
from pathlib import Path
import sqlite3
import sys
from urllib.parse import parse_qs, unquote, urlsplit

from service import SYMBOL_SOURCES, SymbolStore, load_dotenv


DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 8790
SOURCES = SYMBOL_SOURCES
logger = logging.getLogger("symbols.http")


def valid_port(value: str) -> int:
    try:
        port = int(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("el puerto debe ser un entero") from error
    if not 1 <= port <= 65_535:
        raise argparse.ArgumentTypeError("el puerto debe estar entre 1 y 65535")
    return port


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    default_db = Path(__file__).resolve().parent / "data" / "symbols.db"
    parser = argparse.ArgumentParser(
        description="Sirve por HTTP los símbolos almacenados en SQLite."
    )
    parser.add_argument(
        "--host",
        default=os.getenv("SYMBOLS_HTTP_HOST", DEFAULT_HOST),
        help=f"dirección de escucha (default: {DEFAULT_HOST})",
    )
    parser.add_argument(
        "--port",
        type=valid_port,
        default=os.getenv("SYMBOLS_HTTP_PORT", str(DEFAULT_PORT)),
        help=f"puerto HTTP (default: {DEFAULT_PORT})",
    )
    parser.add_argument(
        "--db",
        type=Path,
        default=os.getenv("SYMBOLS_DB_PATH", str(default_db)),
        help=f"ruta SQLite (default: {default_db})",
    )
    args = parser.parse_args(argv)
    if not args.host.strip():
        parser.error("--host no puede estar vacío")
    return args


def make_handler(store: SymbolStore) -> type[BaseHTTPRequestHandler]:
    class SymbolsRequestHandler(BaseHTTPRequestHandler):
        server_version = "SymbolsHTTP/1.0"

        def _send_json(self, status: int, payload: object) -> None:
            body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def _get_source(self, source: str, include_source_data: bool = False) -> None:
            if source not in SOURCES:
                self._send_json(
                    400,
                    {
                        "error": "fuente no válida",
                        "allowed_sources": list(SOURCES),
                    },
                )
                return
            try:
                snapshot = store.get_snapshot(source, include_source_data=include_source_data)
            except sqlite3.Error:
                logger.exception("Error leyendo símbolos de SQLite")
                self._send_json(500, {"error": "no se pudieron leer los símbolos"})
                return
            self._send_json(200, snapshot)

        def do_GET(self) -> None:
            parsed_url = urlsplit(self.path)
            path = unquote(parsed_url.path).rstrip("/") or "/"
            query = parse_qs(parsed_url.query, keep_blank_values=True)

            if path in ("/health", "/healthz"):
                self._send_json(200, {"status": "ok"})
                return

            if path == "/readyz":
                try:
                    store.check_ready()
                except sqlite3.Error:
                    logger.exception("SQLite no está disponible")
                    self._send_json(503, {"status": "not_ready"})
                    return
                self._send_json(200, {"status": "ready"})
                return

            if path == "/symbols":
                if set(query) - {"source", "include_source_data"}:
                    self._send_json(400, {"error": "parámetro de consulta no válido"})
                    return
                requested_sources = query.get("source", [])
                if len(requested_sources) > 1:
                    self._send_json(400, {"error": "indica una sola fuente"})
                    return
                include_source_data_values = query.get("include_source_data", [])
                if len(include_source_data_values) > 1 or (
                    include_source_data_values
                    and include_source_data_values[0].lower() not in ("true", "false")
                ):
                    self._send_json(
                        400,
                        {"error": "include_source_data debe ser true o false"},
                    )
                    return
                include_source_data = (
                    bool(include_source_data_values)
                    and include_source_data_values[0].lower() == "true"
                )
                if requested_sources:
                    self._get_source(
                        requested_sources[0],
                        include_source_data=include_source_data,
                    )
                    return
                try:
                    snapshots = {
                        source: store.get_snapshot(
                            source,
                            include_source_data=include_source_data,
                        )
                        for source in SOURCES
                    }
                except sqlite3.Error:
                    logger.exception("Error leyendo símbolos de SQLite")
                    self._send_json(500, {"error": "no se pudieron leer los símbolos"})
                    return
                self._send_json(200, snapshots)
                return

            if path.startswith("/symbols/"):
                if query:
                    self._send_json(
                        400,
                        {"error": "no combines la fuente de la ruta con parámetros"},
                    )
                    return
                self._get_source(path.removeprefix("/symbols/"))
                return

            self._send_json(404, {"error": "endpoint no encontrado"})

        def log_message(self, format_string: str, *args: object) -> None:
            logger.info("%s - %s", self.address_string(), format_string % args)

    return SymbolsRequestHandler


def main(argv: list[str] | None = None) -> int:
    load_dotenv()
    args = parse_args(argv)
    logging.basicConfig(
        level=getattr(logging, os.getenv("LOG_LEVEL", "INFO").upper(), logging.INFO),
        format="%(asctime)s %(levelname)s %(message)s",
        stream=sys.stderr,
    )

    try:
        store = SymbolStore(args.db.expanduser())
        http_server = ThreadingHTTPServer(
            (args.host, args.port),
            make_handler(store),
        )
    except (OSError, sqlite3.Error) as error:
        logger.error("No se pudo iniciar el servidor HTTP: %s", error)
        return 1

    logger.info(
        "Servidor de símbolos escuchando en http://%s:%d",
        args.host,
        args.port,
    )
    try:
        http_server.serve_forever()
    except KeyboardInterrupt:
        logger.info("Servidor HTTP detenido")
    finally:
        http_server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
