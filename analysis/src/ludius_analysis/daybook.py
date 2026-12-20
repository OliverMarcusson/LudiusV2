"""Publish a compact, run-bound summary alongside the full offline report."""

import json
from datetime import date
from pathlib import Path
from tempfile import NamedTemporaryFile

from .coverage import artifact_report
from .filterability import filterability_report


def publish(args):
    day = date.fromisoformat(args.date).isoformat()
    runs = Path(args.runs)
    logs = sorted((runs / "days").glob(f"{day}-*.jsonl"))
    if not logs:
        raise ValueError(f"No day logs for {day}")
    starts = {}
    for log in logs:
        user = log.stem[len(day) + 1 :]
        rows = [json.loads(line) for line in log.read_text(encoding="utf-8-sig").splitlines()]
        boundaries = [r for r in rows if r.get("event") in ("day_start", "day_end")]
        if (
            [r["event"] for r in boundaries] != ["day_start", "day_end"]
            or any(r["persona"] != user or r["date"] != day for r in boundaries)
        ):
            raise ValueError(f"Expected one complete matching day in {log}")
        starts[user] = boundaries[0]["host_ms"]
    report = artifact_report(
        timeline_paths=list(map(Path, args.timeline)),
        personas=starts,
        log_paths=logs,
        manifest_path=Path(args.manifest) if args.manifest else None,
        before_paths=list(map(Path, args.before)),
    )
    coverage = report["coverage"]
    if not coverage["rows"]:
        raise ValueError("No timeline evidence")
    previous = {}
    if args.previous:
        prior = json.loads(Path(args.previous).read_text(encoding="utf-8"))
        if prior["date"] >= day:
            raise ValueError("Comparison must precede this day")
        previous = prior["personas"]
    if args.human:
        report["comparison"] = filterability_report(
            noise_paths=logs,
            human_paths=list(map(Path, args.human)),
            verified_human_baseline=args.verified_human_baseline,
        )
    comparison = report.get("comparison", {})
    summary = {"date": day, "personas": {}}
    for user, evidence in coverage["personas"].items():
        old = previous.get(user)
        missing = evidence["missing"]
        summary["personas"][user] = {
            "start": starts[user],
            "missing": missing,
            "lostCoverage": sorted(set(missing) - set(old["missing"])) if old else None,
            "rate": coverage["volume"][user]["events_per_hour"],
            "survival": report["survival"]["pass"],
            "human": comparison.get("dataset", {}).get("human_baseline"),
            "auc": comparison.get("lightgbm", {}).get("held_out_roc_auc"),
        }
    folder = runs / "forensics" / day
    folder.mkdir(parents=True, exist_ok=True)
    for name, payload in (("report", report), ("summary", summary)):
        with NamedTemporaryFile("w", dir=folder, delete=False, encoding="utf-8") as tmp:
            json.dump(payload, tmp, indent=2, allow_nan=False)
        Path(tmp.name).replace(folder / f"{name}.json")
    print(folder / "summary.json")
    return 1 if report["survival"]["pass"] is False else 0
