#!/usr/bin/env python3
"""Unit tests for tools/plot_training.py (standard library only).

Run with:

    python3 tools/test_plot_training.py

Every test builds synthetic run directories in a TemporaryDirectory, so no
committed artifact is needed.
"""

from __future__ import annotations

import contextlib
import csv
import io
import json
import os
import sys
import tempfile
import unittest
from typing import Any, Dict, List

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plot_training as pt  # noqa: E402


def ae_record(epoch: int) -> Dict[str, Any]:
    scale = epoch + 1
    return {
        "epoch": epoch,
        "train": {
            "total": 3.0 / scale,
            "card": 2.0 / scale,
            "binary": 0.6 / scale,
            "numeric": 0.2 / scale,
            "samples": 100,
        },
        "val": {
            "total": 2.5 / scale,
            "card": 1.5 / scale,
            "binary": 0.5 / scale,
            "numeric": 0.1 / scale,
            "samples": 20,
        },
        "learning_rate": 0.001,
        "duration_secs": 1.0,
        "train_samples": 100,
        "val_samples": 20,
        "train_batches": 1,
        "val_batches": 1,
        "feature_schema_version": "ml-feature-schema-v1",
    }


def policy_record(epoch: int) -> Dict[str, Any]:
    scale = epoch + 1
    return {
        "epoch": epoch,
        "train": {
            "overall": {
                "samples": 100,
                "top1_correct": 90,
                "accuracy": 0.9,
                "nll": 0.3 / scale,
                "random_baseline": 0.7,
            },
            "by_action_type": {},
        },
        "val": {
            "overall": {
                "samples": 20,
                "top1_correct": 18,
                "accuracy": 0.85,
                "nll": 0.35 / scale,
                "random_baseline": 0.72,
            },
            "by_action_type": {},
        },
        "learning_rate": 0.001,
        "duration_secs": 2.0,
        "train_samples": 100,
        "val_samples": 20,
        "train_batches": 1,
        "feature_schema_version": "ml-feature-schema-v1",
        "candidate_schema_version": "ml-candidate-schema-v1",
    }


class PlotTrainingTest(unittest.TestCase):
    def setUp(self) -> None:
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = temp.name

    def make_run(
        self,
        name: str,
        flavor: str,
        epochs: int = 2,
        config: Dict[str, Any] | None = None,
        manifest: Dict[str, Any] | None = None,
        raw_metrics: str | None = None,
    ) -> str:
        directory = os.path.join(self.root, name)
        os.makedirs(directory, exist_ok=True)
        maker = ae_record if flavor == pt.AUTOENCODER else policy_record
        lines = [json.dumps(maker(epoch)) for epoch in range(epochs)]
        text = raw_metrics if raw_metrics is not None else "\n".join(lines) + "\n"
        with open(os.path.join(directory, pt.METRICS_FILE), "w", encoding="utf-8") as handle:
            handle.write(text)
        if config is not None:
            self.write_json(os.path.join(directory, pt.CONFIG_FILE), config)
        if manifest is not None:
            self.write_json(os.path.join(directory, pt.MANIFEST_FILE), manifest)
        return directory

    @staticmethod
    def write_json(path: str, value: Dict[str, Any]) -> None:
        with open(path, "w", encoding="utf-8") as handle:
            json.dump(value, handle)

    @staticmethod
    def load_csv(path: str) -> List[List[str]]:
        with open(path, encoding="utf-8", newline="") as handle:
            return [row for row in csv.reader(handle) if row]

    def test_flavor_detection(self) -> None:
        ae_dir = self.make_run("ae", pt.AUTOENCODER, epochs=1)
        policy_dir = self.make_run("policy", pt.POLICY, epochs=1)

        ae = pt.Run(ae_dir, "ae")
        pt.load_run(ae)
        self.assertEqual(ae.flavor, pt.AUTOENCODER)
        policy = pt.Run(policy_dir, "policy")
        pt.load_run(policy)
        self.assertEqual(policy.flavor, pt.POLICY)

        unknown_dir = self.make_run(
            "unknown", pt.AUTOENCODER, raw_metrics=json.dumps({"epoch": 0, "train": {"x": 1}}) + "\n"
        )
        unknown = pt.Run(unknown_dir, "unknown")
        with self.assertRaises(pt.PlotError) as caught:
            pt.load_run(unknown)
        self.assertIn("unknown metric shape", str(caught.exception))
        self.assertIn(pt.METRICS_FILE, str(caught.exception))

    def test_multi_run_overlay_skips_inapplicable_panels(self) -> None:
        ae_dir = self.make_run("ae-run", pt.AUTOENCODER)
        policy_dir = self.make_run("policy-run", pt.POLICY)
        runs = []
        for directory, label in ((ae_dir, "ae-label"), (policy_dir, "policy-label")):
            run = pt.Run(directory, label)
            pt.load_run(run)
            runs.append(run)

        mixed = pt.build_svg(runs)
        self.assertIn("ae-label", mixed)
        self.assertIn("policy-label", mixed)
        for title in ("Total loss", "Card loss", "Policy NLL", "Policy accuracy", "Learning rate"):
            self.assertIn(title, mixed)
        self.assertIn("stroke-dasharray", mixed)  # validation / baseline styles

        policy_only = pt.build_svg([runs[1]])
        self.assertNotIn("Total loss", policy_only)
        self.assertNotIn("Card loss", policy_only)
        self.assertIn("Policy NLL", policy_only)

        ae_only = pt.build_svg([runs[0]])
        self.assertNotIn("Policy NLL", ae_only)
        self.assertIn("Total loss", ae_only)

    def test_deterministic_bytes(self) -> None:
        ae_dir = self.make_run("ae", pt.AUTOENCODER)
        policy_dir = self.make_run("policy", pt.POLICY)
        first = os.path.join(self.root, "first.svg")
        second = os.path.join(self.root, "second.svg")
        base = [
            "--run",
            f"{ae_dir}:ae",
            "--run",
            f"{policy_dir}:policy",
        ]
        self.assertEqual(pt.main(base + ["--out", first]), 0)
        # Reversed --run order must still produce the same bytes (runs are sorted).
        reversed_args = [
            "--run",
            f"{policy_dir}:policy",
            "--run",
            f"{ae_dir}:ae",
        ]
        self.assertEqual(pt.main(reversed_args + ["--out", second]), 0)
        with open(first, "rb") as handle:
            first_bytes = handle.read()
        with open(second, "rb") as handle:
            second_bytes = handle.read()
        self.assertEqual(first_bytes, second_bytes)
        for forbidden in (self.root.encode(), b"id=", b"2026-", b"uuid"):
            self.assertNotIn(forbidden, first_bytes)

    def test_tidy_csv_shape(self) -> None:
        ae_dir = self.make_run("ae", pt.AUTOENCODER, epochs=2)
        policy_dir = self.make_run("policy", pt.POLICY, epochs=1)
        csv_path = os.path.join(self.root, "curves.csv")
        rc = pt.main(
            [
                "--run", f"{ae_dir}:ae",
                "--run", f"{policy_dir}:policy",
                "--out", os.path.join(self.root, "curves.svg"),
                "--csv", csv_path,
            ]
        )
        self.assertEqual(rc, 0)
        rows = self.load_csv(csv_path)
        self.assertEqual(rows[0], pt.CSV_HEADER)
        self.assertTrue(all(len(row) == 5 for row in rows[1:]))
        flavors = {row[1] for row in rows[1:]}
        self.assertEqual(flavors, {pt.AUTOENCODER, pt.POLICY})
        runs = {row[0] for row in rows[1:]}
        self.assertEqual(runs, {"ae", "policy"})
        series = {row[3] for row in rows[1:]}
        self.assertIn("total_train", series)
        self.assertIn("nll_val", series)
        self.assertIn("lr", series)
        self.assertNotIn("card_train", [row[3] for row in rows[1:] if row[0] == "policy"])
        for row in rows[1:]:
            self.assertIsNotNone(pt.numeric(row[4]))
            self.assertIsNotNone(pt.numeric(row[2]))

    def test_index_append_dedupe_and_force(self) -> None:
        config = {"seed": 42, "epochs": 2, "batch_size": 16, "learning_rate": 0.01}
        ae_manifest = {
            "created_at_unix_secs": 1760000000,
            "best_epoch": 1,
            "best_validation": {"total": 1.2, "card": 0.9, "binary": 0.2, "numeric": 0.1},
            "last_validation": {"total": 1.3, "card": 1.0, "binary": 0.2, "numeric": 0.1},
        }
        policy_manifest = {
            "created_at_unix_secs": 1760000000,
            "best_epoch": 0,
            "best_validation": {
                "overall": {"nll": 0.1, "accuracy": 0.9, "random_baseline": 0.7}
            },
            "last_validation": {
                "overall": {"nll": 0.2, "accuracy": 0.8, "random_baseline": 0.7}
            },
        }
        ae_dir = self.make_run("ae", pt.AUTOENCODER, config=config, manifest=ae_manifest)
        policy_dir = self.make_run("policy", pt.POLICY, config=config, manifest=policy_manifest)
        index = os.path.join(self.root, "run-index.csv")
        args = [
            "--run", f"{ae_dir}:ae",
            "--run", f"{policy_dir}:policy",
            "--out", os.path.join(self.root, "curves.svg"),
            "--index", index,
        ]

        self.assertEqual(pt.main(args), 0)
        rows = self.load_csv(index)
        self.assertEqual(rows[0], pt.INDEX_HEADER)
        self.assertEqual(len(rows), 3)
        self.assertEqual({row[3] for row in rows[1:]}, {pt.AUTOENCODER, pt.POLICY})
        self.assertTrue(all(row[4] == "42" for row in rows[1:]))
        self.assertIn("epochs=2", rows[1][5])
        self.assertIn("nll=0.1", " ".join(row[7] for row in rows[1:]))

        # Same inputs again: no duplicate rows.
        self.assertEqual(pt.main(args), 0)
        self.assertEqual(len(self.load_csv(index)), 3)

        # --force re-appends the identical rows.
        self.assertEqual(pt.main(args + ["--force"]), 0)
        self.assertEqual(len(self.load_csv(index)), 5)

        # A sparse manifest with different field names must not crash.
        sparse_dir = self.make_run(
            "sparse",
            pt.AUTOENCODER,
            epochs=1,
            manifest={"dataset_id": "smoke", "epochs_completed": 1},
        )
        self.assertEqual(
            pt.main(
                [
                    "--run", f"{sparse_dir}:sparse",
                    "--out", os.path.join(self.root, "sparse.svg"),
                    "--index", index,
                ]
            ),
            0,
        )
        self.assertEqual(len(self.load_csv(index)), 6)

    def test_single_epoch_and_missing_series(self) -> None:
        # One epoch only: the single point must be drawn as a marker, and no
        # divide-by-zero may occur in axis scaling.
        one = self.make_run("one", pt.AUTOENCODER, epochs=1)
        run = pt.Run(one, "one")
        pt.load_run(run)
        svg = pt.build_svg([run])
        self.assertIn("<circle", svg)
        self.assertNotIn("nan", svg.lower())
        self.assertNotIn("inf", svg.lower())

        # A run whose records omit numeric entirely yields empty numeric series;
        # those panels are simply skipped while the rest still render.
        partial = ae_record(0)
        del partial["train"]["numeric"]
        del partial["val"]["numeric"]
        partial_dir = self.make_run(
            "partial", pt.AUTOENCODER, raw_metrics=json.dumps(partial) + "\n"
        )
        partial_run = pt.Run(partial_dir, "partial")
        pt.load_run(partial_run)
        self.assertEqual(partial_run.values["numeric_train"], [])
        partial_svg = pt.build_svg([partial_run])
        self.assertNotIn("Numeric loss", partial_svg)
        self.assertIn("Total loss", partial_svg)

    def test_malformed_and_missing_metrics_exit_nonzero(self) -> None:
        bad_dir = self.make_run(
            "bad",
            pt.AUTOENCODER,
            raw_metrics=json.dumps(ae_record(0)) + "\n{bad json\n",
        )
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            rc = pt.main(
                [
                    "--run", f"{bad_dir}:bad",
                    "--out", os.path.join(self.root, "bad.svg"),
                ]
            )
        self.assertNotEqual(rc, 0)
        self.assertIn(pt.METRICS_FILE, stderr.getvalue())
        self.assertIn(":2:", stderr.getvalue())

        missing_dir = os.path.join(self.root, "missing")
        os.makedirs(missing_dir)
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            rc = pt.main(
                [
                    "--run", f"{missing_dir}:missing",
                    "--out", os.path.join(self.root, "missing.svg"),
                ]
            )
        self.assertNotEqual(rc, 0)
        self.assertIn(pt.METRICS_FILE, stderr.getvalue())


if __name__ == "__main__":
    unittest.main(verbosity=2)
