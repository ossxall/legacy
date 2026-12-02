#!/usr/bin/env python3
"""Inicia juntos volume_profile.py y absorption_3d.py."""

import argparse
import subprocess
import sys
import time
from pathlib import Path


DIRECTORY = Path(__file__).resolve().parent


def main():
    parser = argparse.ArgumentParser(
        description="Levanta los dashboards de volume profile y absorción."
    )
    parser.add_argument("--symbol", default="BTCUSDT", help="símbolo de Binance")
    parser.add_argument(
        "--volume-port", type=int, default=8050, help="puerto de volume profile"
    )
    parser.add_argument(
        "--absorption-port", type=int, default=8051, help="puerto de absorción"
    )
    args = parser.parse_args()

    if args.volume_port == args.absorption_port:
        parser.error("los puertos de ambos dashboards deben ser distintos")

    commands = [
        (
            "Volume profile",
            DIRECTORY / "volume_profile.py",
            args.volume_port,
        ),
        (
            "Absorción 3D",
            DIRECTORY / "absorption_3d.py",
            args.absorption_port,
        ),
    ]
    processes = []

    try:
        for name, script, port in commands:
            print(f"{name}: http://127.0.0.1:{port}", flush=True)
            processes.append(
                subprocess.Popen(
                    [
                        sys.executable,
                        str(script),
                        "--symbol",
                        args.symbol,
                        "--port",
                        str(port),
                    ],
                    cwd=DIRECTORY,
                )
            )

        while True:
            for process in processes:
                status = process.poll()
                if status is not None:
                    raise SystemExit(status)
            time.sleep(0.5)
    except KeyboardInterrupt:
        print("\nCerrando dashboards...", flush=True)
    finally:
        for process in processes:
            if process.poll() is None:
                process.terminate()
        for process in processes:
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


if __name__ == "__main__":
    main()
