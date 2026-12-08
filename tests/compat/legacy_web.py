"""Read and resume a synthetic CBZ with Komga 1.26.3's unmodified web bundle."""

import argparse
import json
import os
import sqlite3
import struct
import subprocess
import tempfile
import uuid
import zipfile
import zlib
from contextlib import closing
from pathlib import Path

import m4a

COLORS = [(206, 80, 45), (50, 110, 190), (40, 135, 87)]


def portrait(rgb):
    def chunk(kind, data):
        return (
            struct.pack(">I", len(data))
            + kind
            + data
            + struct.pack(">I", zlib.crc32(kind + data))
        )

    width, height = 320, 480
    pixels = (b"\0" + bytes(rgb) * width) * height
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(pixels))
        + chunk(b"IEND", b"")
    )


def seed(opts, root):
    port = m4a.local_port()
    m4a.root = root
    m4a.java_host = f"http://127.0.0.1:{port}"
    upstream = root / "upstream"
    upstream.mkdir()
    java = m4a.start(
        [
            opts.java,
            "-Duser.timezone=UTC",
            "-jar",
            str(opts.jar),
            "--server.address=127.0.0.1",
            f"--server.port={port}",
        ],
        os.environ | {"KOMGA_CONFIGDIR": str(upstream)},
        root / "java.log",
    )
    try:
        m4a.health(m4a.java_host, "/actuator/health", java)
        lib_a, lib_b, _, book, private_book, series, _, _ = m4a.setup(
            tuple(map(portrait, COLORS))
        )
        private_series = m4a.result(f"/api/v1/books/{private_book}")["seriesId"]
        with (
            closing(sqlite3.connect(upstream / "database.sqlite")) as source,
            closing(sqlite3.connect(root / "snapshot.sqlite")) as target,
        ):
            source.backup(target)
    finally:
        m4a.close(java)
    return {
        "library": lib_a,
        "privateLibrary": lib_b,
        "series": series,
        "privateSeries": private_series,
        "book": book,
        "privateBook": private_book,
        "email": m4a.LIMITED,
        "password": m4a.PW,
        "colors": COLORS,
    }


def run(opts, root):
    config = seed(opts, root)
    web = root / "web"
    prefix = "BOOT-INF/classes/public/"
    with zipfile.ZipFile(opts.web_jar) as jar:
        for item in jar.infolist():
            if item.filename.startswith(prefix) and not item.is_dir():
                relative = Path(item.filename.removeprefix(prefix))
                if relative.is_absolute() or ".." in relative.parts:
                    raise ValueError("Invalid web asset path")
                destination = web / relative
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_bytes(jar.read(item))

    database = root / "reader.sqlite"
    subprocess.run(
        [
            opts.binary,
            "import-komga",
            "--source",
            root / "snapshot.sqlite",
            "--target",
            database,
        ],
        check=True,
        stdout=subprocess.DEVNULL,
    )
    port = m4a.local_port()
    config["origin"] = f"http://127.0.0.1:{port}"
    rust = m4a.start(
        [opts.binary],
        os.environ
        | {
            "KOMGA_RS_BIND_ADDR": f"127.0.0.1:{port}",
            "KOMGA_RS_DB_PATH": str(database),
            "KOMGA_RS_CACHE_DIR": str(root / "cache"),
            "KOMGA_RS_WEB_DIST_DIR": str(web),
        },
        root / "rust.log",
    )
    playwright = [opts.playwright, "-s=komga-reader-" + uuid.uuid4().hex[:8]]
    try:
        m4a.health(config["origin"], "/api/health", rust)
        script = Path(__file__).with_suffix(".js").read_text()
        (root / "flow.js").write_text(
            script.replace("/* CONFIG */ {}", json.dumps(config))
        )
        subprocess.run(
            [
                *playwright,
                "open",
                "about:blank",
                "--browser=chrome",
                *(["--headed"] if opts.headed else []),
            ],
            cwd=root,
            check=True,
            capture_output=True,
            timeout=45,
        )
        result = subprocess.run(
            [*playwright, "--json", "run-code", "--filename", "flow.js"],
            cwd=root,
            capture_output=True,
            check=False,
            text=True,
            timeout=120,
        )
        # CLI returns a serialized result string, including failed UI assertions.
        output = result.stdout.replace(m4a.PW, "[redacted]")
        try:
            value = json.loads(output).get("result")
            report = json.loads(value) if value else {"ok": False, "cli": output}
        except (ValueError, TypeError):
            report = {"ok": False, "cli": output}
        if result.stderr:
            report["stderr"] = result.stderr.replace(m4a.PW, "[redacted]")
        evidence = json.dumps(report, indent=2) + "\n"
        print(evidence, end="")
        opts.evidence.mkdir(parents=True, exist_ok=True)
        (opts.evidence / "browser.json").write_text(evidence)
        screenshot = root / "reader-page-3.png"
        if screenshot.is_file():
            (opts.evidence / screenshot.name).write_bytes(screenshot.read_bytes())
        return int(result.returncode != 0 or not report["ok"])
    finally:
        try:
            subprocess.run(
                [*playwright, "close"],
                cwd=root,
                capture_output=True,
                check=False,
                timeout=20,
            )
        finally:
            m4a.close(rust)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jar", type=Path, required=True, help="Komga 1.30.1")
    parser.add_argument("--web-jar", type=Path, required=True, help="Komga 1.26.3")
    parser.add_argument("--java", default="java")
    parser.add_argument(
        "--binary", type=lambda path: Path(path).resolve(strict=True), required=True
    )
    parser.add_argument("--playwright", default="playwright-cli")
    parser.add_argument("--headed", action="store_true")
    parser.add_argument("--evidence", type=Path, required=True)
    with tempfile.TemporaryDirectory(prefix="komga-legacy-web-") as directory:
        raise SystemExit(run(parser.parse_args(), Path(directory)))
