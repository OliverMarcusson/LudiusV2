"""Filterability testing: LightGBM classifier + rule miner over source-log holdout (Spec §8.3)."""

from __future__ import annotations

import hashlib
import warnings
from collections.abc import Iterable
from pathlib import Path
from typing import Any

import lightgbm as lgb
import numpy as np
import polars as pl
from sklearn.metrics import balanced_accuracy_score, roc_auc_score
from sklearn.model_selection import StratifiedGroupKFold

from .features import (
    META_COLUMNS,
    common_root,
    extract_log_features,
    extract_timeline_features,
    rel_source,
)

CHANCE_MARGIN = 0.60
HOLDOUT_FRACTION = 0.30
HOLDOUT_SALT = "ludius-holdout-v1"

HOLDOUT_LIMITS = (
    "logs are disjoint, content is not: the same template or near-duplicate sessions in "
    "different logs can still leak across the split; with stand-in labels this says nothing "
    "about performance against genuine humans"
)
STANDIN_LABELS = (
    "stand-in: positive = logs given as noise, negative = logs given with --human; "
    "operator-supplied, not verified as genuine human sessions"
)
VERIFIED_LABELS = (
    "operator-verified human baseline: positive = Ludius noise, negative = recorded human baseline"
)

FEATURE_GROUP_HINTS: dict[str, str] = {
    "steps": "task length / step count regularity",
    "events": "session event volume",
    "duration_s": "task or session duration",
    "mean_gap_s": "inter-action timing gaps",
    "median_gap_s": "inter-action timing gaps",
    "p90_gap_s": "tail pacing / pause distribution",
    "gap_cv": "timing regularity (coefficient of variation)",
    "hour_utc": "time-of-day scheduling",
    "process": "process / application selection",
    "unique_processes": "process diversity within tasks",
    "process_switch_rate": "process switching behavior",
    "window_switch_rate": "window switching behavior",
    "process_entropy": "process distribution shape",
    "launch": "application launch method",
    "first_action": "opening interaction pattern",
    "action_entropy": "action diversity",
    "bigram_unique_ratio": "action n-gram repetition",
    "action_repeat_rate": "consecutive action repetition",
    "top_action_bigram": "characteristic action n-grams",
    "path_mentions": "file path usage",
    "mean_path_depth": "file location depth",
    "unique_path_roots": "file location diversity",
    "max_content_sim": "content similarity / near-duplicate phrasing",
    "unique_parsers": "Plaso artifact parser diversity",
    "parser_entropy": "Plaso parser distribution",
    "primary_parser": "dominant Plaso parser",
    "artifact_type_entropy": "forensic artifact-type variety",
    "primary_artifact_type": "dominant artifact type",
}


def split_sources(
    df: pl.DataFrame,
    fraction: float = HOLDOUT_FRACTION,
    salt: str = HOLDOUT_SALT,
) -> tuple[dict[str, str] | None, str | None]:
    """Deterministic source-level train/test split matching crates/ludius/src/metrics.rs::split."""
    noise_sources = set(df.filter(pl.col("label") == "noise")["source"].unique().to_list())
    human_sources = set(df.filter(pl.col("label") == "human")["source"].unique().to_list())

    overlap = sorted(noise_sources & human_sources)
    if overlap:
        return None, f"source logs carry both labels: {overlap!r}"

    out: dict[str, str] = {}
    for lab, groups in (("noise", noise_sources), ("human", human_sources)):
        if len(groups) < 2:
            return (
                None,
                f"{len(groups)} independent {lab} source log(s); "
                "a held-out split needs at least 2 per label",
            )
        ordered = sorted(
            groups,
            key=lambda g: hashlib.sha256(f"{salt}:{g}".encode()).hexdigest(),
        )
        k = max(1, int(round(fraction * len(ordered))))
        if k >= len(ordered):
            k = len(ordered) - 1
        for i, g in enumerate(ordered):
            out[g] = "test" if i < k else "train"
    return out, None


def _balanced_acc(pred: np.ndarray, y: np.ndarray) -> float:
    pos = y == 1
    neg = ~pos
    if not pos.any() or not neg.any():
        return 0.5
    tpr = float(pred[pos].mean())
    tnr = float((~pred[neg]).mean())
    return 0.5 * (tpr + tnr)


def _feature_columns(df: pl.DataFrame) -> list[str]:
    return [c for c in df.columns if c not in META_COLUMNS]


def _fit_stumps(df: pl.DataFrame) -> list[dict[str, Any]]:
    """Fit 1D decision stumps across every feature (numeric <=, string ==)."""
    if df.height == 0:
        return []
    y = (df["label"] == "noise").to_numpy()
    if not y.any() or y.all():
        return []

    rules: list[dict[str, Any]] = []
    for col in _feature_columns(df):
        series = df[col]
        is_str = series.dtype == pl.String
        vals = series.to_list()
        seen: list[Any] = []
        seen_set: set[Any] = set()
        for v in vals:
            if v not in seen_set:
                seen_set.add(v)
                seen.append(v)

        best_score = 0.5
        best_rule: dict[str, Any] | None = None
        arr = np.array(vals, dtype=object) if is_str else series.cast(pl.Float64).to_numpy()

        for threshold in seen:
            if is_str:
                hits = arr == threshold
                op = "=="
            else:
                hits = arr <= float(threshold)
                op = "<="
            acc = _balanced_acc(hits, y)
            for score, predict_noise in ((acc, True), (1.0 - acc, False)):
                if score > best_score:
                    best_score = round(score, 3)
                    side = "noise" if predict_noise else "human"
                    best_rule = {
                        "feature": col,
                        "op": op,
                        "value": threshold,
                        "predict_noise": predict_noise,
                        "score": best_score,
                        "rule": f"{side} if {col} {op} {threshold!r}",
                    }

        rules.append(
            best_rule
            or {
                "feature": col,
                "op": "==" if is_str else "<=",
                "value": None,
                "predict_noise": True,
                "score": 0.5,
                "rule": "",
            }
        )

    rules.sort(key=lambda r: (r["score"], r["rule"]), reverse=True)
    return rules


def _eval_stump(rule: dict[str, Any], df: pl.DataFrame) -> float:
    if not rule.get("rule") or df.height == 0:
        return 0.5
    col = rule["feature"]
    series = df[col]
    y = (df["label"] == "noise").to_numpy()
    if rule["op"] == "==":
        hits = np.array(series.to_list(), dtype=object) == rule["value"]
    else:
        hits = series.cast(pl.Float64).to_numpy() <= float(rule["value"])
    pred = hits if rule["predict_noise"] else ~hits
    return round(_balanced_acc(pred, y), 3)


def _encode_for_lgb(
    train_df: pl.DataFrame,
    test_df: pl.DataFrame,
    feat_cols: list[str],
) -> tuple[np.ndarray, np.ndarray, list[int]]:
    """Encode numeric + string columns into float64 arrays with category vocab fit on train only."""
    cat_indices: list[int] = []
    train_cols: list[np.ndarray] = []
    test_cols: list[np.ndarray] = []

    for idx, col in enumerate(feat_cols):
        if train_df[col].dtype == pl.String:
            cat_indices.append(idx)
            vocab = {v: i for i, v in enumerate(sorted(set(train_df[col].to_list())))}
            unk = len(vocab)
            tr = np.array([vocab.get(v, unk) for v in train_df[col].to_list()], dtype=np.float64)
            te = np.array([vocab.get(v, unk) for v in test_df[col].to_list()], dtype=np.float64)
        else:
            tr = train_df[col].cast(pl.Float64).fill_null(np.nan).to_numpy().astype(np.float64)
            te = test_df[col].cast(pl.Float64).fill_null(np.nan).to_numpy().astype(np.float64)
        train_cols.append(tr)
        test_cols.append(te)

    x_train = np.column_stack(train_cols) if train_cols else np.empty((train_df.height, 0))
    x_test = np.column_stack(test_cols) if test_cols else np.empty((test_df.height, 0))
    return x_train, x_test, cat_indices


def _fit_lgb_once(
    train_df: pl.DataFrame,
    test_df: pl.DataFrame,
    feat_cols: list[str],
) -> tuple[float, float, float | None, list[dict[str, Any]]]:
    """Fit a regularized LightGBM classifier on train_df and score on test_df."""
    x_train, x_test, cat_indices = _encode_for_lgb(train_df, test_df, feat_cols)
    y_train = (train_df["label"] == "noise").to_numpy().astype(int)
    y_test = (test_df["label"] == "noise").to_numpy().astype(int)

    min_child = max(2, min(10, len(y_train) // 6))
    clf = lgb.LGBMClassifier(
        objective="binary",
        n_estimators=100,
        learning_rate=0.05,
        num_leaves=15,
        max_depth=5,
        min_child_samples=min_child,
        subsample=0.8,
        subsample_freq=1,
        colsample_bytree=0.8,
        class_weight="balanced",
        random_state=42,
        n_jobs=1,
        verbose=-1,
    )
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        clf.fit(
            x_train,
            y_train,
            categorical_feature=cat_indices if cat_indices else "auto",
        )
        train_pred = clf.predict(x_train)
        test_pred = clf.predict(x_test)
        test_proba = clf.predict_proba(x_test)[:, 1]

    train_bal = round(float(balanced_accuracy_score(y_train, train_pred)), 3)
    test_bal = round(float(balanced_accuracy_score(y_test, test_pred)), 3)
    roc_auc: float | None = None
    if len(np.unique(y_test)) == 2:
        roc_auc = round(float(roc_auc_score(y_test, test_proba)), 3)

    booster = clf.booster_
    gains = booster.feature_importance(importance_type="gain")
    splits = booster.feature_importance(importance_type="split")
    total_gain = float(np.sum(gains)) or 1.0
    importances = [
        {
            "feature": col,
            "gain": round(float(g), 4),
            "gain_share": round(float(g) / total_gain, 4),
            "split": int(s),
        }
        for col, g, s in zip(feat_cols, gains, splits, strict=True)
        if g > 0 or s > 0
    ]
    importances.sort(key=lambda r: (r["gain"], r["split"]), reverse=True)
    return train_bal, test_bal, roc_auc, importances


def _grouped_cv(df: pl.DataFrame, feat_cols: list[str]) -> dict[str, Any]:
    """Run StratifiedGroupKFold over source logs when >=2 independent logs per class exist."""
    n_noise = df.filter(pl.col("label") == "noise")["source"].n_unique()
    n_human = df.filter(pl.col("label") == "human")["source"].n_unique()
    n_splits = min(5, n_noise, n_human)
    if n_splits < 2:
        return {
            "available": False,
            "reason": "needs at least 2 source logs per label for grouped CV",
        }

    y = (df["label"] == "noise").to_numpy().astype(int)
    groups = np.array(df["source"].to_list())
    sgkf = StratifiedGroupKFold(n_splits=n_splits)

    fold_scores: list[float] = []
    for train_idx, test_idx in sgkf.split(np.zeros(len(y)), y, groups):
        tr_df = df[train_idx.tolist()]
        te_df = df[test_idx.tolist()]
        if tr_df["label"].n_unique() < 2 or te_df["label"].n_unique() < 2:
            continue
        _, test_bal, _, _ = _fit_lgb_once(tr_df, te_df, feat_cols)
        fold_scores.append(test_bal)

    if not fold_scores:
        return {"available": False, "reason": "no fold contained both labels"}
    return {
        "available": True,
        "folds": len(fold_scores),
        "mean_balanced_accuracy": round(float(np.mean(fold_scores)), 3),
        "std_balanced_accuracy": round(float(np.std(fold_scores)), 3),
        "fold_scores": fold_scores,
    }


def _diagnostic_hints(
    importances: list[dict[str, Any]],
    best_rule: dict[str, Any] | None,
    passed: bool | None,
) -> list[str]:
    if passed is not False:
        return []
    hints: list[str] = []
    seen_msgs: set[str] = set()
    for imp in importances[:5]:
        feat = imp["feature"]
        desc = FEATURE_GROUP_HINTS.get(feat, f"artifact feature '{feat}'")
        msg = f"{feat} (gain {imp['gain_share']:.0%}): check {desc} in the planning layer"
        if desc not in seen_msgs:
            seen_msgs.add(desc)
            hints.append(msg)
    if best_rule and best_rule.get("rule"):
        hints.append(f"single-feature trainee rule beats chance: {best_rule['rule']}")
    return hints


def _provenance(paths: list[Path], root: Path) -> list[dict[str, str]]:
    return [
        {
            "source": rel_source(p, root),
            "sha256": hashlib.sha256(p.read_bytes()).hexdigest(),
        }
        for p in paths
    ]


def evaluate_filterability(
    df: pl.DataFrame,
    *,
    fraction: float = HOLDOUT_FRACTION,
    salt: str = HOLDOUT_SALT,
) -> dict[str, Any]:
    """Run rule miner + LightGBM filterability evaluation on an extracted feature DataFrame."""
    if df.height == 0:
        return {
            "rows": 0,
            "noise": 0,
            "human": 0,
            "pass": None,
            "reason": "no task instances or sessions extracted",
        }

    feat_cols = _feature_columns(df)
    n_noise = int(df.filter(pl.col("label") == "noise").height)
    n_human = int(df.filter(pl.col("label") == "human").height)

    all_rules = _fit_stumps(df)
    best_full = all_rules[0] if all_rules else {"score": 0.5, "rule": ""}

    sides, err = split_sources(df, fraction=fraction, salt=salt)
    split_meta: dict[str, Any] = {
        "grouping": "source log",
        "fraction": fraction,
        "salt": salt,
        "limits": HOLDOUT_LIMITS,
    }

    if sides is None:
        split_meta["available"] = False
        split_meta["reason"] = err
        return {
            "rows": df.height,
            "noise": n_noise,
            "human": n_human,
            "features": feat_cols,
            "split": split_meta,
            "rule_miner": {
                "full_best": [best_full["score"], best_full["rule"]],
                "top_rules": [
                    {"feature": r["feature"], "score": r["score"], "rule": r["rule"]}
                    for r in all_rules[:10]
                ],
                "held_out_available": False,
                "reason": err,
                "pass": None,
            },
            "lightgbm": {
                "available": False,
                "reason": err,
                "pass": None,
            },
            "pass": None,
            "diagnostic_hints": [],
        }

    train_sources = sorted(s for s, side in sides.items() if side == "train")
    test_sources = sorted(s for s, side in sides.items() if side == "test")
    train_df = df.filter(pl.col("source").is_in(train_sources))
    test_df = df.filter(pl.col("source").is_in(test_sources))

    split_meta.update(
        {
            "available": True,
            "train": {
                "noise": int(train_df.filter(pl.col("label") == "noise").height),
                "human": int(train_df.filter(pl.col("label") == "human").height),
                "sources": train_sources,
            },
            "test": {
                "noise": int(test_df.filter(pl.col("label") == "noise").height),
                "human": int(test_df.filter(pl.col("label") == "human").height),
                "sources": test_sources,
            },
        }
    )

    # 1. Rule miner (train stumps -> held-out test evaluation).
    train_rules = _fit_stumps(train_df)
    top_train_rule = train_rules[0] if train_rules and train_rules[0]["rule"] else None
    if top_train_rule is None:
        rule_section: dict[str, Any] = {
            "full_best": [best_full["score"], best_full["rule"]],
            "top_rules": [
                {"feature": r["feature"], "score": r["score"], "rule": r["rule"]}
                for r in all_rules[:10]
            ],
            "held_out_available": False,
            "reason": "no training rule beats chance",
            "pass": True,
        }
    else:
        held_rule_score = _eval_stump(top_train_rule, test_df)
        rule_section = {
            "full_best": [best_full["score"], best_full["rule"]],
            "top_rules": [
                {"feature": r["feature"], "score": r["score"], "rule": r["rule"]}
                for r in train_rules[:10]
            ],
            "held_out_available": True,
            "rule": top_train_rule["rule"],
            "train_score": top_train_rule["score"],
            "held_out_score": held_rule_score,
            "pass": held_rule_score <= CHANCE_MARGIN,
        }

    # 2. LightGBM classifier (train -> held-out test + grouped CV).
    if train_df["label"].n_unique() < 2 or test_df["label"].n_unique() < 2 or not feat_cols:
        lgb_section: dict[str, Any] = {
            "available": False,
            "reason": "both train and test splits need noise and human rows",
            "pass": None,
        }
        importances: list[dict[str, Any]] = []
    else:
        train_bal, test_bal, roc_auc, importances = _fit_lgb_once(train_df, test_df, feat_cols)
        cv = _grouped_cv(df, feat_cols)
        lgb_section = {
            "available": True,
            "train_balanced_accuracy": train_bal,
            "held_out_balanced_accuracy": test_bal,
            "held_out_roc_auc": roc_auc,
            "chance_margin": CHANCE_MARGIN,
            "pass": test_bal <= CHANCE_MARGIN,
            "grouped_cv": cv,
            "feature_importances": importances[:15],
        }

    overall_pass: bool | None
    if lgb_section.get("pass") is None:
        overall_pass = None
    else:
        overall_pass = bool(lgb_section["pass"]) and bool(rule_section["pass"])

    hints = _diagnostic_hints(
        importances,
        top_train_rule if not rule_section.get("pass") else None,
        overall_pass,
    )

    return {
        "rows": df.height,
        "noise": n_noise,
        "human": n_human,
        "features": feat_cols,
        "split": split_meta,
        "rule_miner": rule_section,
        "lightgbm": lgb_section,
        "pass": overall_pass,
        "diagnostic_hints": hints,
    }


def filterability_report(
    noise_paths: Iterable[Path],
    human_paths: Iterable[Path],
    *,
    mode: str = "logs",
    features_out: Path | None = None,
    verified_human_baseline: bool = False,
    session_gap_minutes: int = 15,
) -> dict[str, Any]:
    """End-to-end filterability report from ground-truth JSONL logs or Plaso timeline CSVs."""
    noise_list = [Path(p) for p in noise_paths]
    human_list = [Path(p) for p in human_paths]
    all_paths = noise_list + human_list
    root = common_root(all_paths)

    if mode == "logs":
        df = extract_log_features(noise_list, human_list)
    elif mode == "timeline":
        df = extract_timeline_features(
            noise_list, human_list, session_gap_minutes=session_gap_minutes
        )
    else:
        raise ValueError(f"unsupported mode {mode!r}; expected 'logs' or 'timeline'")

    result = evaluate_filterability(df)
    dataset: dict[str, Any] = {
        "mode": mode,
        "labels": VERIFIED_LABELS if verified_human_baseline else STANDIN_LABELS,
        "human_baseline": verified_human_baseline,
        "noise": _provenance(noise_list, root),
        "comparison": _provenance(human_list, root),
    }

    if features_out is not None and df.height > 0:
        features_out = Path(features_out)
        features_out.parent.mkdir(parents=True, exist_ok=True)
        sides, _ = split_sources(df)
        out_df = df.with_columns(
            pl.col("source")
            .map_elements(lambda s: (sides or {}).get(s, ""), return_dtype=pl.String)
            .alias("split")
        )
        if features_out.suffix.lower() == ".parquet":
            out_df.write_parquet(features_out)
        else:
            out_df.write_csv(features_out)
        dataset["features_file"] = {"path": str(features_out), "rows": out_df.height}

    result["dataset"] = dataset
    return result
