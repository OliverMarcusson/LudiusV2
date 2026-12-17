"""Polars feature extraction for Spec §8.3 filterability analysis (logs and Plaso timelines)."""

from __future__ import annotations

import json
import math
import os
import re
from collections import Counter
from collections.abc import Iterable
from pathlib import Path
from typing import Any

import polars as pl

from .ingest import USER_TYPES, read_timeline_df

USER_TYPE_NAMES = tuple(name for name, _ in USER_TYPES)
PATH_RE = re.compile(r"(?:[A-Za-z]:\\|\\\\|/)[\w .\-\\/@()]+")
TOKEN_RE = re.compile(r"[a-z0-9]{2,}")

META_COLUMNS = ("label", "source", "line", "persona", "template", "status")


def _truthy_ms(val: object) -> int | None:
    if isinstance(val, bool) or val is None:
        return None
    if isinstance(val, (int, float)) and val != 0:
        return int(val)
    return None


def _step_ms(rec: dict[str, Any]) -> int:
    g = _truthy_ms(rec.get("guest_ms"))
    if g is not None:
        return g
    h = _truthy_ms(rec.get("host_ms"))
    return h if h is not None else 0


def _shannon_entropy(counts: Iterable[int]) -> float:
    vals = [c for c in counts if c > 0]
    total = sum(vals)
    if total <= 1 or len(vals) <= 1:
        return 0.0
    return -sum((c / total) * math.log2(c / total) for c in vals)


def _gap_stats(timestamps_ms: list[int]) -> tuple[float, float, float, float, float]:
    """Return (duration_s, mean_gap_s, median_gap_s, p90_gap_s, gap_cv)."""
    valid = [t for t in timestamps_ms if t != 0]
    if len(valid) < 2:
        return 0.0, 0.0, 0.0, 0.0, 0.0
    duration_s = max(0.0, (valid[-1] - valid[0]) / 1000.0)
    gaps = [(b - a) / 1000.0 for a, b in zip(valid, valid[1:], strict=False) if b > a]
    if not gaps:
        return duration_s, 0.0, 0.0, 0.0, 0.0
    gaps_sorted = sorted(gaps)
    n = len(gaps_sorted)
    mean_g = sum(gaps_sorted) / n
    median_g = (
        gaps_sorted[n // 2] if n % 2 == 1 else 0.5 * (gaps_sorted[n // 2 - 1] + gaps_sorted[n // 2])
    )
    p90_idx = min(n - 1, int(math.floor(0.9 * (n - 1))))
    p90_g = gaps_sorted[p90_idx]
    if n < 2 or mean_g == 0.0:
        cv = 0.0
    else:
        var = sum((x - mean_g) ** 2 for x in gaps_sorted) / n
        cv = math.sqrt(var) / mean_g
    return duration_s, mean_g, median_g, p90_g, cv


def _path_features(texts: Iterable[str]) -> tuple[int, float, int]:
    """Extract (path_mentions, mean_path_depth, unique_path_roots) from text fields."""
    paths: list[str] = []
    for text in texts:
        if not text:
            continue
        paths.extend(PATH_RE.findall(text))
    if not paths:
        return 0, 0.0, 0
    depths: list[int] = []
    roots: set[str] = set()
    for p in paths:
        parts = [seg.lower() for seg in re.split(r"[\\/]+", p) if seg]
        if not parts:
            continue
        depths.append(len(parts))
        roots.add("/".join(parts[: min(2, len(parts))]))
    mean_depth = sum(depths) / len(depths) if depths else 0.0
    return len(paths), mean_depth, len(roots)


def _within_source_max_jaccard(sources: list[str], token_sets: list[frozenset[str]]) -> list[float]:
    """Compute nearest-neighbor Jaccard similarity strictly within each source log (no leakage)."""
    by_source: dict[str, list[int]] = {}
    for idx, src in enumerate(sources):
        by_source.setdefault(src, []).append(idx)

    sims = [0.0] * len(sources)
    for indices in by_source.values():
        if len(indices) < 2:
            continue
        for i in indices:
            ti = token_sets[i]
            if not ti:
                continue
            best = 0.0
            for j in indices:
                if i == j:
                    continue
                tj = token_sets[j]
                if not tj:
                    continue
                inter = len(ti & tj)
                if inter == 0:
                    continue
                union = len(ti | tj)
                score = inter / union
                if score > best:
                    best = score
            sims[i] = round(best, 4)
    return sims


def common_root(paths: list[Path]) -> Path:
    """Compute common parent directory across resolved paths (matching metrics.rs::root_of)."""
    if not paths:
        return Path(".")
    parents = [str(Path(p).resolve().parent) for p in paths]
    return Path(os.path.commonpath(parents))


def rel_source(path: Path, root: Path) -> str:
    """Relative POSIX source identifier under root (matching metrics.rs::source)."""
    rel = Path(path).resolve().relative_to(root.resolve())
    return rel.as_posix()


def _load_log_instances(paths: list[Path], label: str, root: Path) -> list[dict[str, Any]]:
    instances: list[dict[str, Any]] = []
    for path in paths:
        src = rel_source(path, root)
        persona = ""
        cur: dict[str, Any] | None = None
        for line_no, raw_line in enumerate(Path(path).read_text(encoding="utf-8").splitlines(), 1):
            if not raw_line.strip():
                continue
            rec = json.loads(raw_line)
            p = rec.get("persona")
            if isinstance(p, str) and p:
                persona = p
            ev = rec.get("event")
            if ev == "task_start":
                subgoals = rec.get("subgoals")
                launch = str(subgoals[0]) if isinstance(subgoals, list) and subgoals else ""
                cur = {
                    "label": label,
                    "source": src,
                    "line": line_no,
                    "persona": persona,
                    "template": str(rec.get("task") or ""),
                    "launch": launch,
                    "status": "open",
                    "context": str(rec.get("context") or ""),
                    "steps": [],
                }
                instances.append(cur)
            elif ev == "task_end":
                if cur is not None:
                    cur["status"] = str(rec.get("status") or "")
                    cur = None
            elif ev == "step":
                if cur is not None:
                    cur["steps"].append(rec)
    return instances


def extract_log_features(
    noise_paths: Iterable[Path],
    human_paths: Iterable[Path] = (),
) -> pl.DataFrame:
    """Extract Spec §8.3 session features from ground-truth JSONL logs into a Polars DataFrame."""
    noise_list = [Path(p) for p in noise_paths]
    human_list = [Path(p) for p in human_paths]
    all_paths = noise_list + human_list
    if not all_paths:
        return pl.DataFrame()

    root = common_root(all_paths)
    instances = _load_log_instances(noise_list, "noise", root) + _load_log_instances(
        human_list, "human", root
    )
    if not instances:
        return pl.DataFrame()

    rows: list[dict[str, Any]] = []
    sources: list[str] = []
    token_sets: list[frozenset[str]] = []

    for inst in instances:
        steps: list[dict[str, Any]] = inst["steps"]
        ts = [_step_ms(s) for s in steps]
        valid_ts = [t for t in ts if t != 0]
        duration_s, mean_g, median_g, p90_g, gap_cv = _gap_stats(ts)
        hour_utc = (valid_ts[0] // 3_600_000) % 24 if valid_ts else -1

        processes = [str(s.get("process") or "") for s in steps]
        non_empty_procs = [p for p in processes if p]
        windows = [str(s.get("window") or "") for s in steps]
        actions = [str(s.get("action") or "") for s in steps]
        roles = [
            str((s.get("element") or {}).get("role") or "")
            if isinstance(s.get("element"), dict)
            else ""
            for s in steps
        ]
        el_names = [
            str((s.get("element") or {}).get("name") or "")
            if isinstance(s.get("element"), dict)
            else ""
            for s in steps
        ]

        action_tokens = [f"{a}:{r}" for a, r in zip(actions, roles, strict=True)]
        bigrams = [f"{a}->{b}" for a, b in zip(action_tokens, action_tokens[1:], strict=False)]
        bigram_unique_ratio = len(set(bigrams)) / len(bigrams) if bigrams else 1.0
        action_repeat_rate = (
            sum(1 for a, b in zip(action_tokens, action_tokens[1:], strict=False) if a == b)
            / max(len(action_tokens) - 1, 1)
            if len(action_tokens) > 1
            else 0.0
        )
        top_bigram = Counter(bigrams).most_common(1)[0][0] if bigrams else ""

        proc_switches = sum(1 for a, b in zip(processes, processes[1:], strict=False) if a != b)
        win_switches = sum(1 for a, b in zip(windows, windows[1:], strict=False) if a != b)
        denom = max(len(steps) - 1, 1)

        text_corpus = [inst["context"], *windows, *el_names]
        for s in steps:
            for k in ("text", "value", "path", "result"):
                v = s.get(k)
                if isinstance(v, str) and v:
                    text_corpus.append(v)

        path_mentions, mean_path_depth, unique_path_roots = _path_features(text_corpus)
        tokens = frozenset(TOKEN_RE.findall(" ".join(text_corpus).lower()))
        token_sets.append(tokens)
        sources.append(inst["source"])

        rows.append(
            {
                "label": inst["label"],
                "source": inst["source"],
                "line": inst["line"],
                "persona": inst["persona"],
                "template": inst["template"],
                "status": inst["status"],
                # Timing features
                "steps": len(steps),
                "duration_s": round(duration_s, 3),
                "mean_gap_s": round(mean_g, 3),
                "median_gap_s": round(median_g, 3),
                "p90_gap_s": round(p90_g, 3),
                "gap_cv": round(gap_cv, 4),
                "hour_utc": hour_utc,
                # Process tree & window shape
                "process": processes[0] if processes else "",
                "unique_processes": len(set(non_empty_procs)),
                "process_switch_rate": round(proc_switches / denom, 4),
                "window_switch_rate": round(win_switches / denom, 4),
                "process_entropy": round(_shannon_entropy(Counter(non_empty_procs).values()), 4),
                # Launch & opening action
                "launch": inst["launch"],
                "first_action": actions[0] if actions else "",
                # Action n-grams
                "action_entropy": round(_shannon_entropy(Counter(action_tokens).values()), 4),
                "bigram_unique_ratio": round(bigram_unique_ratio, 4),
                "action_repeat_rate": round(action_repeat_rate, 4),
                "top_action_bigram": top_bigram,
                # File locations
                "path_mentions": path_mentions,
                "mean_path_depth": round(mean_path_depth, 3),
                "unique_path_roots": unique_path_roots,
            }
        )

    sims = _within_source_max_jaccard(sources, token_sets)
    for row, sim in zip(rows, sims, strict=True):
        row["max_content_sim"] = sim

    return pl.DataFrame(rows)


def extract_timeline_features(
    noise_timelines: Iterable[Path],
    human_timelines: Iterable[Path] = (),
    session_gap_minutes: int = 15,
) -> pl.DataFrame:
    """Segment Plaso timelines into persona activity sessions and extract Polars features."""
    noise_list = [Path(p) for p in noise_timelines]
    human_list = [Path(p) for p in human_timelines]
    all_paths = noise_list + human_list
    if not all_paths:
        return pl.DataFrame()

    root = common_root(all_paths)
    frames: list[pl.DataFrame] = []
    for label, paths in (("noise", noise_list), ("human", human_list)):
        for p in paths:
            df = read_timeline_df(p)
            if df.height == 0:
                continue
            src = rel_source(p, root)
            df = df.filter(
                (pl.col("artifact_scope") != "host")
                & (pl.col("account") != "")
                & pl.col("time_utc").is_not_null()
            ).with_columns(
                pl.lit(label).alias("label"),
                pl.lit(src).alias("source"),
            )
            if df.height > 0:
                frames.append(df)

    if not frames:
        return pl.DataFrame()

    combined = pl.concat(frames, how="vertical").sort(["source", "account", "time_utc"])
    gap_us = session_gap_minutes * 60 * 1_000_000
    segmented = combined.with_columns(
        (
            (pl.col("time_utc").diff().over(["source", "account"]).dt.total_microseconds() > gap_us)
            .fill_null(True)
            .cast(pl.Int64)
            .cum_sum()
            .over(["source", "account"])
        ).alias("session_id")
    )

    rows: list[dict[str, Any]] = []
    sources: list[str] = []
    token_sets: list[frozenset[str]] = []

    for (label, source, account, session_id), grp in segmented.group_by(
        ["label", "source", "account", "session_id"], maintain_order=True
    ):
        ts_ms = [int(dt.timestamp() * 1000) for dt in grp["time_utc"].to_list()]
        duration_s, mean_g, median_g, p90_g, gap_cv = _gap_stats(ts_ms)
        first_dt = grp["time_utc"][0]
        hour_utc = first_dt.hour if first_dt is not None else -1

        parsers = [p for p in grp["parser"].to_list() if p]
        parser_counts = Counter(parsers)
        primary_parser = parser_counts.most_common(1)[0][0] if parser_counts else ""

        art_types = [t for t in grp["artifact_type"].to_list() if t]
        type_counts = Counter(art_types)
        primary_art = type_counts.most_common(1)[0][0] if type_counts else ""

        display_names = grp["display_name"].to_list()
        messages = grp["message"].to_list()
        path_mentions, mean_path_depth, unique_path_roots = _path_features(display_names)

        msg_tokens = frozenset(TOKEN_RE.findall(" ".join(messages).lower()))
        token_sets.append(msg_tokens)
        sources.append(str(source))

        n_events = grp.height
        row: dict[str, Any] = {
            "label": str(label),
            "source": str(source),
            "line": int(session_id),
            "persona": str(account),
            "template": "timeline_session",
            "status": "observed",
            "events": n_events,
            "duration_s": round(duration_s, 3),
            "mean_gap_s": round(mean_g, 3),
            "median_gap_s": round(median_g, 3),
            "p90_gap_s": round(p90_g, 3),
            "gap_cv": round(gap_cv, 4),
            "hour_utc": hour_utc,
            "unique_parsers": len(parser_counts),
            "parser_entropy": round(_shannon_entropy(parser_counts.values()), 4),
            "primary_parser": primary_parser,
            "artifact_type_entropy": round(_shannon_entropy(type_counts.values()), 4),
            "primary_artifact_type": primary_art,
            "path_mentions": path_mentions,
            "mean_path_depth": round(mean_path_depth, 3),
            "unique_path_roots": unique_path_roots,
        }
        for kind in USER_TYPE_NAMES:
            row[f"ratio_{kind}"] = round(type_counts.get(kind, 0) / n_events, 4)
        rows.append(row)

    sims = _within_source_max_jaccard(sources, token_sets)
    for row, sim in zip(rows, sims, strict=True):
        row["max_content_sim"] = sim

    return pl.DataFrame(rows)
