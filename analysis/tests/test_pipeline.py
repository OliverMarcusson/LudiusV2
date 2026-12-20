"""End-to-end tests for Ludius offline analysis (Plaso -> DuckDB + Polars + LightGBM)."""

from __future__ import annotations

import gzip
import json
import random
from pathlib import Path

import duckdb
import polars as pl
import pytest

from ludius_analysis.cli import main as cli_main
from ludius_analysis.coverage import artifact_report
from ludius_analysis.features import extract_timeline_features
from ludius_analysis.filterability import filterability_report
from ludius_analysis.ingest import ingest_ground_truth, open_db, read_timeline_df

DYN_HEADER = "datetime,timestamp_desc,source,source_long,message,parser,display_name,tag\n"
L2T_HEADER = (
    "date,time,timezone,MACB,source,sourcetype,type,user,host,short,desc,version,"
    "filename,inode,notes,format,extra\n"
)


def _l2t_row(
    *,
    date: str = "10/27/2026",
    time_s: str = "09:00:00",
    tz: str = "UTC",
    user: str = "-",
    host: str = "HOST1",
    desc: str = "msg",
    filename: str = "NTFS:\\x",
    fmt: str = "filestat",
    sourcetype: str = "File stat",
) -> str:
    return (
        f"{date},{time_s},{tz},M...,REG,{sourcetype},Last Written,{user},{host},"
        f"s,{desc},2,{filename},-,-,{fmt},-"
    )


def _write_log(path: Path, persona: str, tasks: list[dict]) -> Path:
    lines: list[str] = [
        json.dumps({"event": "day_start", "host_ms": 1_793_088_000_000, "persona": persona})
    ]
    for task in tasks:
        lines.append(
            json.dumps(
                {
                    "event": "task_start",
                    "persona": persona,
                    "task": task["template"],
                    "subgoals": [task["launch"]],
                    "context": task.get("context", ""),
                }
            )
        )
        t_ms = task["start_ms"]
        for step in task["steps"]:
            lines.append(
                json.dumps(
                    {
                        "event": "step",
                        "persona": persona,
                        "guest_ms": t_ms,
                        "action": step["action"],
                        "process": step["process"],
                        "window": step.get("window", f"{step['process']} - Work"),
                        "element": {
                            "role": step.get("role", "Button"),
                            "name": step.get("el", "OK"),
                        },
                        "path": step.get("path", ""),
                    }
                )
            )
            t_ms += int(step.get("gap_ms", 1500))
        lines.append(json.dumps({"event": "task_end", "persona": persona, "status": "done"}))
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return path


def test_coverage_volume_and_unmapped_parity_with_rust(tmp_path: Path) -> None:
    """Matches crates/ludius/src/artifacts.rs::tests::coverage_volume_and_unmapped."""

    def t(m: int) -> str:
        return f"2026-10-27T08:{m:02d}:00.000000+00:00"

    after = tmp_path / "after.csv"
    after.write_text(
        DYN_HEADER
        + "\n".join(
            [
                f"{t(10)},Executed,REG,UserAssist,'-run notepad,"
                r"winreg/userassist,NTFS:\Users\aberg\NTUSER.DAT,-",
                f"{t(11)},Creation Time,LNK,Windows Shortcut,note,"
                r"lnk,NTFS:\Users\Aberg\AppData\Recent\n.lnk,-",
                f"{t(12)},Executed,PE,Prefetch,NOTEPAD.EXE,"
                r"prefetch,NTFS:\Windows\Prefetch\NOTEPAD.EXE-1.pf,-",
                f"{t(13)},Creation Time,LNK,Windows Shortcut,x,"
                r"lnk,NTFS:\Users\bob\Desktop\x.lnk,-",
                f"{t(14)},Modified,FILE,File stat,y,"
                r"filestat,NTFS:\Windows\System32\y.dll,-",
                "0000-00-00T00:00:00.000000+00:00,Not a time,LNK,Windows Shortcut,z,"
                r"lnk,NTFS:\Users\aberg\z.lnk,-",
                f"{t(59)},Creation Time,LNK,Windows Shortcut,late,"
                r"lnk,NTFS:\Users\aberg\late.lnk,-",
            ]
        )
        + "\n",
        encoding="utf-8",
    )
    t0 = 1_793_088_000_000
    log = tmp_path / "day.jsonl"
    log.write_text(
        json.dumps({"event": "day_start", "host_ms": t0, "persona": "aberg"})
        + "\n"
        + json.dumps({"event": "day_end", "host_ms": t0 + 30 * 60_000, "persona": "aberg"})
        + "\n",
        encoding="utf-8",
    )

    db_file = tmp_path / "range.duckdb"
    pq_file = tmp_path / "timeline.parquet"
    report = artifact_report(
        [after],
        personas=["aberg", "lnord"],
        log_paths=[log],
        db_path=db_file,
        parquet_out=pq_file,
    )
    cov = report["coverage"]
    assert cov["personas"]["aberg"]["types"] == {"lnk": 3, "userassist": 1}
    assert "shellbags" in cov["personas"]["aberg"]["missing"]
    assert cov["personas"]["lnord"]["types"] == {}
    assert cov["host_types"] == {"unknown host": {"prefetch": 1}}
    assert cov["unmapped_accounts"] == {"bob": 1}
    assert cov["unattributed_rows"] == 1
    assert cov["untimed_rows"] == 1
    assert cov["rows"] == 7
    assert cov["volume"]["aberg"] == {"events": 2, "hours": 0.5, "events_per_hour": 4.0}
    assert cov["volume"]["lnord"]["events_per_hour"] is None
    assert report["survival"]["pass"] is None

    # Verify persistent DuckDB and ZSTD Parquet export
    assert db_file.is_file()
    assert pq_file.is_file()
    assert pl.read_parquet(pq_file).height == 7
    con = duckdb.connect(str(db_file), read_only=True)
    try:
        assert con.execute("SELECT COUNT(*) FROM timeline").fetchone()[0] == 7
    finally:
        con.close()


def test_l2tcsv_gzip_and_survival_parity_with_rust(tmp_path: Path) -> None:
    """Matches crates/ludius/src/artifacts.rs::tests::l2tcsv_layout_and_survival plus .csv.gz."""
    before = tmp_path / "before.csv"
    before.write_text(
        L2T_HEADER
        + "\n".join(
            [
                _l2t_row(
                    desc="Run key evil.exe",
                    filename="NTFS:\\Windows\\config\\SOFTWARE",
                    fmt="winreg/run",
                ),
                _l2t_row(
                    desc="EVIL.EXE run",
                    filename="NTFS:\\Windows\\Prefetch\\EVIL.EXE-1.pf",
                    fmt="prefetch",
                ),
            ]
        )
        + "\n",
        encoding="utf-8",
    )
    after_gz = tmp_path / "after.csv.gz"
    after_text = (
        L2T_HEADER
        + "\n".join(
            [
                _l2t_row(
                    user="CORP\\aberg",
                    desc="bags",
                    filename="NTFS:\\x",
                    fmt="winreg/bagmru",
                    tz="Europe/Stockholm",
                ),
                _l2t_row(
                    desc="EVIL.EXE run",
                    filename="NTFS:\\Windows\\Prefetch\\EVIL.EXE-1.pf",
                    fmt="prefetch",
                ),
                _l2t_row(
                    desc="dropper.ps1", filename="NTFS:\\Users\\aberg\\dropper.ps1", fmt="filestat"
                ),
            ]
        )
        + "\n"
    )
    after_gz.write_bytes(gzip.compress(after_text.encode("utf-8")))

    df = read_timeline_df(after_gz)
    assert df.height == 3
    assert df["account"][0] == "aberg"
    assert df["artifact_scope"][0] == "user"
    assert df["artifact_type"][0] == "shellbags"
    assert df["time_utc"][0] is not None

    manifest = tmp_path / "manifest.json"
    manifest.write_text(
        json.dumps(
            [
                {"id": "run-key", "match": {"message": r"evil\.exe", "parser": "winreg/run"}},
                {"id": "prefetch", "match": {"display_name": r"EVIL\.EXE-.*\.pf"}},
                {"id": "dropper", "match": {"display_name": r"dropper\.ps1"}},
                {"id": "vague"},
                {"id": "typo", "match": {"path": "x"}},
                {"id": "null", "match": {"message": None}},
            ]
        ),
        encoding="utf-8",
    )

    rep = artifact_report(
        [after_gz], personas=["aberg"], manifest_path=manifest, before_paths=[before]
    )
    statuses = {a["id"]: a["status"] for a in rep["survival"]["artifacts"]}
    assert statuses == {
        "run-key": "lost",
        "prefetch": "survived",
        "dropper": "unknown",
        "vague": "unknown",
        "typo": "unknown",
        "null": "unknown",
    }
    assert rep["survival"]["pass"] is False

    alone = artifact_report([after_gz], personas=["aberg"], manifest_path=manifest)
    alone_statuses = {a["id"]: a["status"] for a in alone["survival"]["artifacts"]}
    assert alone_statuses["dropper"] == "present"

    bad = tmp_path / "bad.csv"
    bad.write_text("time,what\n1,2\n", encoding="utf-8")
    with pytest.raises(ValueError, match="unsupported header"):
        read_timeline_df(bad)


def test_ground_truth_ingest_and_duckdb_join(tmp_path: Path) -> None:
    log = _write_log(
        tmp_path / "aberg.jsonl",
        "aberg",
        [
            {
                "template": "write_note",
                "launch": "start_menu",
                "start_ms": 1_793_088_000_000,
                "steps": [
                    {"action": "click", "process": "notepad.exe", "gap_ms": 1200},
                    {"action": "type", "process": "notepad.exe", "gap_ms": 1800},
                ],
            }
        ],
    )
    con = open_db()
    try:
        n = ingest_ground_truth([log], con)
        assert n == 5
        procs = con.execute(
            "SELECT DISTINCT process FROM ground_truth WHERE event = 'step'"
        ).fetchall()
        assert procs == [("notepad.exe",)]
    finally:
        con.close()


def test_filterability_catches_robotic_noise_and_passes_varied_noise(tmp_path: Path) -> None:
    """LightGBM + rule miner must catch robotic noise and pass human-like varied noise."""
    rng = random.Random(42)
    base_ms = 1_793_088_000_000  # 08:00 UTC

    def make_tasks(robotic: bool, n: int) -> list[dict]:
        tasks = []
        for i in range(n):
            if robotic:
                # Robotic: identical launch, fixed 200ms step gaps, single folder & phrasing
                steps = [
                    {
                        "action": "click",
                        "process": "WINWORD.EXE",
                        "role": "Button",
                        "el": "Save",
                        "path": r"C:\Users\aberg\Documents\Noise\report.docx",
                        "gap_ms": 200,
                    }
                    for _ in range(5)
                ]
                tasks.append(
                    {
                        "template": "write_doc",
                        "launch": "run_dialog",
                        "context": "Weekly standardized status report update for finance team",
                        "start_ms": base_ms + i * 60_000,
                        "steps": steps,
                    }
                )
            else:
                # Human-like varied: mixed launches, variable gaps, varied apps, paths, and phrasing
                launches = ["start_menu", "taskbar", "desktop_icon", "run_dialog"]
                procs = ["WINWORD.EXE", "EXCEL.EXE", "OUTLOOK.EXE", "msedge.exe"]
                actions = ["click", "type", "hotkey", "scroll"]
                n_steps = rng.randint(4, 9)
                folders = ["Documents", "Desktop", "Downloads", "Work"]
                steps = [
                    {
                        "action": rng.choice(actions),
                        "process": rng.choice(procs),
                        "role": rng.choice(["Button", "Edit", "MenuItem", "TabItem"]),
                        "el": f"ctrl_{rng.randint(1, 50)}",
                        "path": rf"C:\Users\aberg\{rng.choice(folders)}\f{rng.randint(1, 99)}.txt",
                        "gap_ms": rng.randint(400, 6500),
                    }
                    for _ in range(n_steps)
                ]
                a_id, b_id = rng.randint(1, 9999), rng.randint(1, 9999)
                tasks.append(
                    {
                        "template": rng.choice(["write_doc", "send_mail", "browse", "edit_sheet"]),
                        "launch": rng.choice(launches),
                        "context": f"unique topic alpha{a_id} beta{b_id}",
                        "start_ms": base_ms + rng.randint(0, 8 * 3600) * 1000,
                        "steps": steps,
                    }
                )
        return tasks

    # 1. Separable / robotic noise vs varied human logs (4 source logs per label)
    robot_dir = tmp_path / "robot"
    robot_dir.mkdir()
    noise_logs = [
        _write_log(robot_dir / f"noise_{k}.jsonl", "aberg", make_tasks(True, 12)) for k in range(4)
    ]
    human_logs = [
        _write_log(robot_dir / f"human_{k}.jsonl", "aberg", make_tasks(False, 12)) for k in range(4)
    ]

    feat_out = tmp_path / "features.parquet"
    res = filterability_report(noise_logs, human_logs, mode="logs", features_out=feat_out)
    assert res["split"]["available"] is True
    assert res["lightgbm"]["available"] is True
    assert res["lightgbm"]["held_out_balanced_accuracy"] >= 0.85
    assert res["rule_miner"]["held_out_score"] >= 0.85
    assert res["pass"] is False
    assert len(res["diagnostic_hints"]) >= 1
    assert feat_out.is_file()
    exported = pl.read_parquet(feat_out)
    assert "max_content_sim" in exported.columns
    assert "bigram_unique_ratio" in exported.columns
    assert "unique_path_roots" in exported.columns

    # 2. Indistinguishable / equally varied noise vs human logs -> should PASS
    good_dir = tmp_path / "good"
    good_dir.mkdir()
    good_noise = [
        _write_log(good_dir / f"noise_{k}.jsonl", "aberg", make_tasks(False, 20)) for k in range(4)
    ]
    good_human = [
        _write_log(good_dir / f"human_{k}.jsonl", "aberg", make_tasks(False, 20)) for k in range(4)
    ]

    good_res = filterability_report(good_noise, good_human, mode="logs")
    assert good_res["split"]["available"] is True
    assert good_res["lightgbm"]["available"] is True
    assert good_res["lightgbm"]["held_out_balanced_accuracy"] <= 0.65
    assert good_res["rule_miner"]["held_out_score"] <= 0.65


def test_timeline_session_features_and_invalid_split(tmp_path: Path) -> None:
    """Verify Plaso timeline session segmentation + graceful handling of <2 source logs."""
    rows = [
        _l2t_row(
            time_s="08:00:00",
            user="CORP\\aberg",
            desc="open word",
            filename="NTFS:\\Users\\aberg\\Documents\\a.docx",
            fmt="lnk",
        ),
        _l2t_row(
            time_s="08:01:00",
            user="CORP\\aberg",
            desc="run word",
            filename="NTFS:\\Users\\aberg\\NTUSER.DAT",
            fmt="winreg/userassist",
        ),
        # 30-minute gap starts session 2
        _l2t_row(
            time_s="08:35:00",
            user="CORP\\aberg",
            desc="browse intranet",
            filename="NTFS:\\Users\\aberg\\History",
            fmt="sqlite/chrome_history",
        ),
    ]
    tl_noise = tmp_path / "n1.csv"
    tl_human = tmp_path / "h1.csv"
    tl_noise.write_text(L2T_HEADER + "\n".join(rows) + "\n", encoding="utf-8")
    tl_human.write_text(L2T_HEADER + "\n".join(rows) + "\n", encoding="utf-8")

    df = extract_timeline_features([tl_noise], [tl_human], session_gap_minutes=15)
    assert df.height == 4  # 2 sessions per file
    assert "ratio_userassist" in df.columns
    assert "parser_entropy" in df.columns

    # Only 1 source log per label -> split unavailable with explicit reason
    rep = filterability_report([tl_noise], [tl_human], mode="timeline")
    assert rep["split"]["available"] is False
    assert "at least 2 per label" in rep["split"]["reason"]
    assert rep["pass"] is None


def test_cli_ingest_and_coverage(tmp_path: Path) -> None:
    tl = tmp_path / "tl.csv"
    tl.write_text(
        L2T_HEADER
        + _l2t_row(user="CORP\\aberg", desc="bags", filename="NTFS:\\x", fmt="winreg/bagmru")
        + "\n",
        encoding="utf-8",
    )
    db = tmp_path / "out.duckdb"
    out_json = tmp_path / "cov.json"
    assert cli_main(["ingest", "--timeline", str(tl), "--db", str(db)]) == 0
    assert (
        cli_main(["coverage", "--timeline", str(tl), "--personas", "aberg", "--out", str(out_json)])
        == 0
    )
    data = json.loads(out_json.read_text(encoding="utf-8"))
    assert data["coverage"]["personas"]["aberg"]["types"] == {"shellbags": 1}


def test_daybook_run_binding(tmp_path):
    day = "2026-10-27"
    days = tmp_path / "days"
    days.mkdir()
    log = days / f"{day}-alice.jsonl"
    log.write_text("".join(
        json.dumps(dict(event=event, date=day, persona="alice", host_ms=1793088000000 + i * 1000))
        + "\n" for i, event in enumerate(["day_start", "day_end"])
    ))
    timeline = tmp_path / "after.csv"
    timeline.write_text(L2T_HEADER + _l2t_row(user="alice") + "\n")
    args = ["daybook", "--runs", str(tmp_path), "--date", day, "--timeline", str(timeline)]
    assert cli_main(args) == 0
    summary = json.loads((tmp_path / "forensics" / day / "summary.json").read_text())
    row = summary["personas"]["alice"]
    assert row["start"] == 1793088000000
    assert row["survival"] is None and row["human"] is None
    assert row["missing"] and row["lostCoverage"] is None
    log.write_text(log.read_text() * 2)
    with pytest.raises(ValueError, match="complete matching day"):
        cli_main(args)
