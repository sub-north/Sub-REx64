#!/usr/bin/env python3
"""Collect Apache-2.0 distribution notices for locked Sub-REx64 release builds.

Adapted from Zword's scripts/generate-third-party-notices.py
(https://github.com/sai2fast/zword, Apache-2.0) for multi-manifest Sub-REx64
releases (backend `rust/Cargo.toml` and UI `app/sub-rex64-gpui/Cargo.toml`).
"""
from __future__ import annotations

import argparse
import hashlib
from html.parser import HTMLParser
import json
import os
from pathlib import Path
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_FALLBACKS = Path(__file__).resolve().parent / "license-fallbacks"
LEGAL_FILE = re.compile(
    r"^(?:licen[cs]e|unlicense|copying|copyright|notice|third[ _-]party[ _-](?:licenses|notices))"
    r"(?:$|[-_. ])",
    re.IGNORECASE,
)
ATTRIBUTION_FILE = re.compile(r"^(?:authors|credits|patents)(?:$|[-_. ])", re.IGNORECASE)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--manifest-path",
        type=Path,
        default=ROOT / "rust" / "Cargo.toml",
        help="Cargo manifest of the distributed component",
    )
    parser.add_argument("--target", required=True, help="Rust target triple of the distributed build")
    parser.add_argument("--features", help="Cargo features used for that build, if any")
    parser.add_argument("--label", default="Sub-REx64", help="Component label in notice header")
    parser.add_argument("--fallbacks-dir", type=Path, default=DEFAULT_FALLBACKS)
    parser.add_argument("--output", type=Path, required=True)
    return parser.parse_args()


def run_cargo_metadata(args: argparse.Namespace) -> dict:
    manifest = args.manifest_path.resolve()
    cmd = [
        os.environ.get("CARGO", "cargo"),
        "metadata",
        "--locked",
        "--offline",
        "--format-version",
        "1",
        "--filter-platform",
        args.target,
        "--manifest-path",
        str(manifest),
    ]
    if args.features:
        cmd.extend(("--features", args.features))
    completed = subprocess.run(
        cmd,
        cwd=manifest.parent,
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        encoding="utf-8",
    )
    return json.loads(completed.stdout)


def release_packages(metadata: dict) -> tuple[list[dict], list[str]]:
    resolve = metadata["resolve"]
    nodes = {node["id"]: node for node in resolve["nodes"]}
    root_id = resolve["root"]
    if root_id is None:
        raise ValueError("cargo metadata returned no single root package")
    pending = [root_id]
    selected = set()
    while pending:
        package_id = pending.pop()
        if package_id in selected:
            continue
        selected.add(package_id)
        pending.extend(
            dep["pkg"]
            for dep in nodes[package_id]["deps"]
            if any(kind["kind"] != "dev" for kind in dep["dep_kinds"])
        )
    selected.discard(root_id)
    packages = sorted(
        (pkg for pkg in metadata["packages"] if pkg["id"] in selected),
        key=lambda pkg: (pkg["name"], pkg["version"], pkg["source"] or ""),
    )
    return packages, sorted(nodes[root_id].get("features", []))


def load_fallbacks(fallbacks_dir: Path) -> tuple[dict, Path]:
    manifest_file = fallbacks_dir / "fallbacks.json"
    if not manifest_file.is_file():
        return {}, fallbacks_dir
    data = json.loads(manifest_file.read_text(encoding="utf-8"))
    return data, fallbacks_dir


def read_notice_text(path: Path) -> tuple[str, str]:
    """Read a packaged notice as (text, note); transcode CP1252/UTF-16 and normalize newlines to LF."""
    raw = path.read_bytes()
    if raw.startswith((b"\xff\xfe", b"\xfe\xff")):
        text, note = raw.decode("utf-16"), " (transcoded from UTF-16 to UTF-8)"
    else:
        try:
            text, note = raw.decode("utf-8-sig"), ""
        except UnicodeDecodeError:
            text, note = raw.decode("cp1252"), " (transcoded from CP1252 to UTF-8)"
    return text.replace("\r\n", "\n").replace("\r", "\n"), note


def package_documents(package: dict, fallbacks: dict, fallbacks_dir: Path) -> list[tuple[str, str]]:
    key = f'{package["name"]}@{package["version"]}'
    directory = Path(package["manifest_path"]).parent
    paths = {
        path
        for path in directory.rglob("*")
        if (LEGAL_FILE.match(path.name) or ATTRIBUTION_FILE.match(path.name)) and path.is_file()
    }
    license_file = package["license_file"]
    if license_file:
        paths.add(directory / license_file)
    documents = []
    for path in sorted(paths):
        text, note = read_notice_text(path)
        documents.append((path.relative_to(directory).as_posix() + note, text))
    if key in fallbacks:
        for name in fallbacks[key]:
            text, note = read_notice_text(fallbacks_dir / name)
            documents.append((f"upstream supplemental text: {name}{note}", text))
    if not (
        license_file
        or any(LEGAL_FILE.match(path.name) for path in paths)
        or fallbacks.get(key)
    ):
        raise ValueError(f"{key} has no packaged license text or reviewed upstream fallback")
    if not package["license"] and not license_file:
        raise ValueError(f"{key} has no Cargo license declaration")
    if any(not content.strip() for _, content in documents):
        raise ValueError(f"{key} contains an empty license or notice file")
    return documents


class CopyrightText(HTMLParser):
    block_tags = {"h1", "h2", "h3", "h4", "p", "li", "pre", "br", "summary", "details"}

    def __init__(self) -> None:
        super().__init__()
        self.parts: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag in self.block_tags:
            self.parts.append("\n")
        if tag == "a":
            href = dict(attrs).get("href", "")
            if href and href.startswith(("https://", "http://")):
                self.parts.append(f" [{href}] ")

    def handle_endtag(self, tag: str) -> None:
        if tag in self.block_tags:
            self.parts.append("\n")

    def handle_data(self, data: str) -> None:
        self.parts.append(data)

    def get_text(self) -> str:
        return re.sub(r"\n[ \t]*\n(?:[ \t]*\n)+", "\n\n", "".join(self.parts)).strip()


def rust_standard_library() -> tuple[str, str]:
    rustc = os.environ.get("RUSTC", "rustc")
    version_out = subprocess.run(
        [rustc, "--version"], check=True, stdout=subprocess.PIPE, encoding="utf-8"
    ).stdout.strip()
    sysroot = Path(
        subprocess.run(
            [rustc, "--print", "sysroot"], check=True, stdout=subprocess.PIPE, encoding="utf-8"
        ).stdout.strip()
    )
    copyright_page = sysroot / "share" / "doc" / "rust" / "COPYRIGHT-library.html"
    if not copyright_page.is_file():
        raise ValueError(f"Rust standard library notices missing at {copyright_page} (install rust-docs)")
    parser = CopyrightText()
    parser.feed(copyright_page.read_text(encoding="utf-8"))
    parser.close()
    content = parser.get_text()
    if "Copyright notices for The Rust Standard Library" not in content:
        raise ValueError("Rust standard library notice does not have the expected heading")
    return version_out, content


def main() -> int:
    args = parse_args()
    try:
        metadata = run_cargo_metadata(args)
        packages, features = release_packages(metadata)
        if not packages:
            raise ValueError("Cargo resolved no dependencies for the release")
        fallbacks, fallbacks_dir = load_fallbacks(args.fallbacks_dir)
        manifest_path = args.manifest_path.resolve()
        lock_path = manifest_path.parent / "Cargo.lock"
        lock = lock_path.read_bytes().replace(b"\r\n", b"\n")
        lines = [
            f"{args.label} third-party notices v1",
            f"Target: {args.target}",
            f"Cargo.lock SHA-256: {hashlib.sha256(lock).hexdigest()}",
            f"Features: {', '.join(features) or 'default'}",
            "",
            "Cargo packages",
            f"Locked dependencies reachable from {args.label} via normal or build dependencies.",
            "Declared license choices and package-supplied notices are reproduced below.",
            "Identical documents share a numbered entry.",
            "",
        ]
        documents: dict[str, int] = {}
        errors: list[str] = []
        for package in packages:
            lines.append(f'{package["name"]} {package["version"]}')
            lines.append(f'Declared license: {package["license"] or package["license_file"]}')
            if package["repository"]:
                lines.append(f'Source: {package["repository"]}')
            try:
                docs = package_documents(package, fallbacks, fallbacks_dir)
            except ValueError as exc:
                errors.append(str(exc))
                lines.append(f"  [MISSING] {exc}")
                lines.append("")
                continue
            for name, content in docs:
                number = documents.setdefault(content, len(documents) + 1)
                lines.append(f"  [{number}] {name}")
            lines.append("")
        if errors:
            raise ValueError(f"{len(errors)} packages lack notices: " + "; ".join(errors[:20]))
        lines.append("License and notice texts")
        for content, number in documents.items():
            lines.extend(("", f"----- [{number}] -----", content.rstrip("\n")))
        rust_version, rust_notice = rust_standard_library()
        lines.extend(("", "Rust standard library", f"Build toolchain: {rust_version}", "", rust_notice, ""))
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_bytes("\n".join(lines).encode("utf-8"))
        print(f"{args.output}: {len(packages)} Cargo packages, {len(documents)} unique documents")
        return 0
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.stderr.write(f"Failed to generate third-party notices: {error}\n")
        return 1


if __name__ == "__main__":
    sys.exit(main())
