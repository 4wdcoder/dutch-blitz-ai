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


def _header(players=None, game_id="g", seed=1):
    return {
        "kind": "header",
        "format_version": 1,
        "game_id": game_id,
        "seed": seed,
        "players": players
        if players is not None
        else [
            {"seat": 0, "player_id": "p0-uuid"},
            {"seat": 1, "player_id": "p1-uuid"},
        ],
    }


def _view(**overrides):
    view = {
        "game_id": "g",
        "phase": "in_progress",
        "round": 1,
        "scores": [],
        "players": [],
        "dutch_piles": {"blue": [], "red": [], "yellow": [], "green": []},
        "blitzer": None,
        "winners": [],
    }
    view.update(overrides)
    return view


def _transition(step, before=None, after="absent", chosen=None, **fields):
    record = {
        "kind": "transition",
        "game_id": "g",
        "seed": 1,
        "round": 1,
        "step": step,
        "seat": 0,
        "policy": "mid",
        "observation_before": before if before is not None else _view(),
        "candidates": [],
        "chosen": chosen if chosen is not None else {"type": "deal_wood"},
        "accepted": True,
    }
    record.update(fields)
    if after != "absent":
        record["observation_after"] = after
    return record


class V1DecodeTest(unittest.TestCase):
    """Ticket 19 round-1 items 6–10: golden decode-equality + edge contract."""

    def test_golden_v1_fixtures_decode_to_v0_records(self) -> None:
        root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
        raw_v0 = os.path.join(root, "crates/ml/tests/fixtures/raw-run")
        raw_v1 = os.path.join(root, "crates/ml/tests/fixtures/raw-v1")
        names = sorted(n for n in os.listdir(raw_v0) if n.endswith(".jsonl"))
        self.assertTrue(names, "committed v0 fixture corpus must exist")
        for name in names:
            v0 = ad.read_raw_jsonl(os.path.join(raw_v0, name))
            v1 = ad.read_raw_jsonl(os.path.join(raw_v1, name))
            self.assertEqual(v1, v0, f"{name}: golden v1 must decode to the v0 records")

    def test_unknown_seat_tuple_rejected(self) -> None:
        view = _view(
            players=[
                {
                    "name": "P0",
                    "seat": 0,
                    "post_piles": [[[9, "blue", 1]]],
                    "blitz_top": None,
                    "wood_top": None,
                }
            ]
        )
        with self.assertRaises(ValueError):
            ad.decode_raw_records([_header(), _transition(0, before=view, after=_view())])

    def test_float_card_number_rejected(self) -> None:
        view = _view(
            players=[
                {
                    "name": "P0",
                    "seat": 0,
                    "post_piles": [[[0, "blue", 1.5]]],
                    "blitz_top": None,
                    "wood_top": None,
                }
            ]
        )
        with self.assertRaises(ValueError):
            ad.decode_raw_records([_header(), _transition(0, before=view, after=_view())])

    def test_duplicate_header_player_id_rejected(self) -> None:
        header = _header(
            players=[
                {"seat": 0, "player_id": "dup"},
                {"seat": 1, "player_id": "dup"},
            ]
        )
        with self.assertRaises(ValueError):
            ad.decode_raw_records([header, _transition(0, after=_view())])

    def test_duplicate_and_late_headers_rejected(self) -> None:
        with self.assertRaises(ValueError):
            ad.decode_raw_records([_header(), _header()])
        with self.assertRaises(ValueError):
            ad.decode_raw_records([_transition(0, after=_view()), _header()])

    def test_header_game_id_mismatch_rejected(self) -> None:
        bad = _transition(0, after=_view(), game_id="other")
        with self.assertRaises(ValueError):
            ad.decode_raw_records([_header(), bad])

    def test_backfill_requires_step_adjacency(self) -> None:
        records = [
            _header(),
            _transition(0),
            _transition(2, before=_view(state_version=2), after=_view(state_version=3)),
        ]
        with self.assertRaises(ValueError):
            ad.decode_raw_records(records)

    def test_backfill_successor_must_have_object_before(self) -> None:
        records = [
            _header(),
            _transition(0),
            _transition(1, before=["not", "an", "object"], after=_view()),
        ]
        # ValueError (clean), not a bare KeyError/TypeError from indexing.
        with self.assertRaises(ValueError):
            ad.decode_raw_records(records)

    def test_backfill_skips_unknown_kinds(self) -> None:
        before1 = _view(state_version=1)
        records = [
            _header(),
            _transition(0),
            {"kind": "mystery", "game_id": "g", "seed": 1},
            _transition(1, before=before1, after=_view(state_version=2)),
        ]
        decoded = ad.decode_raw_records(records)
        self.assertEqual(decoded[0]["observation_after"], before1)
        self.assertEqual(decoded[1]["kind"], "mystery")

    def test_null_after_is_missing_in_v1_and_v0_passes_through(self) -> None:
        records = [
            _header(),
            _transition(0, after=None),
            _transition(1, before=_view(state_version=1), after=_view(state_version=2)),
        ]
        decoded = ad.decode_raw_records(records)
        self.assertEqual(decoded[0]["observation_after"], _view(state_version=1))

        v0 = [_transition(0)]
        decoded_v0 = ad.decode_raw_records(v0)
        self.assertNotIn("observation_after", decoded_v0[0])

    def test_seat_form_card_id_decode_and_errors(self) -> None:
        chosen = {
            "type": "play_to_dutch",
            "source": {"pile": "blitz"},
            "card_id": "0:blue:1",
            "target_color": "blue",
        }
        decoded = ad.decode_raw_records(
            [_header(), _transition(0, chosen=chosen, after=_view())]
        )
        self.assertEqual(decoded[0]["chosen"]["card_id"], "p0-uuid:blue:1")
        self.assertEqual(decoded[0]["player_id"], "p0-uuid")

        unmapped = dict(chosen, card_id="7:blue:1")
        with self.assertRaises(ValueError):
            ad.decode_raw_records([_header(), _transition(0, chosen=unmapped, after=_view())])

        bad_number = dict(chosen, card_id="0:blue:x")
        with self.assertRaises(ValueError):
            ad.decode_raw_records([_header(), _transition(0, chosen=bad_number, after=_view())])

        uuid_chosen = dict(
            chosen, card_id="00000000-0000-4000-8000-0000000000aa:blue:1"
        )
        decoded = ad.decode_raw_records(
            [_header(), _transition(0, chosen=uuid_chosen, after=_view())]
        )
        self.assertEqual(
            decoded[0]["chosen"]["card_id"],
            "00000000-0000-4000-8000-0000000000aa:blue:1",
        )


if __name__ == "__main__":
    unittest.main()
