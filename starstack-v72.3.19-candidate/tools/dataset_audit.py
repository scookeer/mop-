#!/usr/bin/env python3
"""Create reproducible provenance records for locally held astronomy datasets.

The tool deliberately does not download or redistribute source imagery. It records
local file hashes, sizes, formats and the source/license metadata already present
in benchmarks/datasets.json so benchmark results can be reproduced later.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

SUPPORTED_SUFFIXES = {
    ".fit", ".fits", ".fts", ".3fr", ".arw", ".cr2", ".cr3", ".dng",
    ".erf", ".iiq", ".mef", ".mos", ".mrw", ".nef", ".nrw", ".orf",
    ".pef", ".raf", ".raw", ".rw2", ".sr2", ".srf", ".srw", ".x3f",
    ".jpg", ".jpeg", ".png", ".tif", ".tiff",
}


def load_registry(path: Path) -> dict[str, Any]:
    data = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict) or not isinstance(data.get("datasets"), list):
        raise ValueError(f"invalid dataset registry: {path}")
    return data


def sha256_file(path: Path, chunk_size: int = 1024 * 1024) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        while True:
            chunk = stream.read(chunk_size)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def create_audit(registry: dict[str, Any], dataset_id: str, files: list[Path],
                 software: str, settings: dict[str, Any] | None = None) -> dict[str, Any]:
    matches = [d for d in registry["datasets"] if d.get("id") == dataset_id]
    if len(matches) != 1:
        raise ValueError(f"dataset id must resolve exactly once: {dataset_id}")
    if not files:
        raise ValueError("at least one local input file is required")

    dataset = matches[0]
    records = []
    for original in files:
        path = original.expanduser().resolve()
        if not path.is_file():
            raise ValueError(f"input file does not exist: {original}")
        suffix = path.suffix.lower()
        if suffix not in SUPPORTED_SUFFIXES:
            raise ValueError(f"unsupported input extension: {path.name}")
        records.append({
            "name": path.name,
            "format": suffix.lstrip("."),
            "size_bytes": path.stat().st_size,
            "sha256": sha256_file(path),
        })

    return {
        "schema_version": 1,
        "recorded_utc": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "dataset": {
            "id": dataset_id,
            "category": dataset.get("category"),
            "source": dataset.get("source"),
            "license_note": dataset.get("license_note"),
        },
        "software": software,
        "settings": settings or {},
        "input_file_count": len(records),
        "total_input_bytes": sum(item["size_bytes"] for item in records),
        "files": records,
        "redistribution": "Source images are not included in this audit record or the StarStack source ZIP.",
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--registry", default="benchmarks/datasets.json")
    parser.add_argument("--dataset", required=True, help="dataset id from the registry")
    parser.add_argument("--input", action="append", required=True, help="local source file; repeat for sequences")
    parser.add_argument("--software", default="StarStack benchmark harness")
    parser.add_argument("--settings", help="JSON object containing exact processing settings")
    parser.add_argument("--output", required=True, help="write audit JSON to this path")
    args = parser.parse_args(argv)
    try:
        registry = load_registry(Path(args.registry))
        settings = json.loads(args.settings) if args.settings else {}
        if not isinstance(settings, dict):
            raise ValueError("--settings must decode to a JSON object")
        audit = create_audit(registry, args.dataset, [Path(p) for p in args.input], args.software, settings)
        output = Path(args.output)
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(json.dumps(audit, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(f"audited {audit['input_file_count']} files; {audit['total_input_bytes']} bytes; report={output}")
        return 0
    except Exception as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
