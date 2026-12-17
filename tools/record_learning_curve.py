#!/usr/bin/env python3
"""Append one learning-curve iteration row to a CSV ledger.

Reads the dataset manifest, autoencoder manifest + eval.json, policy
manifest, and both gate bench.json reports produced by one cumulative
training increment, and appends a single row. Run once per iteration,
after benching, so the ledger survives interrupted runs.

Standard library only.
"""

import argparse
import csv
import json
import sys
from pathlib import Path

HEADER = [
    "iteration", "cumulative_games", "samples_total", "train_samples",
    "val_samples", "test_samples", "ae_epochs_completed", "ae_best_epoch",
    "ae_test_total", "ae_test_card", "ae_test_binary", "ae_test_numeric",
    "policy_decisions", "policy_train_samples", "policy_val_samples",
    "policy_epochs_completed", "policy_best_epoch", "policy_val_nll",
    "policy_val_accuracy", "policy_random_baseline", "bench_base_seed",
    "gate1_sole_wins", "gate1_ties", "gate1_win_rate", "gate1_avg_ml",
    "gate1_avg_opp", "gate1_cal_sole_wins", "gate1_cal_win_rate",
    "gate1_cal_avg_mid", "gate1_cal_avg_opp", "gate2_sole_wins", "gate2_ties",
    "gate2_win_rate", "gate2_avg_ml", "gate2_avg_opp", "gate2_cal_sole_wins",
    "gate2_cal_win_rate", "gate2_cal_avg_mid", "gate2_cal_avg_opp",
    "wall_seconds", "git_commit",
]


def load_json(path: Path):
    try:
        return json.loads(path.read_text())
    except (OSError, json.JSONDecodeError) as err:
        raise SystemExit(f"error: cannot read {path}: {err}") from err


def bench_fields(report: dict, prefix: str) -> dict:
    primary, calibration = report["primary"], report["calibration"]
    return {
        f"{prefix}_sole_wins": primary["sole_wins"],
        f"{prefix}_ties": primary["ties"],
        f"{prefix}_win_rate": primary["win_rate"],
        f"{prefix}_avg_ml": primary["avg_cumulative_score"],
        f"{prefix}_avg_opp": primary["avg_opponent_cumulative_score"],
        f"{prefix}_cal_sole_wins": calibration["sole_wins"],
        f"{prefix}_cal_win_rate": calibration["win_rate"],
        f"{prefix}_cal_avg_mid": calibration["avg_cumulative_score"],
        f"{prefix}_cal_avg_opp": calibration["avg_opponent_cumulative_score"],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--csv", required=True, type=Path)
    parser.add_argument("--iteration", required=True, type=int)
    parser.add_argument("--cumulative-games", required=True, type=int)
    parser.add_argument("--dataset-dir", required=True, type=Path)
    parser.add_argument("--ae-dir", required=True, type=Path)
    parser.add_argument("--policy-dir", required=True, type=Path)
    parser.add_argument("--gate1-dir", required=True, type=Path)
    parser.add_argument("--gate2-dir", required=True, type=Path)
    parser.add_argument("--bench-base-seed", required=True, type=int)
    parser.add_argument("--wall-seconds", required=True, type=float)
    parser.add_argument("--git-commit", required=True)
    args = parser.parse_args()

    dataset = load_json(args.dataset_dir / "manifest.json")
    ae_manifest = load_json(args.ae_dir / "manifest.json")
    ae_eval = load_json(args.ae_dir / "eval.json")["metrics"]["overall"]
    policy = load_json(args.policy_dir / "manifest.json")
    policy_val = policy["best_validation"]["overall"]
    counts = dataset["sample_counts"]

    row = {
        "iteration": args.iteration,
        "cumulative_games": args.cumulative_games,
        "samples_total": counts["train"] + counts["val"] + counts["test"],
        "train_samples": counts["train"],
        "val_samples": counts["val"],
        "test_samples": counts["test"],
        "ae_epochs_completed": ae_manifest["epochs_completed"],
        "ae_best_epoch": ae_manifest["best_epoch"],
        "ae_test_total": ae_eval["total"],
        "ae_test_card": ae_eval["card"],
        "ae_test_binary": ae_eval["binary"],
        "ae_test_numeric": ae_eval["numeric"],
        "policy_decisions": policy["train_samples"] + policy["val_samples"],
        "policy_train_samples": policy["train_samples"],
        "policy_val_samples": policy["val_samples"],
        "policy_epochs_completed": policy["epochs_completed"],
        "policy_best_epoch": policy["best_epoch"],
        "policy_val_nll": policy_val["nll"],
        "policy_val_accuracy": policy_val["accuracy"],
        "policy_random_baseline": policy_val["random_baseline"],
        "bench_base_seed": args.bench_base_seed,
        **bench_fields(load_json(args.gate1_dir / "bench.json"), "gate1"),
        **bench_fields(load_json(args.gate2_dir / "bench.json"), "gate2"),
        "wall_seconds": args.wall_seconds,
        "git_commit": args.git_commit,
    }

    exists = args.csv.exists()
    with args.csv.open("a", newline="") as fh:
        writer = csv.DictWriter(fh, fieldnames=HEADER)
        if not exists:
            writer.writeheader()
        writer.writerow(row)
    print(f"recorded iteration {args.iteration} "
          f"({args.cumulative_games} games) -> {args.csv}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
