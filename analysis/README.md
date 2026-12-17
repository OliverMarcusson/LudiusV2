# Ludius Offline Analysis (`analysis/`)

Offline forensic quality and filterability analysis pipeline for Ludius (Spec §8):

- **Ingest (`Plaso -> DuckDB`):** loads `psort` dynamic CSV and `l2tcsv` exports (plain or `.gz`) plus Ludius ground-truth JSONL logs into DuckDB (and optional Parquet).
- **Coverage & survival:** DuckDB-backed artifact coverage per persona (UserAssist, jump lists, LNK, ShellBags, browser history, Office MRU, mail, Prefetch), timeline volume per persona-hour, and before/after scenario artifact survival.
- **Filterability (`Polars + LightGBM + rule miner`):** extracts session and artifact features (timing gaps, process/app shape, launch method, action n-grams, content similarity, file locations, time of day) and evaluates separability against a human baseline using deterministic source-log grouped holdout (`ludius-holdout-v1`).
