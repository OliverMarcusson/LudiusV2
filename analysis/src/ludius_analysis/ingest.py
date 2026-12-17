"""Plaso (psort dynamic CSV / l2tcsv) and ground-truth JSONL ingest into DuckDB via Polars."""

from __future__ import annotations

import json
import re
import tempfile
from collections.abc import Iterable
from datetime import UTC, datetime
from pathlib import Path
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError

import duckdb
import polars as pl

DYNAMIC_REQUIRED = ("datetime", "parser", "display_name", "message")
L2T_REQUIRED = ("date", "time", "timezone", "MACB", "user", "host", "desc", "filename", "format")
L2T_RENAME = {
    "desc": "message",
    "filename": "display_name",
    "format": "parser",
    "sourcetype": "source_long",
}
MATCH_FIELDS = ("display_name", "message", "parser", "source_long", "user", "host")

USER_TYPES: tuple[tuple[str, re.Pattern[str]], ...] = tuple(
    (name, re.compile(pattern, re.IGNORECASE))
    for name, pattern in (
        ("jump_list", r"automatic_destinations|custom_destinations"),
        ("userassist", r"userassist"),
        ("shellbags", r"bagmru|shellbag"),
        ("office_mru", r"office_mru"),
        ("mail", r"outlook|\bpst\b|\bost\b|mail"),
        ("browser_history", r"history|webcache"),
        ("lnk", r"(^|/)lnk\b"),
    )
)
HOST_TYPES: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("prefetch", re.compile(r"prefetch", re.IGNORECASE)),
)
PROFILE_RE = re.compile(r"[\\/]Users[\\/]([^\\/]+)[\\/]", re.IGNORECASE)

TIMELINE_SCHEMA: dict[str, pl.DataType] = {
    "time_utc": pl.Datetime(time_unit="us", time_zone="UTC"),
    "parser": pl.String,
    "source_long": pl.String,
    "message": pl.String,
    "display_name": pl.String,
    "user": pl.String,
    "host": pl.String,
    "account": pl.String,
    "artifact_scope": pl.String,
    "artifact_type": pl.String,
    "source_file": pl.String,
}


def _clean_cell(val: str | None) -> str:
    if not val:
        return ""
    s = val.strip()
    if len(s) > 2 and s[0] == "'" and s[1] in "=+-@":
        s = s[1:]
    return "" if s == "-" else s


def _parse_time_dynamic(val: str) -> datetime | None:
    if not val or val.startswith("0000-00-00") or val == "Invalid":
        return None
    try:
        dt = datetime.fromisoformat(val)
    except ValueError:
        return None
    if dt.tzinfo is None:
        return None
    return dt.astimezone(UTC)


def _parse_time_l2t(date_s: str, time_s: str, zone_s: str) -> datetime | None:
    if date_s in ("", "00/00/0000") or time_s in ("", "--:--:--"):
        return None
    try:
        naive = datetime.strptime(f"{date_s} {time_s}", "%m/%d/%Y %H:%M:%S")
    except ValueError:
        return None
    if zone_s.upper() == "UTC":
        return naive.replace(tzinfo=UTC)
    try:
        tz = ZoneInfo(zone_s)
    except (ZoneInfoNotFoundError, KeyError, ValueError):
        return None
    return naive.replace(tzinfo=tz).astimezone(UTC)


def classify_artifact(parser: str, source_long: str) -> tuple[str, str]:
    """Return (scope, kind) matching crates/ludius/src/artifacts.rs."""
    chain = f"{parser} {source_long}"
    for scope, table in (("host", HOST_TYPES), ("user", USER_TYPES)):
        for name, rx in table:
            if rx.search(chain):
                return scope, name
    return "", ""


def extract_account(user: str, display_name: str, message: str) -> str:
    """Resolve persona account name from explicit user column or Windows profile path."""
    if user:
        return user.rsplit("\\", 1)[-1].lower()
    for text in (display_name, message):
        m = PROFILE_RE.search(text)
        if m:
            return m.group(1).lower()
    return ""


def read_timeline_df(path: Path) -> pl.DataFrame:
    """Read a psort dynamic CSV or l2tcsv file (plain or .gz) into a normalized Polars DataFrame."""
    raw = pl.read_csv(
        path,
        infer_schema_length=0,
        null_values=[],
        truncate_ragged_lines=False,
    )
    rename_bom = {c: c.lstrip("\ufeff") for c in raw.columns if c.startswith("\ufeff")}
    if rename_bom:
        raw = raw.rename(rename_bom)

    header = set(raw.columns)
    if all(req in header for req in DYNAMIC_REQUIRED):
        is_l2t = False
    elif all(req in header for req in L2T_REQUIRED):
        is_l2t = True
    else:
        sorted_header = sorted(raw.columns)
        raise ValueError(
            f"{path}: unsupported header {sorted_header!r}; "
            f"expected psort dynamic {list(DYNAMIC_REQUIRED)!r} or l2tcsv {list(L2T_REQUIRED)!r}"
        )

    if raw.height == 0:
        return pl.DataFrame(schema=TIMELINE_SCHEMA)

    # Clean every column once in Polars expressions.
    cleaned_exprs = []
    for col in raw.columns:
        s = pl.col(col).fill_null("").str.strip_chars()
        s = pl.when(s.str.len_bytes() > 2).then(s.str.replace(r"^'([=+\-@])", "${1}")).otherwise(s)
        s = pl.when(s == "-").then(pl.lit("")).otherwise(s).alias(col)
        cleaned_exprs.append(s)
    df = raw.select(cleaned_exprs)

    if is_l2t:
        times = [
            _parse_time_l2t(d, t, z)
            for d, t, z in zip(
                df["date"].to_list(),
                df["time"].to_list(),
                df["timezone"].to_list(),
                strict=True,
            )
        ]
        renames = {
            old: new
            for old, new in L2T_RENAME.items()
            if old in df.columns and new not in df.columns
        }
        if renames:
            df = df.rename(renames)
    else:
        times = [_parse_time_dynamic(v) for v in df["datetime"].to_list()]

    def col_vals(name: str) -> list[str]:
        return df[name].to_list() if name in df.columns else [""] * df.height

    def coalesce_vals(primary: str, fallback: str) -> list[str]:
        a = col_vals(primary)
        b = col_vals(fallback)
        return [x if x else y for x, y in zip(a, b, strict=True)]

    parsers = col_vals("parser")
    source_longs = col_vals("source_long")
    messages = col_vals("message")
    display_names = coalesce_vals("display_name", "filename")
    users = coalesce_vals("username", "user")
    hosts = coalesce_vals("hostname", "host")

    accounts = [
        extract_account(u, dn, msg)
        for u, dn, msg in zip(users, display_names, messages, strict=True)
    ]
    classified = [classify_artifact(p, sl) for p, sl in zip(parsers, source_longs, strict=True)]
    scopes = [c[0] for c in classified]
    types = [c[1] for c in classified]

    return pl.DataFrame(
        {
            "time_utc": pl.Series("time_utc", times, dtype=pl.Datetime("us", "UTC")),
            "parser": pl.Series("parser", parsers, dtype=pl.String),
            "source_long": pl.Series("source_long", source_longs, dtype=pl.String),
            "message": pl.Series("message", messages, dtype=pl.String),
            "display_name": pl.Series("display_name", display_names, dtype=pl.String),
            "user": pl.Series("user", users, dtype=pl.String),
            "host": pl.Series("host", hosts, dtype=pl.String),
            "account": pl.Series("account", accounts, dtype=pl.String),
            "artifact_scope": pl.Series("artifact_scope", scopes, dtype=pl.String),
            "artifact_type": pl.Series("artifact_type", types, dtype=pl.String),
            "source_file": pl.Series("source_file", [path.name] * df.height, dtype=pl.String),
        },
        schema=TIMELINE_SCHEMA,
    )


def _write_df_to_duckdb(con: duckdb.DuckDBPyConnection, table: str, df: pl.DataFrame) -> None:
    """Load a Polars DataFrame into DuckDB via native Parquet (no pyarrow required)."""
    with tempfile.NamedTemporaryFile(suffix=".parquet", delete=False) as tmp:
        tmp_path = Path(tmp.name)
    try:
        df.write_parquet(tmp_path)
        escaped = str(tmp_path).replace("'", "''")
        con.execute(
            f"CREATE OR REPLACE TABLE \"{table}\" AS SELECT * FROM read_parquet('{escaped}')"
        )
    finally:
        tmp_path.unlink(missing_ok=True)


def ingest_timelines(
    paths: Iterable[Path],
    con: duckdb.DuckDBPyConnection,
    table: str = "timeline",
    parquet_out: Path | None = None,
) -> int:
    """Ingest one or more psort timelines into a DuckDB table (and optional Parquet file)."""
    frames = [read_timeline_df(Path(p)) for p in paths]
    combined = pl.concat(frames, how="vertical") if frames else pl.DataFrame(schema=TIMELINE_SCHEMA)
    _write_df_to_duckdb(con, table, combined)
    if parquet_out is not None:
        parquet_out.parent.mkdir(parents=True, exist_ok=True)
        escaped = str(parquet_out).replace("'", "''")
        con.execute(f"COPY \"{table}\" TO '{escaped}' (FORMAT PARQUET, COMPRESSION ZSTD)")
    return combined.height


def _truthy_ms(val: object) -> int | None:
    if isinstance(val, bool) or val is None:
        return None
    if isinstance(val, (int, float)) and val != 0:
        return int(val)
    return None


def _ms_to_utc(ms: int | None) -> datetime | None:
    if ms is None:
        return None
    return datetime.fromtimestamp(ms / 1000.0, tz=UTC)


def persona_windows(log_paths: Iterable[Path]) -> dict[str, list[tuple[datetime, datetime]]]:
    """Compute [min, max] UTC windows per persona per log file (matches artifacts.rs)."""
    out: dict[str, list[tuple[datetime, datetime]]] = {}
    for path in log_paths:
        persona = ""
        ts: list[int] = []
        for raw_line in Path(path).read_text(encoding="utf-8").splitlines():
            if not raw_line.strip():
                continue
            rec = json.loads(raw_line)
            p = rec.get("persona")
            if isinstance(p, str) and p:
                persona = p
            ms = _truthy_ms(rec.get("guest_ms"))
            if ms is None:
                ms = _truthy_ms(rec.get("host_ms"))
            if ms is not None:
                ts.append(ms)
        if persona and len(ts) > 1:
            out.setdefault(persona.lower(), []).append(
                (
                    datetime.fromtimestamp(min(ts) / 1000.0, tz=UTC),
                    datetime.fromtimestamp(max(ts) / 1000.0, tz=UTC),
                )
            )
    return out


def ingest_ground_truth(
    log_paths: Iterable[Path],
    con: duckdb.DuckDBPyConnection,
    table: str = "ground_truth",
) -> int:
    """Ingest Ludius ground-truth JSONL files into DuckDB for timeline joins and auditing."""
    rows: list[dict[str, object]] = []
    for path in log_paths:
        p = Path(path)
        persona = ""
        vm = ""
        task = ""
        for idx, raw_line in enumerate(p.read_text(encoding="utf-8").splitlines(), start=1):
            if not raw_line.strip():
                continue
            rec = json.loads(raw_line)
            if isinstance(rec.get("persona"), str) and rec["persona"]:
                persona = rec["persona"]
            if isinstance(rec.get("vm"), str) and rec["vm"]:
                vm = rec["vm"]
            if isinstance(rec.get("task"), str) and rec["task"]:
                task = rec["task"]
            elif isinstance(rec.get("template"), str) and rec["template"]:
                task = rec["template"]

            guest_ms = _truthy_ms(rec.get("guest_ms"))
            host_ms = _truthy_ms(rec.get("host_ms"))
            ts_ms = guest_ms if guest_ms is not None else host_ms
            el = rec.get("element") if isinstance(rec.get("element"), dict) else {}
            rows.append(
                {
                    "source": p.name,
                    "line": idx,
                    "persona": persona,
                    "vm": vm,
                    "event": str(rec.get("event") or ""),
                    "task": task,
                    "subgoal": str(rec.get("subgoal") or ""),
                    "status": str(rec.get("status") or ""),
                    "action": str(rec.get("action") or ""),
                    "process": str(rec.get("process") or ""),
                    "window": str(rec.get("window") or ""),
                    "element_role": str(el.get("role") or ""),
                    "element_name": str(el.get("name") or ""),
                    "reason": str(rec.get("reason") or ""),
                    "host_ms": host_ms,
                    "guest_ms": guest_ms,
                    "time_utc": _ms_to_utc(ts_ms),
                }
            )

    schema: dict[str, pl.DataType] = {
        "source": pl.String,
        "line": pl.Int64,
        "persona": pl.String,
        "vm": pl.String,
        "event": pl.String,
        "task": pl.String,
        "subgoal": pl.String,
        "status": pl.String,
        "action": pl.String,
        "process": pl.String,
        "window": pl.String,
        "element_role": pl.String,
        "element_name": pl.String,
        "reason": pl.String,
        "host_ms": pl.Int64,
        "guest_ms": pl.Int64,
        "time_utc": pl.Datetime("us", "UTC"),
    }
    df = pl.DataFrame(rows, schema=schema) if rows else pl.DataFrame(schema=schema)
    _write_df_to_duckdb(con, table, df)
    return df.height


def open_db(db_path: Path | None = None) -> duckdb.DuckDBPyConnection:
    """Open a persistent or in-memory DuckDB connection."""
    if db_path is None:
        return duckdb.connect(":memory:")
    db_path.parent.mkdir(parents=True, exist_ok=True)
    return duckdb.connect(str(db_path))
