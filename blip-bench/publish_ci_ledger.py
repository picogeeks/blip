#!/usr/bin/env python3
"""
Assemble a clean, CI-only `releases.json` comparing two shipped releases
(e.g. `v0.10.2` vs `v0.11.0`) from GitHub Actions Stage 1 + Stage 2 + Stage 3 outputs.
"""

from __future__ import annotations

import argparse
import copy
import json
from pathlib import Path
from typing import Any

import stage3_field as s3


def main() -> int:
    parser = argparse.ArgumentParser(description="Build CI-only public releases.json for baseline vs candidate.")
    parser.add_argument("--stage3-jsonl", type=Path, required=True, help="JSONL produced by stage3_field.py")
    parser.add_argument("--base-version", required=True, help="Shipped baseline version (e.g. 0.10.2)")
    parser.add_argument("--base-methodology", required=True, help="Baseline methodology version (e.g. M2)")
    parser.add_argument("--base-sha", default="release", help="Baseline git tag/sha")
    parser.add_argument("--base-stage1", type=Path, required=True, help="Stage 1 JSON for baseline")
    parser.add_argument("--base-stage2", type=Path, default=None, help="Stage 2 JSON for baseline")
    parser.add_argument("--base-remarks", default="", help="Release notes for baseline")
    parser.add_argument("--new-version", required=True, help="Candidate release version (e.g. 0.11.0)")
    parser.add_argument("--new-methodology", required=True, help="Candidate methodology version (e.g. M3)")
    parser.add_argument("--new-stage1", type=Path, required=True, help="Stage 1 JSON for candidate")
    parser.add_argument("--new-stage2", type=Path, default=None, help="Stage 2 JSON for candidate")
    parser.add_argument("--new-remarks", default="", help="Release notes for candidate")
    parser.add_argument("--env-label", default="GitHub Actions · Ubuntu x86_64", help="CI environment label")
    parser.add_argument("--ci-run-url", default=None, help="GitHub Actions run URL")
    parser.add_argument("--seed-ledger", type=Path, default=None, help="Optional existing releases.json to preserve prior shipped releases")
    parser.add_argument("--out-json", type=Path, required=True, help="Output public releases.json path")
    parser.add_argument("--out-html", type=Path, default=None, help="Optional GitHub Pages HTML dashboard output")
    args = parser.parse_args()

    lines = [l for l in args.stage3_jsonl.read_text(encoding="utf-8").splitlines() if l.strip()]
    if not lines:
        raise SystemExit("No records found in --stage3-jsonl")
    session: dict[str, Any] = json.loads(lines[-1])

    base_s1 = json.loads(args.base_stage1.read_text(encoding="utf-8"))
    base_s2 = json.loads(args.base_stage2.read_text(encoding="utf-8")) if (args.base_stage2 and args.base_stage2.exists()) else None
    new_s1 = json.loads(args.new_stage1.read_text(encoding="utf-8"))
    new_s2 = json.loads(args.new_stage2.read_text(encoding="utf-8")) if (args.new_stage2 and args.new_stage2.exists()) else None

    # Split baseline leg vs candidate leg cleanly so public ledger never exposes internal `baseline` tool label.
    rec_base = copy.deepcopy(session)
    rec_base["blip_version"] = args.base_version
    rec_base["git_sha"] = args.base_sha
    rec_base["summary"] = []
    for row in session.get("summary", []):
        if row["tool"] == "blip":
            continue
        r = copy.deepcopy(row)
        if r["tool"] == "baseline":
            r["tool"] = "blip"
        rec_base["summary"].append(r)
    rec_base["regression_gate"] = s3.evaluate_regression_gate(
        rec_base["summary"], session.get("ref_tool"), base_s1, stage2_report=base_s2
    )

    rec_new = copy.deepcopy(session)
    rec_new["blip_version"] = args.new_version
    rec_new["summary"] = [copy.deepcopy(r) for r in session.get("summary", []) if r["tool"] != "baseline"]

    e_base = s3.sanitize_public_entry(
        rec_base,
        env_label=args.env_label,
        remarks=args.base_remarks,
        methodology_version=args.base_methodology,
        stage1_report=base_s1,
        stage2_report=base_s2,
        ci_run_url=args.ci_run_url,
    )
    e_new = s3.sanitize_public_entry(
        rec_new,
        env_label=args.env_label,
        remarks=args.new_remarks,
        methodology_version=args.new_methodology,
        stage1_report=new_s1,
        stage2_report=new_s2,
        ci_run_url=args.ci_run_url,
    )

    if args.out_json.exists():
        args.out_json.unlink()
    seeded_versions: set[str] = set()
    if args.seed_ledger and args.seed_ledger.exists():
        try:
            seed_data = json.loads(args.seed_ledger.read_text(encoding="utf-8"))
            if isinstance(seed_data, dict) and isinstance(seed_data.get("releases"), list):
                args.out_json.parent.mkdir(parents=True, exist_ok=True)
                args.out_json.write_text(json.dumps(seed_data, indent=2) + "\n", encoding="utf-8")
                seeded_versions = {str(r.get("blip_version")) for r in seed_data["releases"]}
        except json.JSONDecodeError:
            pass
    if args.base_version not in seeded_versions:
        s3.upsert_public_ledger(args.out_json, e_base)
    s3.upsert_public_ledger(args.out_json, e_new)
    if args.out_html:
        s3.generate_public_dashboard(args.out_json, args.out_html)
    print(f"Built CI-only ledger ({args.base_version} vs {args.new_version}) -> {args.out_json}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
