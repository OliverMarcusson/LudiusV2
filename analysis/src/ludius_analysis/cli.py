"""Command-line interface for Ludius offline DFIR analysis (Spec §8)."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from .coverage import artifact_report
from .daybook import publish
from .filterability import filterability_report
from .ingest import ingest_ground_truth, ingest_timelines, open_db


def _print_json(data: dict[str, Any], out_path: Path | None) -> None:
    text = json.dumps(data, indent=2, sort_keys=False) + "\n"
    if out_path is not None:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)


def _parse_personas(raw: str | None) -> list[str]:
    if not raw:
        return []
    return [p.strip().lower() for p in raw.split(",") if p.strip()]


def cmd_ingest(args: argparse.Namespace) -> int:
    con = open_db(Path(args.db))
    try:
        timeline_rows = ingest_timelines(
            [Path(p) for p in args.timeline],
            con,
            table="timeline",
            parquet_out=Path(args.parquet) if args.parquet else None,
        )
        gt_rows = 0
        if args.logs:
            gt_rows = ingest_ground_truth([Path(p) for p in args.logs], con, table="ground_truth")
    finally:
        con.close()

    _print_json(
        {
            "db": str(args.db),
            "timeline_rows": timeline_rows,
            "ground_truth_rows": gt_rows,
            "parquet": str(args.parquet) if args.parquet else None,
        },
        Path(args.out) if args.out else None,
    )
    return 0


def cmd_coverage(args: argparse.Namespace) -> int:
    report = artifact_report(
        timeline_paths=[Path(p) for p in args.timeline],
        personas=_parse_personas(args.personas),
        log_paths=[Path(p) for p in (args.logs or [])],
        manifest_path=Path(args.manifest) if args.manifest else None,
        before_paths=[Path(p) for p in (args.before or [])],
        db_path=Path(args.db) if args.db else None,
        parquet_out=Path(args.parquet) if args.parquet else None,
    )
    _print_json(report, Path(args.out) if args.out else None)
    return 0


def cmd_filterability(args: argparse.Namespace) -> int:
    report = filterability_report(
        noise_paths=[Path(p) for p in args.noise],
        human_paths=[Path(p) for p in args.human],
        mode=args.mode,
        features_out=Path(args.features_out) if args.features_out else None,
        verified_human_baseline=bool(args.verified_human_baseline),
        session_gap_minutes=args.session_gap_minutes,
    )
    _print_json(report, Path(args.out) if args.out else None)
    return 0


def cmd_report(args: argparse.Namespace) -> int:
    out: dict[str, Any] = {}
    if args.timeline:
        out["artifacts"] = artifact_report(
            timeline_paths=[Path(p) for p in args.timeline],
            personas=_parse_personas(args.personas),
            log_paths=[Path(p) for p in (args.noise or [])],
            manifest_path=Path(args.manifest) if args.manifest else None,
            before_paths=[Path(p) for p in (args.before or [])],
            db_path=Path(args.db) if args.db else None,
            parquet_out=Path(args.parquet) if args.parquet else None,
        )
    if args.noise and args.human:
        out["filterability"] = filterability_report(
            noise_paths=[Path(p) for p in args.noise],
            human_paths=[Path(p) for p in args.human],
            mode=args.mode,
            features_out=Path(args.features_out) if args.features_out else None,
            verified_human_baseline=bool(args.verified_human_baseline),
            session_gap_minutes=args.session_gap_minutes,
        )
    if not out:
        raise SystemExit("report needs --timeline and/or (--noise and --human)")
    _print_json(out, Path(args.out) if args.out else None)
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="ludius-analysis",
        description="Ludius offline DFIR analysis pipeline (Plaso -> DuckDB + Polars + LightGBM).",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_ing = sub.add_parser(
        "ingest", help="Ingest psort timelines (and optional JSONL logs) into DuckDB."
    )
    p_ing.add_argument(
        "--timeline",
        action="append",
        required=True,
        help="psort dynamic or l2tcsv file (.csv/.csv.gz)",
    )
    p_ing.add_argument("--logs", action="append", default=[], help="Ludius ground-truth JSONL log")
    p_ing.add_argument("--db", required=True, help="Output DuckDB database path")
    p_ing.add_argument("--parquet", help="Optional ZSTD Parquet export path for the timeline table")
    p_ing.add_argument("--out", help="Write JSON summary to file instead of stdout")
    p_ing.set_defaults(func=cmd_ingest)

    p_cov = sub.add_parser(
        "coverage", help="Run DuckDB artifact coverage and scenario survival checks."
    )
    p_cov.add_argument(
        "--timeline", action="append", required=True, help="After-run psort timeline CSV"
    )
    p_cov.add_argument(
        "--personas", required=True, help="Comma-separated persona usernames (e.g. aberg,lnord)"
    )
    p_cov.add_argument(
        "--logs",
        action="append",
        default=[],
        help="Ground-truth JSONL logs for persona-hour volume",
    )
    p_cov.add_argument("--manifest", help="Scenario artifact survival manifest JSON")
    p_cov.add_argument(
        "--before", action="append", default=[], help="Optional before-run psort timeline CSV"
    )
    p_cov.add_argument("--db", help="Optional persistent DuckDB path")
    p_cov.add_argument("--parquet", help="Optional Parquet export path")
    p_cov.add_argument("--out", help="Write JSON report to file instead of stdout")
    p_cov.set_defaults(func=cmd_coverage)

    p_flt = sub.add_parser(
        "filterability", help="Run Polars + LightGBM + rule miner filterability test."
    )
    p_flt.add_argument(
        "--noise",
        action="append",
        required=True,
        help="Noise JSONL log or timeline CSV (repeatable)",
    )
    p_flt.add_argument(
        "--human",
        action="append",
        required=True,
        help="Human comparison JSONL log or timeline CSV (repeatable)",
    )
    p_flt.add_argument("--mode", choices=("logs", "timeline"), default="logs")
    p_flt.add_argument(
        "--features-out", help="Optional CSV or Parquet path to export extracted features"
    )
    p_flt.add_argument(
        "--verified-human-baseline",
        action="store_true",
        help="Mark comparison logs as verified human baseline",
    )
    p_flt.add_argument(
        "--session-gap-minutes",
        type=int,
        default=15,
        help="Inactivity gap for timeline session segmentation",
    )
    p_flt.add_argument("--out", help="Write JSON report to file instead of stdout")
    p_flt.set_defaults(func=cmd_filterability)

    p_rep = sub.add_parser(
        "report", help="Run combined coverage, survival, and filterability report."
    )
    p_rep.add_argument(
        "--timeline", action="append", default=[], help="After-run psort timeline CSV"
    )
    p_rep.add_argument(
        "--before", action="append", default=[], help="Optional before-run psort timeline CSV"
    )
    p_rep.add_argument("--manifest", help="Scenario artifact survival manifest JSON")
    p_rep.add_argument("--personas", default="", help="Comma-separated persona usernames")
    p_rep.add_argument(
        "--noise", action="append", default=[], help="Noise JSONL log or timeline CSV"
    )
    p_rep.add_argument(
        "--human", action="append", default=[], help="Human comparison JSONL log or timeline CSV"
    )
    p_rep.add_argument("--mode", choices=("logs", "timeline"), default="logs")
    p_rep.add_argument("--features-out", help="Optional CSV or Parquet path for extracted features")
    p_rep.add_argument("--verified-human-baseline", action="store_true")
    p_rep.add_argument("--session-gap-minutes", type=int, default=15)
    p_rep.add_argument("--db", help="Optional persistent DuckDB path")
    p_rep.add_argument("--parquet", help="Optional Parquet export path")
    p_rep.add_argument("--out", help="Write JSON report to file instead of stdout")
    p_rep.set_defaults(func=cmd_report)

    day = sub.add_parser("daybook", help="Publish a complete run's forensic report to Daybook")
    day.add_argument("--runs", required=True)
    day.add_argument("--date", required=True)
    day.add_argument("--timeline", action="append", required=True)
    day.add_argument("--before", action="append", default=[])
    day.add_argument("--manifest")
    day.add_argument("--previous", help="Earlier Daybook summary.json")
    day.add_argument("--human", action="append", default=[], help="Comparison log")
    day.add_argument("--verified-human-baseline", action="store_true")
    day.set_defaults(func=publish)

    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
