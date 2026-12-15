#!/usr/bin/env python3
"""Helpers for the own back end's nightly workflow (own-backend-nightly.yml).

  python3 tools/own_nightly.py seeds [--date YYYY-MM-DD]
      Print the night's first random-program seed: the number of days
      from 1970-01-01 to the date (default: today, UTC) times 1000. A
      night uses at most 1000 seeds per generator from there, so no two
      nights share a seed, no night repeats the fixed seeds (1 to 1000)
      the gates use, and anyone can work out a night's seeds from its date.

  python3 tools/own_nightly.py verdict {csmith,yarpgen} OUT [--expect N] [--dest DIR]
      Read a campaign's results in OUT (tools/csmith_campaign.py or
      tools/yarpgen_campaign.py), print a one-line Markdown summary (also
      appended to $GITHUB_STEP_SUMMARY when set), and copy every failing
      seed, with how to reproduce it, into DIR. Exit status 1 when a seed
      has a candidate-* status or fewer than N seeds have a result.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import sys
from datetime import date, datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

SEEDS_PER_NIGHT = 1000
SKIP_SUFFIXES = (".exe", ".o")


def seed_start(day: date) -> int:
    return (day - date(1970, 1, 1)).days * SEEDS_PER_NIGHT


def csmith_records(out: Path) -> tuple[str, list[dict]]:
    import csmith_campaign  # noqa: PLC0415 (imported only when needed)

    summary = csmith_campaign.summarize_tree(out)
    records = []
    for result in sorted((out / "seeds").glob("*/*/result.json")):
        rec = json.loads(result.read_text())
        records.append({"seed": rec.get("seed"), "status": rec.get("status"), "dir": result.parent.parent})
    return summary.get("backend") or "llvm", records


def yarpgen_records(out: Path) -> tuple[str, list[dict]]:
    backend = (out / "BACKEND").read_text().strip() if (out / "BACKEND").is_file() else "llvm"
    records = []
    results = out / "results.jsonl"
    for line in results.read_text().splitlines() if results.is_file() else []:
        if line.strip():
            rec = json.loads(line)
            records.append({"seed": rec["seed"], "status": rec["status"], "dir": out / "fail" / str(rec["seed"])})
    return backend, records


def copy_failure(kind: str, backend: str, rec: dict, dest: Path) -> None:
    target = dest / f"{kind}-{backend}" / str(rec["seed"])
    target.mkdir(parents=True, exist_ok=True)
    src = rec["dir"]
    if src.is_dir():
        for path in src.rglob("*"):
            if path.is_file() and not path.name.endswith(SKIP_SUFFIXES):
                rel = path.relative_to(src)
                (target / rel).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(path, target / rel)
    script = "tools/csmith_campaign.py" if kind == "csmith" else "tools/yarpgen_campaign.py"
    (target / "REPRODUCE.md").write_text(
        f"# {kind} seed {rec['seed']}: {rec['status']} (--backend {backend})\n\n"
        "From the repository root at the commit the nightly run tested, after\n"
        f"`make` and `scripts/fetch_{kind}.sh`:\n\n"
        f"    python3 {script} --backend {backend} --seed-start {rec['seed']} --count 1 --out /tmp/repro-{rec['seed']}\n\n"
        "The generator is pinned, so the seed gives the same program. Then reduce\n"
        "it (docs/FUZZING.md) and add the reduced program as a regression test.\n"
    )


def verdict(kind: str, out: Path, expect: int, dest: Path | None) -> int:
    backend, records = (csmith_records if kind == "csmith" else yarpgen_records)(out)
    seeds = sorted({r["seed"] for r in records if isinstance(r["seed"], int)})
    failures = [r for r in records if str(r["status"]).startswith("candidate-")]
    agreement = sum(r["status"] == "agreement" for r in records)
    other = len(records) - agreement - len(failures)
    first, last = (seeds[0], seeds[-1]) if seeds else (0, 0)
    line = (f"- {kind} --backend {backend}: seeds {first}-{last} ({len(seeds)} with a result): "
            f"{agreement} agreement, {len(failures)} candidate failures, {other} not comparable")
    problems = []
    if failures:
        problems.append("failing seeds: " + ", ".join(f"{r['seed']} ({r['status']})" for r in failures))
    if len(seeds) < expect:
        problems.append(f"only {len(seeds)} of {expect} seeds have a result")
    text = line + "".join(f"\n  - **{p}**" for p in problems)
    print(text)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as f:
            f.write(text + "\n")
    if dest is not None:
        dest.mkdir(parents=True, exist_ok=True)
        for rec in failures:
            copy_failure(kind, backend, rec, dest)
    return 1 if problems else 0


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("seeds", help="print the night's first seed")
    s.add_argument("--date", help="YYYY-MM-DD (default: today, UTC)")
    v = sub.add_parser("verdict", help="summarise a campaign and collect its failures")
    v.add_argument("kind", choices=["csmith", "yarpgen"])
    v.add_argument("out", type=Path)
    v.add_argument("--expect", type=int, default=0, help="seeds that must have a result")
    v.add_argument("--dest", type=Path, help="copy failing seeds here")
    args = ap.parse_args(argv)
    if args.cmd == "seeds":
        day = (datetime.strptime(args.date, "%Y-%m-%d").date() if args.date
               else datetime.now(timezone.utc).date())
        print(f"date={day.isoformat()}")
        print(f"seed_start={seed_start(day)}")
        return 0
    return verdict(args.kind, args.out, args.expect, args.dest)


if __name__ == "__main__":
    sys.exit(main())
