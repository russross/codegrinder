#!/usr/bin/env python3
from __future__ import annotations

import json
import re
import sys
from pathlib import Path
from typing import TypedDict


class Drive(TypedDict):
    file: str


class Share(TypedDict):
    server: str
    tag: str


class Configuration(TypedDict):
    version: int
    machine: str
    memory_size: int
    bios: str
    kernel: str
    cmdline: str
    console: str
    drive0: Drive
    fs0: Share


def write_changed(path: Path, content: str) -> None:
    # Unchanged manifests keep their timestamps so the UI remains incremental.
    if path.exists() and path.read_text(encoding="utf-8") == content:
        return
    temporary = path.with_name(path.name + ".part")
    temporary.write_text(content, encoding="utf-8")
    temporary.replace(path)


def payload(pattern: str) -> str:
    matches = [path.name for path in Path("build/riscbox").iterdir() if re.fullmatch(pattern, path.name)]
    if len(matches) != 1:
        raise ValueError(f"expected one release payload: {pattern}")
    return matches[0]


def prepare(version: str, names: list[str], *, config_only: bool) -> None:
    # All boot URLs resolve within the matching immutable runtime release.
    if re.fullmatch(r"\d+\.\d+\.\d+", version) is None:
        raise ValueError("expected Riscbox release version")
    directory = payload(r"riscbox-[a-f0-9]+")
    runtime = f"../vms/{directory}"
    release = directory
    assets: dict[str, dict[str, str]] = {}
    for name in names:
        filename = f"{name}.cfg"
        if config_only:
            drive = Path(f"build/{name}-disk-name").read_text(encoding="utf-8").strip()
            config: Configuration = {
                "version": 1, "machine": "riscv64", "memory_size": 256,
                "bios": f"{release}/fw_dynamic.bin",
                "kernel": f"{release}/linux",
                "cmdline": "root=/dev/vda rw rootfstype=ext4 console=hvc0 quiet loglevel=0",
                "console": "virtio", "drive0": {"file": f"{drive}/blk.txt"},
                "fs0": {"server": "workspace", "tag": "shared"},
            }
            write_changed(Path("../../dist/vms") / filename, json.dumps(config, indent=2) + "\n")
            continue

        assets[name] = {
            "configUrl": f"../vms/{filename}",
            "runtimeUrl": f"{runtime}/riscbox.js",
            "wasmUrl": f"{runtime}/riscbox.wasm",
        }

    if config_only:
        return

    # Stable configurations are revalidated when a VM starts.
    write_changed(Path("build/assets.json"), json.dumps(assets, indent=2) + "\n")


def main() -> int:
    try:
        args = sys.argv[1:]
        config_only = args[:1] == ["--config-only"]
        if config_only:
            args = args[1:]
        if len(args) < 2:
            raise ValueError("expected Riscbox release version and VM names")
        prepare(args[0], args[1:], config_only=config_only)
    except (OSError, ValueError) as error:
        print(f"VM assets: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
