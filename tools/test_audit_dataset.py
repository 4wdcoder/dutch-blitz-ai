#!/usr/bin/env python3
"""Unit tests for tools/audit_dataset.py ticket-18 round-1 behavior.

Run with:

    python3 tools/test_audit_dataset.py

Standard library only. Covers the compression.zstd preflight (simulated by
patching ``zstd_available``), plain/zstd raw reading, and the manifest
``game_summaries`` cross-check against recomputed terminal records.
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import audit_dataset as ad  # noqa: E402


def write_game(dir_path: str, name: str, summary_steps=None, tamper_steps=False) -> None:
    scores = [{"player_id": "p1", "name": "Alice", "score": 75, "round_score": 75}]
    end = {
        "kind": "game_end",
        "game_id": "g1",
        "seed": 7,
        "finished": True,
        "scores": scores,
        "winners": ["p1"],
        "blitzer": "p1",
    }
    with open(os.path.join(dir_path, name), "w", encoding="utf-8") as handle:
        handle.write(json.dumps(end) + "\n")
    manifest = {
        "seed": 7,
        "games": 1,
        "players": 1,
        "target_score": 0,
        "records": 1,
        "game_summaries": [
            {
                "index": 0,
                "file": name,
                "records": 1,
                "steps": 99 if tamper_steps else summary_steps,
                "scores": scores,
                "winners": ["p1"],
                "blitzer": "p1",
            }
        ],
    }
    with open(os.path.join(dir_path, "manifest.json"), "w", encoding="utf-8") as handle:
        json.dump(manifest, handle)


class ZstdPreflightTest(unittest.TestCase):
    def test_unavailable_zstd_with_zst_files_exits_2_once(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            raw = os.path.join(tmp, "raw")
            dataset = os.path.join(tmp, "dataset")
            os.makedirs(raw)
            os.makedirs(dataset)
            with open(os.path.join(raw, "7-0.jsonl.zst"), "wb") as handle:
                handle.write(b"not really zstd")
            stderr = io.StringIO()
            stdout = io.StringIO()
            with mock.patch.object(ad, "zstd_available", return_value=False):
                with contextlib.redirect_stderr(stderr), contextlib.redirect_stdout(stdout):
                    rc = ad.main(["--raw", raw, "--dataset", dataset])
            self.assertEqual(rc, 2)
            self.assertIn("compression.zstd", stderr.getvalue())
            self.assertNotIn("FAIL", stdout.getvalue() + stderr.getvalue())
            self.assertEqual(stdout.getvalue(), "", "preflight must not cascade into audit output")


class ReadRawJsonlTest(unittest.TestCase):
    def test_plain_and_zstd_read_identically(self) -> None:
        if not ad.zstd_available():
            self.skipTest("stdlib compression.zstd unavailable on this Python")
        from compression.zstd import open as zstd_open

        lines = [{"kind": "game_end", "game_id": "g1"}, {"kind": "transition", "step": 0}]
        with tempfile.TemporaryDirectory() as tmp:
            plain = os.path.join(tmp, "a.jsonl")
            zstd_path = os.path.join(tmp, "a.jsonl.zst")
            with open(plain, "w", encoding="utf-8") as handle:
                for line in lines:
                    handle.write(json.dumps(line) + "\n")
            with zstd_open(zstd_path, "wt", encoding="utf-8") as handle:
                for line in lines:
                    handle.write(json.dumps(line) + "\n")
            self.assertEqual(ad.read_raw_jsonl(plain), lines)
            self.assertEqual(ad.read_raw_jsonl(zstd_path), lines)


class GameSummaryCrosscheckTest(unittest.TestCase):
    def test_matching_summary_passes_and_tampered_steps_fail(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            write_game(tmp, "7-0.jsonl", summary_steps=None)
            audit = ad.Audit()
            ad.audit_raw(tmp, audit)
            self.assertEqual(audit.failures, [], f"unexpected failures: {audit.failures}")

            write_game(tmp, "7-0.jsonl", summary_steps=None, tamper_steps=True)
            audit = ad.Audit()
            ad.audit_raw(tmp, audit)
            messages = [message for _, message in audit.failures]
            self.assertTrue(
                any("game_summary steps" in message for message in messages),
                f"tampered summary steps must fail the cross-check, got: {messages}",
            )


if __name__ == "__main__":
    unittest.main()
