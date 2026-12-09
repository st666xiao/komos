#!/usr/bin/env python3
"""Writes THIRD_PARTY_LICENSES.txt: every third-party component shipped in the
Docker image, with its license and the license texts it ships with.

    python3 scripts/third-party-licenses.py            # rewrite the file
    python3 scripts/third-party-licenses.py --check    # fail if it is out of date

Rust: crates reachable from komga-server through normal dependencies on
x86_64 and aarch64 Linux (build and dev dependencies are not shipped).
Web: non-dev packages in web/package-lock.json (needs `npm ci` in web/).
Native libraries come from Debian packages or the PDFium release and keep
their own license files inside the image.
"""
import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD_PARTY_LICENSES.txt"
TARGETS = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"]
LICENSE_PREFIXES = ("license", "licence", "copying", "notice", "copyright", "unlicense")

NATIVE = """\
Native libraries (dynamically linked, installed from Debian bookworm packages
or downloaded as a prebuilt binary; the image keeps their license files)

  libvips 8.14 (Debian package libvips42)
    License: LGPL-2.1-or-later. Dynamically linked and unmodified; you may
    replace it with another build. Source: https://github.com/libvips/libvips
    and https://packages.debian.org/source/bookworm/vips
    In the image: /usr/share/doc/libvips42/copyright

  libarchive (Debian package libarchive13)
    License: BSD-2-Clause and others. Source: https://github.com/libarchive/libarchive
    In the image: /usr/share/doc/libarchive13/copyright

  PDFium (prebuilt by https://github.com/bblanchon/pdfium-binaries, chromium/8152)
    License: BSD-3-Clause, Apache-2.0 and others.
    In the image: /opt/pdfium/LICENSE and /opt/pdfium/licenses/

  Debian base system and the libraries above depend on
    In the image: /usr/share/doc/*/copyright
"""


def license_files(directory: pathlib.Path) -> list[pathlib.Path]:
    if not directory.is_dir():
        return []
    return sorted(
        p
        for p in directory.iterdir()
        if p.is_file() and p.name.lower().startswith(LICENSE_PREFIXES)
    )


def rust_packages() -> list[dict]:
    packages: dict[str, dict] = {}
    for target in TARGETS:
        meta = json.loads(
            subprocess.check_output(
                [
                    "cargo", "metadata", "--format-version", "1", "--locked",
                    "--filter-platform", target,
                ],
                cwd=ROOT,
            )
        )
        by_id = {p["id"]: p for p in meta["packages"]}
        nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
        workspace = set(meta["workspace_members"])
        root = next(i for i in workspace if by_id[i]["name"] == "komga-server")
        seen, stack = {root}, [root]
        while stack:
            for dep in nodes[stack.pop()]["deps"]:
                normal = any(k["kind"] is None for k in dep["dep_kinds"])
                if normal and dep["pkg"] not in seen:
                    seen.add(dep["pkg"])
                    stack.append(dep["pkg"])
        for pid in seen - workspace:
            p = by_id[pid]
            packages[f'{p["name"]} {p["version"]}'] = {
                "name": p["name"],
                "version": p["version"],
                "license": p.get("license") or "see license file",
                "url": p.get("repository") or p.get("homepage") or "",
                "files": license_files(pathlib.Path(p["manifest_path"]).parent),
            }
    return sorted(packages.values(), key=lambda p: (p["name"], p["version"]))


def web_packages() -> list[dict]:
    lock = json.loads((ROOT / "web/package-lock.json").read_text())
    out = []
    for path, info in lock["packages"].items():
        if not path or info.get("dev") or info.get("devOptional"):
            continue
        directory = ROOT / "web" / path
        if not directory.is_dir():
            sys.exit(f"{directory} is missing; run `npm ci` in web/ first")
        manifest = json.loads((directory / "package.json").read_text())
        repo = manifest.get("repository") or ""
        if isinstance(repo, dict):
            repo = repo.get("url", "")
        out.append(
            {
                "name": path.split("node_modules/")[-1],
                "version": info.get("version", ""),
                "license": info.get("license") or manifest.get("license") or "see license file",
                "url": repo or manifest.get("homepage", ""),
                "files": license_files(directory),
            }
        )
    return sorted(out, key=lambda p: (p["name"], p["version"]))


def render() -> str:
    rust, web = rust_packages(), web_packages()
    texts: dict[str, int] = {}
    bodies: list[str] = []

    def refs(pkg: dict) -> str:
        numbers = []
        for f in pkg["files"]:
            body = f.read_text(encoding="utf-8", errors="replace").strip()
            if body not in texts:
                texts[body] = len(bodies) + 1
                bodies.append(body)
            numbers.append(f"[{texts[body]}]")
        return " ".join(numbers) if numbers else "(the package ships no license file; the standard SPDX text applies)"

    lines = [
        "Third-party software in Komos",
        "",
        "Komos itself is MIT-licensed (see LICENSE). The Docker image also contains",
        "the components below. Generated by scripts/third-party-licenses.py; the",
        "numbers in brackets point to the license texts at the end of this file.",
        "",
        NATIVE,
        "",
        f"Rust crates compiled into komga-server ({len(rust)})",
        "",
    ]
    for p in rust:
        lines.append(f'  {p["name"]} {p["version"]}  {p["license"]}  {p["url"]}  {refs(p)}')
    lines += ["", f"Web packages bundled into the front end ({len(web)})", ""]
    for p in web:
        lines.append(f'  {p["name"]} {p["version"]}  {p["license"]}  {p["url"]}  {refs(p)}')
    lines += ["", "License texts", ""]
    for number, body in enumerate(bodies, 1):
        lines += ["=" * 78, f"[{number}]", "", body, ""]
    return "\n".join(line.rstrip() for line in lines).rstrip() + "\n"


def main() -> None:
    text = render()
    if "--check" in sys.argv:
        if not OUT.exists() or OUT.read_text() != text:
            sys.exit("THIRD_PARTY_LICENSES.txt is out of date; run scripts/third-party-licenses.py")
        return
    OUT.write_text(text)
    print(f"wrote {OUT.relative_to(ROOT)} ({len(text) // 1024} KiB)")


if __name__ == "__main__":
    main()
