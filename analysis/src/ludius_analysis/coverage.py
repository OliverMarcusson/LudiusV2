"""DuckDB-backed forensic artifact coverage and scenario survival checks (Spec §8)."""

from __future__ import annotations

import json
import re
from collections.abc import Iterable
from pathlib import Path
from typing import Any

import duckdb

from .ingest import MATCH_FIELDS, USER_TYPES, ingest_timelines, open_db, persona_windows

USER_TYPE_NAMES = tuple(name for name, _ in USER_TYPES)


def coverage_from_db(
    con: duckdb.DuckDBPyConnection,
    personas: Iterable[str],
    log_paths: Iterable[Path] = (),
    table: str = "timeline",
) -> dict[str, Any]:
    """Compute per-persona coverage, host artifacts, volume, and attribution stats via DuckDB."""
    persona_list = [p.lower() for p in personas]
    persona_set = set(persona_list)
    windows = persona_windows(log_paths)

    total_rows = int(con.execute(f'SELECT COUNT(*) FROM "{table}"').fetchone()[0])

    # Host-scoped artifacts (e.g., Prefetch).
    host_types: dict[str, dict[str, int]] = {}
    for host, kind, cnt in con.execute(
        f"""
        SELECT COALESCE(NULLIF(host, ''), 'unknown host') AS h, artifact_type, COUNT(*)
        FROM "{table}"
        WHERE artifact_scope = 'host'
        GROUP BY h, artifact_type
        ORDER BY h, artifact_type
        """
    ).fetchall():
        host_types.setdefault(host, {})[kind] = int(cnt)

    # Unattributed rows (non-host rows with empty account).
    unattributed = int(
        con.execute(
            f"""
            SELECT COUNT(*) FROM "{table}"
            WHERE artifact_scope != 'host' AND account = ''
            """
        ).fetchone()[0]
    )

    # Per-account artifact type counts for non-host rows.
    per_persona_types: dict[str, dict[str, int]] = {p: {} for p in persona_list}
    for acct, kind, cnt in con.execute(
        f"""
        SELECT account, artifact_type, COUNT(*)
        FROM "{table}"
        WHERE artifact_scope != 'host' AND account != '' AND artifact_type != ''
        GROUP BY account, artifact_type
        ORDER BY account, artifact_type
        """
    ).fetchall():
        if acct in persona_set:
            per_persona_types[acct][kind] = int(cnt)

    # Unmapped accounts (non-host rows whose account is not in the expected persona list).
    unmapped: dict[str, int] = {}
    for acct, cnt in con.execute(
        f"""
        SELECT account, COUNT(*)
        FROM "{table}"
        WHERE artifact_scope != 'host' AND account != ''
        GROUP BY account
        ORDER BY account
        """
    ).fetchall():
        if acct not in persona_set:
            unmapped[acct] = int(cnt)

    # Untimed rows among mapped persona accounts.
    untimed = 0
    if persona_list:
        placeholders = ", ".join(["?"] * len(persona_list))
        untimed = int(
            con.execute(
                f"""
                SELECT COUNT(*) FROM "{table}"
                WHERE artifact_scope != 'host'
                  AND account IN ({placeholders})
                  AND time_utc IS NULL
                """,
                persona_list,
            ).fetchone()[0]
        )

    # Events per persona within ground-truth log windows.
    volume: dict[str, dict[str, Any]] = {}
    for p in persona_list:
        ws = windows.get(p)
        if not ws:
            volume[p] = {
                "events_per_hour": None,
                "reason": "no ground-truth log span for this persona",
            }
            continue
        hours = sum((b - a).total_seconds() for a, b in ws) / 3600.0
        if hours == 0.0:
            volume[p] = {
                "events_per_hour": None,
                "reason": "no ground-truth log span for this persona",
            }
            continue
        clauses = " OR ".join(["(time_utc >= ? AND time_utc <= ?)"] * len(ws))
        params: list[Any] = [p]
        for a, b in ws:
            params.extend([a, b])
        ev_count = int(
            con.execute(
                f"""
                SELECT COUNT(*) FROM "{table}"
                WHERE artifact_scope != 'host'
                  AND account = ?
                  AND time_utc IS NOT NULL
                  AND ({clauses})
                """,
                params,
            ).fetchone()[0]
        )
        volume[p] = {
            "events": ev_count,
            "hours": round(hours, 2),
            "events_per_hour": round(ev_count / hours, 1),
        }

    # Top parsers summary (useful for inspecting multi-GB Plaso super-timelines).
    top_parsers = {
        parser: int(cnt)
        for parser, cnt in con.execute(
            f"""
            SELECT parser, COUNT(*) AS c
            FROM "{table}"
            WHERE parser != ''
            GROUP BY parser
            ORDER BY c DESC, parser ASC
            LIMIT 20
            """
        ).fetchall()
    }

    personas_out = {
        p: {
            "types": per_persona_types[p],
            "missing": [name for name in USER_TYPE_NAMES if name not in per_persona_types[p]],
        }
        for p in persona_list
    }

    return {
        "personas": personas_out,
        "host_types": host_types,
        "volume": volume,
        "unmapped_accounts": unmapped,
        "unattributed_rows": unattributed,
        "untimed_rows": untimed,
        "rows": total_rows,
        "top_parsers": top_parsers,
    }


def _count_matching_rows(
    con: duckdb.DuckDBPyConnection,
    table: str,
    criteria: dict[str, str],
) -> int:
    """Count rows matching all regex criteria (case-insensitive) via DuckDB RE2."""
    predicates = []
    params: list[str] = []
    for field, pattern in criteria.items():
        # Validate regex compilation upfront so bad regexes fail clearly.
        re.compile(pattern)
        predicates.append(f"regexp_matches(\"{field}\", ?, 'i')")
        params.append(pattern)
    where_sql = " AND ".join(predicates)
    return int(
        con.execute(f'SELECT COUNT(*) FROM "{table}" WHERE {where_sql}', params).fetchone()[0]
    )


def survival_from_db(
    con: duckdb.DuckDBPyConnection,
    manifest: list[dict[str, Any]],
    after_table: str = "timeline",
    before_table: str | None = None,
) -> dict[str, Any]:
    """Check scenario artifact survival in DuckDB (semantic parity with artifacts.rs)."""
    allowed = set(MATCH_FIELDS)
    out: list[dict[str, Any]] = []

    for entry in manifest:
        art_id = entry.get("id", "?")
        crit = entry.get("match")
        if not isinstance(crit, dict):
            crit = {}
        bad = sorted(k for k in crit if k not in allowed)
        odd = sorted(k for k, v in crit.items() if not isinstance(v, str))
        if not crit or bad or odd:
            if bad:
                why = f"unknown match fields {bad!r}"
            elif odd:
                why = f"match fields are not strings {odd!r}"
            else:
                why = "no match criteria"
            out.append({"id": art_id, "status": "unknown", "reason": why})
            continue

        now = _count_matching_rows(con, after_table, crit)
        if before_table is None:
            status = "present" if now > 0 else "missing"
            reason = ""
        else:
            was = _count_matching_rows(con, before_table, crit)
            if was == 0:
                status = "unknown"
                reason = "not found in the before export"
            else:
                status = "survived" if now > 0 else "lost"
                reason = f"{was} rows before, {now} after"

        row: dict[str, Any] = {"id": art_id, "status": status, "rows_after": now}
        if reason:
            row["reason"] = reason
        out.append(row)

    statuses = {a["status"] for a in out}
    if not out or ("lost" not in statuses and "missing" not in statuses and "unknown" in statuses):
        verdict: bool | None = None
    else:
        verdict = "lost" not in statuses and "missing" not in statuses

    basis = "manifest only (no before export)" if before_table is None else "before/after exports"
    return {"artifacts": out, "pass": verdict, "basis": basis}


def artifact_report(
    timeline_paths: Iterable[Path],
    personas: Iterable[str],
    log_paths: Iterable[Path] = (),
    manifest_path: Path | None = None,
    before_paths: Iterable[Path] = (),
    db_path: Path | None = None,
    parquet_out: Path | None = None,
) -> dict[str, Any]:
    """Run full Plaso -> DuckDB coverage and survival report."""
    con = open_db(db_path)
    try:
        ingest_timelines(timeline_paths, con, table="timeline", parquet_out=parquet_out)
        result: dict[str, Any] = {
            "coverage": coverage_from_db(
                con, personas=personas, log_paths=log_paths, table="timeline"
            )
        }
        if manifest_path is None:
            result["survival"] = {"pass": None, "reason": "no scenario manifest given"}
        else:
            manifest = json.loads(Path(manifest_path).read_text(encoding="utf-8"))
            before_list = list(before_paths)
            before_table: str | None = None
            if before_list:
                ingest_timelines(before_list, con, table="timeline_before")
                before_table = "timeline_before"
            result["survival"] = survival_from_db(
                con,
                manifest=manifest,
                after_table="timeline",
                before_table=before_table,
            )
        return result
    finally:
        con.close()
