#!/usr/bin/env python3
"""StarStack Lab: a reproducible local workspace for astrophotography benchmarks.

The Lab orchestrates the existing offline analysis/audit/comparison modules. It
never changes the Android app or claims that geometric metrics identify objects.
"""
from __future__ import annotations

import argparse
import html
import json
import platform
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

TOOLS_DIR = Path(__file__).resolve().parent
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

from dataset_audit import SUPPORTED_SUFFIXES, sha256_file  # noqa: E402
from sequence_quality import build_report, write_csv  # noqa: E402
from compare_stacks import compare_manifest  # noqa: E402

LAB_SCHEMA = 1


def _write_json(path: Path, payload: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def _load_json(path: Path) -> dict[str, Any]:
    data = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValueError(f"expected a JSON object: {path}")
    return data


def init_workspace(root: Path, dataset_id: str, category: str, source_url: str,
                   license_note: str, profile: str) -> dict[str, Any]:
    root = root.expanduser().resolve()
    if not dataset_id.strip() or any(c in dataset_id for c in "/\\"):
        raise ValueError("dataset id must be a non-empty folder-safe name")
    for name in ("datasets", "outputs", "reports", "manifests", "logs"):
        (root / name).mkdir(parents=True, exist_ok=True)
    ds = root / "datasets" / dataset_id
    (ds / "source").mkdir(parents=True, exist_ok=True)
    (ds / "software-outputs").mkdir(parents=True, exist_ok=True)
    (ds / "reference").mkdir(parents=True, exist_ok=True)
    metadata = {
        "schema_version": LAB_SCHEMA, "id": dataset_id, "category": category,
        "source_url": source_url or None, "license_note": license_note or "Unknown; verify before redistribution.",
        "profile": profile, "created_utc": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "source_images_are_not_copied_into_reports": True,
    }
    _write_json(ds / "dataset.json", metadata)
    compare_template = {
        "schema_version": 2,
        "source_sequence_id": dataset_id,
        "source_frames": [{"file": "source/replace-with-frame.fits", "sha256": "REPLACE_WITH_64_HEX_SHA256"}],
        "source_frame_sha256": [],
        "outputs": [
            {"software": "StarStack", "version": "", "file": "software-outputs/starstack.tif",
             "settings": {}, "consumed_source_frame_sha256": []},
            {"software": "Reference software", "version": "", "file": "software-outputs/reference.tif",
             "settings": {}, "consumed_source_frame_sha256": []},
        ],
        "note": "Replace placeholders. Both outputs must consume the exact same original frame SHA-256 set.",
    }
    _write_json(ds / "compare-manifest.template.json", compare_template)
    return {"workspace": str(root), "dataset": metadata,
            "next": [f"Copy original frames into {ds / 'source'}", "Run inventory, then analyze."]}


def inventory_dataset(dataset_dir: Path) -> dict[str, Any]:
    dataset_dir = dataset_dir.expanduser().resolve()
    meta_path = dataset_dir / "dataset.json"
    if not meta_path.is_file():
        raise FileNotFoundError(f"dataset.json not found in {dataset_dir}; run 'init' first")
    meta = _load_json(meta_path)
    source_dir = dataset_dir / "source"
    files = sorted((p for p in source_dir.rglob("*") if p.is_file() and p.suffix.lower() in SUPPORTED_SUFFIXES),
                   key=lambda p: p.relative_to(source_dir).as_posix().casefold())
    if not files:
        raise ValueError(f"no supported source images found in {source_dir}")
    records = []
    for p in files:
        records.append({"relative_path": p.relative_to(dataset_dir).as_posix(),
                        "format": p.suffix.lower().lstrip("."), "size_bytes": p.stat().st_size,
                        "sha256": sha256_file(p)})
    names = [r["relative_path"] for r in records]
    warnings = ["Files are listed in lexical path order. Verify capture chronology from EXIF/FITS timestamps before temporal analysis."]
    result = {
        "schema_version": LAB_SCHEMA, "dataset_id": meta.get("id"),
        "recorded_utc": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "category": meta.get("category"), "source_url": meta.get("source_url"),
        "license_note": meta.get("license_note"), "frame_count": len(records),
        "total_bytes": sum(r["size_bytes"] for r in records), "frames": records,
        "ordering": "lexicographic_relative_path", "warnings": warnings,
        "redistribution": "Source image files are not embedded in this inventory.",
    }
    _write_json(dataset_dir / "inventory.json", result)
    # Turn the inventory into a hash-pinned same-source comparison template.
    hashes = [r["sha256"] for r in records]
    manifest = {
        "schema_version": 2, "source_sequence_id": meta.get("id"),
        "source_frames": [{"file": r["relative_path"], "sha256": r["sha256"]} for r in records],
        "source_frame_sha256": hashes,
        "outputs": [
            {"software": "StarStack", "version": "", "file": "software-outputs/starstack.tif",
             "settings": {}, "consumed_source_frame_sha256": hashes},
            {"software": "Reference software", "version": "", "file": "software-outputs/reference.tif",
             "settings": {}, "consumed_source_frame_sha256": hashes},
        ],
        "note": "Edit software names, versions, output paths and settings. If an app skipped any source frame, update consumed_source_frame_sha256; comparison will reject a non-identical set.",
    }
    _write_json(dataset_dir / "compare-manifest.json", manifest)
    return result


def analyze_dataset(dataset_dir: Path, profile: str | None = None, software: str = "StarStack Lab") -> dict[str, Any]:
    dataset_dir = dataset_dir.expanduser().resolve()
    meta = _load_json(dataset_dir / "dataset.json")
    chosen_profile = profile or str(meta.get("profile") or "diagnostic-only")
    report = build_report([dataset_dir / "source"], chosen_profile, software=software)
    report["lab"] = {"schema_version": LAB_SCHEMA, "dataset_id": meta.get("id"),
                     "dataset_category": meta.get("category"), "source_url": meta.get("source_url"),
                     "license_note": meta.get("license_note"),
                     "created_utc": datetime.now(timezone.utc).isoformat(timespec="seconds"),
                     "python": platform.python_version()}
    out_dir = dataset_dir.parent.parent / "reports" / str(meta.get("id"))
    _write_json(out_dir / "sequence-analysis.json", report)
    write_csv(report, out_dir / "sequence-analysis.csv")
    return {"report": report, "json": str(out_dir / "sequence-analysis.json"),
            "csv": str(out_dir / "sequence-analysis.csv")}


def compare_outputs(manifest_path: Path, output_path: Path) -> dict[str, Any]:
    result = compare_manifest(manifest_path.expanduser().resolve())
    result["lab"] = {"schema_version": LAB_SCHEMA,
                     "created_utc": datetime.now(timezone.utc).isoformat(timespec="seconds")}
    _write_json(output_path.expanduser().resolve(), result)
    return result


def render_html_report(json_paths: list[Path], output_path: Path, title: str) -> Path:
    docs = [_load_json(p.expanduser().resolve()) for p in json_paths]
    sections: list[str] = []
    for doc in docs:
        if isinstance(doc.get("frames"), list):
            rows = []
            for f in doc["frames"]:
                rows.append("<tr>" + "".join(f"<td>{html.escape(str(f.get(k, '')))}</td>" for k in
                    ("name", "analysis_status", "width", "height", "star_candidates", "star_fwhm_median_px", "noise_mad_sigma", "background_tile_std", "quality_score")) + "</tr>")
            sections.append("<h2>Sequence analysis</h2><p>Profile: " + html.escape(str(doc.get("profile"))) +
                f" · Frames: {doc.get('input_file_count', 0)} · Analyzed: {doc.get('analyzed_file_count', 0)}</p>" +
                "<div class='table-wrap'><table><thead><tr><th>File</th><th>Status</th><th>Width</th><th>Height</th><th>Stars</th><th>FWHM px</th><th>Noise σ</th><th>Background variation</th><th>Relative score</th></tr></thead><tbody>" + "".join(rows) + "</tbody></table></div>")
        elif isinstance(doc.get("outputs"), list):
            rows = []
            for item in doc["outputs"]:
                metrics = item.get("image_metrics", {})
                pair = item.get("comparison_to_reference", {})
                rows.append("<tr>" + "".join(f"<td>{html.escape(str(v))}</td>" for v in
                    (item.get("software"), item.get("version"), item.get("width"), item.get("height"),
                     metrics.get("noise_mad_sigma"), metrics.get("star_fwhm_median_px"),
                     pair.get("photometric_fit_nrmse", "reference"))) + "</tr>")
            sections.append("<h2>Same-source software comparison</h2><p>Source verification: " +
                html.escape(str(doc.get("source_frame_verification", {}).get("status", "unknown"))) +
                "</p><div class='table-wrap'><table><thead><tr><th>Software</th><th>Version</th><th>Width</th><th>Height</th><th>Noise σ</th><th>FWHM px</th><th>Normalized residual</th></tr></thead><tbody>" + "".join(rows) + "</tbody></table></div>")
        else:
            sections.append("<h2>JSON summary</h2><pre>" + html.escape(json.dumps(doc, ensure_ascii=False, indent=2)[:12000]) + "</pre>")
    body = "\n".join(sections) or "<p>No report data.</p>"
    page = """<!doctype html><html lang='en'><meta charset='utf-8'><meta name='viewport' content='width=device-width,initial-scale=1'>
<title>""" + html.escape(title) + """</title><style>
body{font:15px/1.55 system-ui,sans-serif;max-width:1200px;margin:32px auto;padding:0 18px;color:#20242a;background:#fafafa}h1,h2{line-height:1.2} .table-wrap{overflow:auto}table{border-collapse:collapse;width:100%;background:white}th,td{padding:8px 10px;border:1px solid #ddd;text-align:left;white-space:nowrap}th{background:#eef1f5}p,footer{color:#5b6470}pre{white-space:pre-wrap;background:#f0f2f5;padding:12px;border-radius:8px}footer{margin-top:28px;font-size:13px}
</style><body><h1>""" + html.escape(title) + "</h1>" + body + "<footer>StarStack Lab · Diagnostic and comparative indicators only. No universal winner is inferred. Inspect native outputs and preserve source provenance.</footer></body></html>"
    output_path = output_path.expanduser().resolve()
    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_text(page, encoding="utf-8")
    return output_path


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("init", help="create a benchmark workspace and dataset template")
    p.add_argument("workspace"); p.add_argument("--dataset-id", required=True)
    p.add_argument("--category", default="widefield")
    p.add_argument("--source-url", default=""); p.add_argument("--license-note", default="")
    p.add_argument("--profile", choices=("deep-sky", "widefield", "star-trails", "meteor", "diagnostic-only"), default="diagnostic-only")
    p = sub.add_parser("inventory", help="hash and audit source frames")
    p.add_argument("dataset_dir")
    p = sub.add_parser("analyze", help="run frame-level quality diagnostics")
    p.add_argument("dataset_dir"); p.add_argument("--profile", choices=("deep-sky", "widefield", "star-trails", "meteor", "diagnostic-only"))
    p.add_argument("--software", default="StarStack Lab")
    p = sub.add_parser("compare", help="compare software outputs from an identical source sequence")
    p.add_argument("manifest"); p.add_argument("--json", required=True)
    p = sub.add_parser("html", help="render one or more JSON reports as a local HTML report")
    p.add_argument("json_reports", nargs="+"); p.add_argument("--output", required=True); p.add_argument("--title", default="StarStack Lab Report")
    p = sub.add_parser("doctor", help="check local Python dependencies")
    args = parser.parse_args(argv)
    try:
        if args.command == "init": result = init_workspace(Path(args.workspace), args.dataset_id, args.category, args.source_url, args.license_note, args.profile)
        elif args.command == "inventory": result = inventory_dataset(Path(args.dataset_dir))
        elif args.command == "analyze": result = analyze_dataset(Path(args.dataset_dir), args.profile, args.software)
        elif args.command == "compare": result = compare_outputs(Path(args.manifest), Path(args.json))
        elif args.command == "html": result = {"html": str(render_html_report([Path(x) for x in args.json_reports], Path(args.output), args.title))}
        else:
            import numpy, PIL, tifffile, cv2
            checks = {"numpy": numpy.__version__, "Pillow": PIL.__version__, "tifffile": tifffile.__version__, "OpenCV": cv2.__version__}
            try:
                import rawpy
                checks["rawpy"] = rawpy.__version__
            except ImportError:
                checks["rawpy"] = "optional dependency missing; RAW decode unavailable"
            result = {"python": platform.python_version(), "dependencies": checks}
        print(json.dumps(result, ensure_ascii=False, indent=2)[:30000])
        return 0
    except Exception as exc:
        print(f"ERROR: {type(exc).__name__}: {exc}", file=sys.stderr)
        return 2

if __name__ == "__main__":
    raise SystemExit(main())
