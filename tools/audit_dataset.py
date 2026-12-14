#!/usr/bin/env python3
"""Audit collector output and the dataset built from it.

Purpose
-------
This is an independent check of the ``collect -> build-dataset`` pipeline used by
``bot-ml1``. It re-derives the expected feature values directly from the raw
public game views and compares them with the compact records written to the
dataset shards. Because the re-derivation is written separately from the Rust
encoders, it can catch mistakes in index math, offsets, normalization, and
dedupe/split bookkeeping that Rust-side unit tests would share.

When to use it
--------------
Run it after collecting data and building a dataset, before starting model
training (M4). Run it again whenever the collector, validator, feature schema,
encoder, or dataset builder changes. It is intentionally data-driven: it checks
the real artifacts on disk rather than a synthetic fixture.

Usage
-----
    python3 tools/audit_dataset.py \
        --raw data/raw/smoke-001 \
        --dataset data/dataset/smoke-001

To also verify that rebuilding from the same raw input with the same seed is
deterministic, pass a second dataset directory:

    python3 tools/audit_dataset.py \
        --raw data/raw/smoke-001 \
        --dataset data/dataset/smoke-001 \
        --rerun data/dataset/smoke-001-rerun

See ``tools/README.md`` for the full procedure, pass criteria, and notes on
expected non-failures (for example, duplicate records). No third-party Python
packages are required; standard library only (zstd-compressed raw runs,
ticket 18, use the stdlib ``compression.zstd`` module, Python 3.14+).

Exit status
-----------
    0   all checks passed (warnings may still be printed)
    1   at least one check failed
    2   bad arguments or unreadable input

Schema coupling
---------------
The constants below mirror ``crates/ml/src/features/schema.rs`` and the encoder
modules. If the feature schema changes in v2, update them here (or add a v2
profile) so this audit keeps checking the right layout.
"""

from __future__ import annotations

import argparse
import glob
import json
import math
import os
import sys
from collections import defaultdict
from typing import Any, Dict, List, Optional, Set, Tuple

# ---------------------------------------------------------------------------
# Schema v1 constants.
# ---------------------------------------------------------------------------

SCHEMA_VERSION = "ml-feature-schema-v1"
INPUT_DIM = 3745
CARD_COUNT = 160
LOCATION_CLASSES = 22

CARD_GROUP_LEN = CARD_COUNT * LOCATION_CLASSES  # 3520
PLAYER_GROUP_LEN = 4 * 38                        # 152
DUTCH_GROUP_LEN = 16 * 4                         # 64
CONTEXT_GROUP_LEN = 9                            # 9
NONCARD_GROUP_LEN = PLAYER_GROUP_LEN + DUTCH_GROUP_LEN + CONTEXT_GROUP_LEN  # 225

COLORS = ("blue", "red", "yellow", "green")
COLOR_INDEX = {color: i for i, color in enumerate(COLORS)}  # encoder order
PHASE_INDEX = {
    "waiting": 0,
    "ready": 1,
    "in_progress": 2,
    "round_over": 3,
    "finished": 4,
}

NORMALIZATION = {
    "max_round": 10.0,
    "max_target_score": 100.0,
    "max_blitz_count": 10.0,
    "max_wood_count": 30.0,
    "max_hand_count": 30.0,
    "max_post_count": 10.0,
    "max_dutch_pile_count": 10.0,
    "max_completed_piles": 16.0,
    "max_total_dutch_cards": 160.0,
}

# Non-card feature slots that are numeric rather than binary, per player.
# Mirrors noncard_is_binary() in crates/ml/src/features/state_encoder.rs.
PLAYER_NUMERIC_SLOTS = {0, 1, 2, 3, 4, 5, 6, 7, 17, 22, 27, 32, 37}
NONCARD_IS_BINARY = (
    [i not in PLAYER_NUMERIC_SLOTS for i in range(38)] * 4
    + [True, False, False, True] * 16  # Dutch: occupied, top, count, complete
    + [False, False]                   # context: round, target score
    + [True] * 5                       # context: phase one-hot
    + [False, False]                   # context: completed piles, total cards
)

FLOAT_TOLERANCE = 1e-5  # Rust f32 values round-tripped through JSON


class Audit:
    """Collects failures and informational notes.

    ``known_damage`` lists check IDs whose failures are deliberate and
    accepted (ticket 17: the raw collector manifest still records the
    pre-damage corpus, so its record-count check is expected to fail).
    Those failures are demoted to notes instead of failing the run.
    """

    def __init__(self, known_damage: Optional[Set[str]] = None) -> None:
        self.failures: List[Tuple[Optional[str], str]] = []
        self.notes: List[str] = []
        self.known_damage: Set[str] = set(known_damage or ())
        self.matched_known: Set[str] = set()

    def check(self, condition: bool, message: str, check_id: Optional[str] = None) -> None:
        if condition:
            return
        if check_id and check_id in self.known_damage:
            self.matched_known.add(check_id)
            self.notes.append(f"known damage (expected) [{check_id}]: {message}")
            return
        self.failures.append((check_id, message))

    def note(self, message: str) -> None:
        self.notes.append(message)


def clamp_unit(value: float) -> float:
    """Rust's f32::clamp(0.0, 1.0)."""
    return min(1.0, max(0.0, value))


def read_jsonl(path: str) -> List[Dict[str, Any]]:
    """Read a plain JSONL file, ignoring blank lines."""
    with open(path, encoding="utf-8") as handle:
        return [json.loads(line) for line in handle if line.strip()]


def zstd_available() -> bool:
    """Whether stdlib ``compression.zstd`` can be imported on this Python."""
    try:
        import compression.zstd  # noqa: F401
    except ImportError:
        return False
    return True


def _seat_player(header: Dict[int, str], seat: Any) -> str:
    if isinstance(seat, bool) or not isinstance(seat, int) or seat not in header:
        raise ValueError(f"seat {seat!r} is not present in the v1 header seat map")
    return header[seat]


def _decode_card_tuple(value: Any, header: Dict[int, str]) -> Any:
    """Decode one v1 ``[seat, color, number]`` tuple to the v0 card object."""
    if value is None or isinstance(value, dict):
        return value
    if isinstance(value, list):
        if len(value) != 3:
            raise ValueError(f"v1 card tuple {value!r} does not have exactly 3 elements")
        seat, color, number = value
        owner = _seat_player(header, seat)
        if color not in COLORS:
            raise ValueError(f"v1 card color {color!r} is not one of {COLORS}")
        # Item 8: the number must be a JSON integer in u8 range (booleans,
        # floats, and strings are format errors at decode time).
        if isinstance(number, bool) or not isinstance(number, int) or not 0 <= number <= 255:
            raise ValueError(f"v1 card number {number!r} is not an unsigned integer in u8 range")
        return {
            "id": f"{owner}:{color}:{number}",
            "owner": owner,
            "color": color,
            "number": number,
        }
    raise ValueError(f"v1 card position {value!r} is not null, a card object, or a tuple")


def _decode_seat_ref(value: Any, header: Dict[int, str]) -> Any:
    if isinstance(value, bool):
        raise ValueError(f"player reference {value!r} is neither a seat nor a player id")
    if isinstance(value, int):
        return _seat_player(header, value)
    return value


def _decode_view_v1(view: Dict[str, Any], header: Dict[int, str]) -> Dict[str, Any]:
    """Decode a v1 compact view to the v0 ``PublicGameView`` JSON shape."""
    import copy

    if not isinstance(view, dict):
        raise ValueError(f"v1 observation {view!r} is not an object")
    out = copy.deepcopy(view)
    for score in out.get("scores", []):
        if isinstance(score, dict) and "seat" in score:
            score["player_id"] = _seat_player(header, score.pop("seat"))
    for player in out.get("players", []):
        if "player_id" not in player:
            player["player_id"] = _seat_player(header, player["seat"])
        player["post_piles"] = [
            [_decode_card_tuple(card, header) for card in pile]
            for pile in player.get("post_piles", [])
        ]
        for top in ("blitz_top", "wood_top"):
            if top in player:
                player[top] = _decode_card_tuple(player[top], header)
    dutch = out.get("dutch_piles", {})
    for color in list(dutch.keys()):
        piles = []
        for pile in dutch[color]:
            pile = dict(pile)
            pile["cards"] = [_decode_card_tuple(c, header) for c in pile.get("cards", [])]
            piles.append(pile)
        dutch[color] = piles
    if "blitzer" in out:
        out["blitzer"] = _decode_seat_ref(out["blitzer"], header)
    if "winners" in out:
        out["winners"] = [_decode_seat_ref(w, header) for w in out["winners"]]
    return out


def _decode_card_ids(value: Any, header: Dict[int, str]) -> None:
    """Rewrite seat-form action ``card_id`` values in place (nested walk).

    Round-1 item 10: an id that looks seat-form (canonical small-int
    first segment + known color) but whose seat is unmapped or whose
    number is invalid is a ValueError, never a silent pass-through;
    genuine UUID-form ids pass through unchanged.
    """
    if isinstance(value, dict):
        for key, entry in list(value.items()):
            if key == "card_id" and isinstance(entry, str):
                parts = entry.rsplit(":", 2)
                if len(parts) == 3:
                    seat_str, color, number = parts
                    try:
                        seat = int(seat_str)
                    except ValueError:
                        seat = -1
                    seat_form = (
                        0 <= seat <= 255
                        and str(seat) == seat_str
                        and color in COLORS
                    )
                    if seat_form:
                        if seat not in header:
                            raise ValueError(
                                f"card_id {entry!r} is seat-form but seat {seat} "
                                "is not in the v1 header seat map"
                            )
                        try:
                            num = int(number)
                        except ValueError:
                            num = -1
                        if not 0 <= num <= 255:
                            raise ValueError(
                                f"card_id {entry!r} is seat-form but number "
                                f"{number!r} is not a valid u8"
                            )
                        value[key] = f"{header[seat]}:{color}:{number}"
            else:
                _decode_card_ids(entry, header)
    elif isinstance(value, list):
        for item in value:
            _decode_card_ids(item, header)


def _decode_record_v1(record: Dict[str, Any], header: Dict[int, str]) -> Dict[str, Any]:
    import copy

    out = copy.deepcopy(record)
    if out.get("kind") == "transition":
        if "observation_before" in out:
            out["observation_before"] = _decode_view_v1(out["observation_before"], header)
        if out.get("observation_after") is not None:
            out["observation_after"] = _decode_view_v1(out["observation_after"], header)
        if "player_id" not in out:
            out["player_id"] = _seat_player(header, out["seat"])
        _decode_card_ids(out, header)
    elif out.get("kind") == "game_end":
        for score in out.get("scores", []):
            if isinstance(score, dict) and "seat" in score:
                score["player_id"] = _seat_player(header, score.pop("seat"))
        if "winners" in out:
            out["winners"] = [_decode_seat_ref(w, header) for w in out["winners"]]
        if "blitzer" in out:
            out["blitzer"] = _decode_seat_ref(out["blitzer"], header)
    return out


def decode_raw_records(records: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    """Decode v0/v1 raw records to the v0 shapes the audit checks.

    Ticket 19: a ``header`` record switches the rest of the file to v1
    decoding (seat map, ``[seat, color, number]`` card tuples, seat-form
    references) and is consumed rather than yielded; a v1 transition with
    no ``observation_after`` is backfilled from the next transition in
    the same game and round. Round-1 items 7–9: the header is only valid
    as the first record and its game_id/seed must match body records,
    the backfill successor is the next transition (unknown kinds
    skipped) with step adjacency. Mirrors ``RawRecordReader`` in
    ``crates/ml/src/dataset/raw_io.rs``; keep in sync.
    """
    import copy

    header: Dict[int, str] = {}
    header_game_id: Any = None
    header_seed: Any = None
    seen_header = False
    decoded: List[Tuple[Dict[str, Any], bool]] = []
    for position, record in enumerate(records):
        if record.get("kind") == "header":
            # Item 7: a header is only valid as the first record (the
            # readers above strip blank lines, so position 0 is the
            # first non-empty line); a second header is rejected too.
            if seen_header:
                raise ValueError("duplicate v1 header record")
            if position != 0:
                raise ValueError(
                    "v1 header record is only valid as the first non-empty line"
                )
            if record.get("format_version") != 1:
                raise ValueError(
                    f"unsupported raw format_version {record.get('format_version')!r} "
                    "(this reader supports v0 and v1)"
                )
            header = {}
            seen_ids: Set[str] = set()
            for entry in record.get("players", []):
                seat = entry["seat"]
                if isinstance(seat, bool) or not isinstance(seat, int) or not 0 <= seat <= 255:
                    raise ValueError(f"v1 header seat {seat!r} is not an integer in u8 range")
                if seat in header:
                    raise ValueError(f"v1 header maps seat {seat} more than once")
                player_id = entry["player_id"]
                if player_id in seen_ids:
                    raise ValueError(f"v1 header maps player {player_id} more than once")
                seen_ids.add(player_id)
                header[seat] = player_id
            header_game_id = record.get("game_id")
            header_seed = record.get("seed")
            seen_header = True
            continue
        was_v1 = seen_header
        if was_v1:
            # Item 7: body records must agree with the header game_id /
            # seed when both sides carry them.
            if header_game_id is not None and "game_id" in record:
                if record["game_id"] != header_game_id:
                    raise ValueError(
                        f"record game_id {record['game_id']!r} does not match "
                        f"header game_id {header_game_id!r}"
                    )
            if header_seed is not None and "seed" in record:
                if record["seed"] != header_seed:
                    raise ValueError(
                        f"record seed {record['seed']!r} does not match "
                        f"header seed {header_seed!r}"
                    )
            record = _decode_record_v1(record, header)
        decoded.append((record, was_v1))

    out = [record for record, _ in decoded]
    for index, (record, was_v1) in enumerate(decoded):
        if (
            was_v1
            and record.get("kind") == "transition"
            and record.get("observation_after") is None
        ):
            # Adjudication 3: successor = next transition (unknown kinds
            # skipped), same game+round, step-adjacent, with an object
            # observation_before — otherwise a clean ValueError.
            successor = None
            for candidate in out[index + 1:]:
                if candidate.get("kind") == "transition":
                    successor = candidate
                    break
            step = record.get("step")
            next_step = successor.get("step") if successor is not None else None
            if (
                successor is None
                or successor.get("game_id") != record.get("game_id")
                or successor.get("round") != record.get("round")
                or not isinstance(step, int)
                or isinstance(step, bool)
                or not isinstance(next_step, int)
                or isinstance(next_step, bool)
                or next_step != step + 1
                or not isinstance(successor.get("observation_before"), dict)
            ):
                raise ValueError(
                    "transition is missing observation_after and has no following "
                    "transition in the same game and round with step adjacency "
                    "to backfill from"
                )
            record["observation_after"] = copy.deepcopy(successor["observation_before"])
    return out


def read_raw_jsonl(path: str) -> List[Dict[str, Any]]:
    """Read a raw collector file: plain ``.jsonl`` or zstd ``.jsonl.zst``,
    in v0 or v1 record format (decoded to v0 shapes, ticket 19).

    Ticket 18 made the collector write ``.jsonl.zst``; this audit is a
    production reader of the raw corpus, so it decompresses by extension
    (stdlib ``compression.zstd`` only, no third-party packages).
    Keep in sync with the collector writer constants in
    ``crates/bot/src/bin/collect.rs`` (``COMPRESSION_EXTENSION``) and the
    Rust readers in ``crates/ml/src/dataset/raw_io.rs`` /
    ``crates/server/src/replay.rs`` (ticket 18 round-1 item 13f).
    """
    if path.endswith(".zst"):
        try:
            from compression.zstd import open as zstd_open
        except ImportError as exc:
            raise RuntimeError(
                "reading .jsonl.zst raw files requires Python 3.14+ "
                "(stdlib compression.zstd); use a newer Python or audit a "
                "decompressed copy"
            ) from exc
        with zstd_open(path, "rt", encoding="utf-8") as handle:
            raw = [json.loads(line) for line in handle if line.strip()]
        return decode_raw_records(raw)
    return decode_raw_records(read_jsonl(path))


# ---------------------------------------------------------------------------
# Raw collector audit.
# ---------------------------------------------------------------------------


def audit_raw(raw_dir: str, audit: Audit) -> Tuple[Dict[Tuple[str, int], Dict[str, Any]], Set[str]]:
    """Validate raw collector records and index every distinct game state.

    Returns a map from ``(game_id, state_version)`` to the encoded
    ``observation_before`` view, plus the set of game IDs seen.
    """
    files = sorted(
        glob.glob(os.path.join(raw_dir, "*.jsonl"))
        + glob.glob(os.path.join(raw_dir, "*.jsonl.zst"))
    )
    # One file per logical game (ticket 18 round-1 item 9, mirrored here so
    # a plain+zstd twin does not inflate the manifest game count): strip a
    # trailing .zst for grouping, plain sorts first and wins.
    logical: Dict[str, str] = {}
    for path in files:
        key = path[: -len(".zst")] if path.endswith(".zst") else path
        logical.setdefault(key, path)
    files = sorted(logical.values())
    audit.check(bool(files), f"no raw *.jsonl[.zst] files under {raw_dir}")

    raw_manifest: Dict[str, Any] = {}
    manifest_path = os.path.join(raw_dir, "manifest.json")
    if os.path.isfile(manifest_path):
        with open(manifest_path, encoding="utf-8") as handle:
            raw_manifest = json.load(handle)
    else:
        audit.note(f"no {manifest_path}; skipping raw manifest checks")

    # Ticket 18 game_summaries cross-check (round-1 item 13e): when the
    # collector manifest carries them, each summary must match the terminal
    # record recomputed from the raw file below. Absent on legacy manifests.
    summaries_by_index: Dict[int, Dict[str, Any]] = {}
    raw_summaries = raw_manifest.get("game_summaries")
    if isinstance(raw_summaries, list) and raw_summaries:
        manifest_games = raw_manifest.get("games")
        if isinstance(manifest_games, int):
            audit.check(
                len(raw_summaries) <= manifest_games,
                f"manifest game_summaries={len(raw_summaries)} exceeds "
                f"manifest games={manifest_games}",
            )
        for summary in raw_summaries:
            if isinstance(summary, dict) and isinstance(summary.get("index"), int):
                summaries_by_index.setdefault(summary["index"], summary)
            else:
                audit.check(False, "manifest game_summaries: entry without integer index")

    states: Dict[Tuple[str, int], Dict[str, Any]] = {}
    game_ids: Set[str] = set()
    transitions = 0
    rejected = 0
    not_in_candidates = 0
    game_end_count = 0

    for path in files:
        try:
            records = read_raw_jsonl(path)
        except Exception as exc:  # decode/parse failure is an audit failure
            audit.check(False, f"{path}: cannot read raw file: {exc}")
            continue
        audit.check(bool(records), f"{path}: empty file")
        transition_records = [r for r in records if r.get("kind") == "transition"]
        end_records = [r for r in records if r.get("kind") == "game_end"]
        game_end_count += len(end_records)

        audit.check(len(end_records) == 1, f"{path}: {len(end_records)} game_end records")
        audit.check(
            bool(records) and records[-1].get("kind") == "game_end",
            f"{path}: game_end is not the last record",
        )
        for end in end_records:
            audit.check(end.get("finished") is True, f"{path}: game_end reports finished=false")
            scores = {s["player_id"]: s["score"] for s in end.get("scores", [])}
            audit.check(len(end.get("scores", [])) == raw_manifest.get("players", 4),
                        f"{path}: unexpected score count")
            audit.check(bool(end.get("winners")), f"{path}: no winners recorded")
            audit.check(all(w in scores for w in end.get("winners", [])),
                        f"{path}: winner missing from scores")
            audit.check(end.get("blitzer") in scores, f"{path}: blitzer missing from scores")
            target = raw_manifest.get("target_score")
            if target is not None:
                audit.check(bool(scores) and max(scores.values()) >= target,
                            f"{path}: no score reached target_score {target}")

        if summaries_by_index and len(end_records) == 1:
            stem = os.path.basename(path)
            for suffix in (".jsonl.zst", ".jsonl"):
                if stem.endswith(suffix):
                    stem = stem[: -len(suffix)]
                    break
            try:
                summary_index = int(stem.rsplit("-", 1)[-1])
            except ValueError:
                summary_index = None
            if summary_index is not None:
                summary = summaries_by_index.get(summary_index)
                audit.check(
                    summary is not None,
                    f"{path}: manifest game_summaries has no entry for index {summary_index}",
                )
                if summary is not None:
                    end = end_records[0]
                    expected_steps = max(
                        (r["step"] for r in transition_records if isinstance(r.get("step"), int)),
                        default=None,
                    )
                    audit.check(summary.get("file") == os.path.basename(path),
                                f"{path}: game_summary file {summary.get('file')!r} "
                                f"!= {os.path.basename(path)!r}")
                    audit.check(summary.get("records") == len(records),
                                f"{path}: game_summary records {summary.get('records')} "
                                f"!= {len(records)}")
                    audit.check(summary.get("steps") == expected_steps,
                                f"{path}: game_summary steps {summary.get('steps')} "
                                f"!= {expected_steps}")
                    audit.check(summary.get("scores") == end.get("scores"),
                                f"{path}: game_summary scores differ from game_end scores")
                    audit.check(summary.get("winners") == end.get("winners"),
                                f"{path}: game_summary winners differ from game_end winners")
                    audit.check(summary.get("blitzer") == end.get("blitzer"),
                                f"{path}: game_summary blitzer differs from game_end blitzer")

        record_ids = {r.get("game_id") for r in records}
        audit.check(len(record_ids) == 1, f"{path}: records do not share one game_id")
        if len(record_ids) != 1 or None in record_ids:
            continue
        game_id = next(iter(record_ids))
        game_ids.add(game_id)

        last_round = 0
        last_state_version = -1
        for index, record in enumerate(transition_records):
            transitions += 1
            before = record["observation_before"]
            after = record["observation_after"]

            audit.check(record.get("step") == index,
                        f"{path}: step {record.get('step')} != {index}")
            audit.check(before.get("phase") == "in_progress",
                        f"{path}: transition {index} phase is {before.get('phase')}")
            audit.check(before.get("round", 0) >= 1 and before["round"] >= last_round,
                        f"{path}: round regressed at step {index}")
            audit.check(before.get("state_version", -1) >= last_state_version,
                        f"{path}: state_version regressed at step {index}")
            last_round = before["round"]
            last_state_version = before["state_version"]

            if record.get("accepted"):
                audit.check(
                    after["state_version"] == before["state_version"] + 1,
                    f"{path}: accepted action did not advance state_version at step {index}",
                )
            else:
                rejected += 1
                audit.check(
                    after["state_version"] == before["state_version"],
                    f"{path}: rejected action changed state_version at step {index}",
                )

            chosen = record.get("chosen")
            if not any(candidate.get("action") == chosen for candidate in record.get("candidates", [])):
                not_in_candidates += 1

            key = (game_id, before["state_version"])
            if key in states:
                audit.check(states[key] == before,
                            f"{path}: same (game_id, state_version) has different views: {key}")
            else:
                states[key] = before

    if raw_manifest:
        audit.check(raw_manifest.get("games") == len(files),
                    f"raw manifest games={raw_manifest.get('games')} but found {len(files)} files",
                    check_id="raw.manifest.games")
        audit.check(raw_manifest.get("records") == transitions + game_end_count,
                    f"raw manifest records={raw_manifest.get('records')} but found "
                    f"{transitions + game_end_count}",
                    check_id="raw.manifest.records")

    if transitions:
        rate = rejected / transitions
        if rate > 0.05:
            audit.note(f"{rejected}/{transitions} rejected actions ({rate:.1%}); investigate policies")
    if not_in_candidates:
        audit.note(f"{not_in_candidates} chosen actions were not present in candidates")
    audit.note(f"raw: {len(files)} games, {transitions} transitions, "
               f"{len(states)} distinct states, {rejected} rejected actions")
    return states, game_ids


# ---------------------------------------------------------------------------
# Independent feature re-derivation.
# ---------------------------------------------------------------------------


def card_index(seat: int, color: str, number: int) -> Optional[int]:
    """Mirror card_index(): seat * 40 + color_index * 10 + (number - 1)."""
    if seat >= 4 or color not in COLOR_INDEX or not 1 <= number <= 10:
        return None
    return seat * 40 + COLOR_INDEX[color] * 10 + (number - 1)


def expected_card_classes(view: Dict[str, Any]) -> List[int]:
    """Re-encode the card-location classes from a public game view."""
    classes = [0] * CARD_COUNT
    seat_of = {p["player_id"]: p["seat"] for p in view.get("players", [])}

    for player in view.get("players", []):
        seat = player["seat"]
        if seat >= 4:
            continue
        blitz = player.get("blitz_top")
        if blitz:
            index = card_index(seat, blitz["color"], blitz["number"])
            if index is not None:
                classes[index] = seat * 5 + 1  # Blitz slot

        posts = player.get("post_piles", [])
        for slot, pile in enumerate(posts[:3]):
            if pile:
                card = pile[-1]
                index = card_index(seat, card["color"], card["number"])
                if index is not None:
                    classes[index] = seat * 5 + 2 + slot  # Post1..Post3

        wood = player.get("wood_top")
        if wood:
            index = card_index(seat, wood["color"], wood["number"])
            if index is not None:
                classes[index] = seat * 5 + 5  # Wood slot

    # Every card in a central Dutch pile gets class 21, not just the top.
    for color in COLORS:
        for pile in view["dutch_piles"].get(color, []):
            for card in pile.get("cards", []):
                seat = seat_of.get(card["owner"])
                if seat is None:
                    continue
                index = card_index(seat, card["color"], card["number"])
                if index is not None:
                    classes[index] = 21

    return classes


def fill_top(out: List[float], base: int, card: Optional[Dict[str, Any]]) -> None:
    """Mirror fill_top(): color one-hot plus number / 10."""
    if card is None:
        return
    color_slot = COLOR_INDEX.get(card["color"], 4)
    if color_slot < 4:
        out[base + color_slot] = 1.0
    out[base + 4] = card["number"] / 10.0


def expected_noncard_dense(view: Dict[str, Any]) -> List[float]:
    """Re-encode player + central Dutch + context features in group order."""
    out = [0.0] * NONCARD_GROUP_LEN
    target = float(max(view.get("target_score", 0), 1))
    scores = {s["player_id"]: s for s in view.get("scores", [])}
    dutch = view["dutch_piles"]

    for player in view.get("players", []):
        seat = player["seat"]
        if seat >= 4:
            continue
        base = seat * 38
        score = scores.get(player["player_id"])
        out[base] = (score["score"] if score else 0) / target
        out[base + 1] = (score["round_score"] if score else 0) / target
        out[base + 2] = clamp_unit(player.get("blitz_count", 0) / NORMALIZATION["max_blitz_count"])
        out[base + 3] = clamp_unit(player.get("wood_count", 0) / NORMALIZATION["max_wood_count"])
        out[base + 4] = clamp_unit(player.get("hand_count", 0) / NORMALIZATION["max_hand_count"])

        posts = player.get("post_piles", [])
        for i in range(3):
            pile = posts[i] if i < len(posts) else []
            out[base + 5 + i] = clamp_unit(len(pile) / NORMALIZATION["max_post_count"])

        blitz = player.get("blitz_top")
        wood = player.get("wood_top")
        out[base + 8] = 1.0 if blitz else 0.0
        out[base + 9] = 1.0 if wood else 0.0
        for i in range(3):
            pile = posts[i] if i < len(posts) else []
            out[base + 10 + i] = 1.0 if pile else 0.0

        fill_top(out, base + 13, blitz)
        fill_top(out, base + 18, wood)
        for i in range(3):
            pile = posts[i] if i < len(posts) else []
            fill_top(out, base + 23 + i * 5, pile[-1] if pile else None)

    for color_index_value, color in enumerate(COLORS):
        piles = dutch.get(color, [])
        for slot in range(4):
            if slot >= len(piles):
                continue
            pile = piles[slot]
            base = PLAYER_GROUP_LEN + (color_index_value * 4 + slot) * 4
            out[base] = 1.0
            out[base + 1] = clamp_unit((pile.get("top") or 0) / 10.0)
            out[base + 2] = clamp_unit(
                len(pile.get("cards", [])) / NORMALIZATION["max_dutch_pile_count"]
            )
            out[base + 3] = 1.0 if pile.get("complete") else 0.0

    context_base = PLAYER_GROUP_LEN + DUTCH_GROUP_LEN
    out[context_base] = clamp_unit(view.get("round", 0) / NORMALIZATION["max_round"])
    out[context_base + 1] = clamp_unit(view.get("target_score", 0) / NORMALIZATION["max_target_score"])
    phase = PHASE_INDEX.get(view.get("phase"))
    if phase is not None:
        out[context_base + 2 + phase] = 1.0
    completed = sum(1 for color in COLORS for pile in dutch.get(color, []) if pile.get("complete"))
    total_cards = sum(len(pile.get("cards", [])) for color in COLORS for pile in dutch.get(color, []))
    out[context_base + 7] = clamp_unit(completed / NORMALIZATION["max_completed_piles"])
    out[context_base + 8] = clamp_unit(total_cards / NORMALIZATION["max_total_dutch_cards"])

    return out


def unpack_noncard(record: Dict[str, Any], audit: Audit) -> List[float]:
    """Interleave the stored numeric/binary vectors back into group order."""
    numeric = record.get("numeric", [])
    binary = record.get("binary", [])
    out: List[float] = []
    ni = bi = 0
    for is_binary in NONCARD_IS_BINARY:
        if is_binary:
            if bi >= len(binary):
                audit.check(False, "binary vector shorter than the schema mask")
                return out
            out.append(binary[bi])
            bi += 1
        else:
            if ni >= len(numeric):
                audit.check(False, "numeric vector shorter than the schema mask")
                return out
            out.append(numeric[ni])
            ni += 1
    audit.check(ni == len(numeric) and bi == len(binary),
                "numeric/binary vectors longer than the schema mask")
    return out


def matches(expected: List[float], actual: List[float]) -> bool:
    """Compare with a tolerance for Rust f32 -> JSON -> Python f64 rounding."""
    return len(expected) == len(actual) and all(
        math.isclose(a, b, rel_tol=FLOAT_TOLERANCE, abs_tol=FLOAT_TOLERANCE)
        for a, b in zip(expected, actual)
    )


# ---------------------------------------------------------------------------
# Dataset audit.
# ---------------------------------------------------------------------------


def audit_dataset(
    dataset_dir: str,
    states: Dict[Tuple[str, int], Dict[str, Any]],
    raw_games: Set[str],
    audit: Audit,
) -> Dict[str, List[Dict[str, Any]]]:
    """Validate manifest/shards and re-derive every encoded feature vector."""
    manifest_path = os.path.join(dataset_dir, "manifest.json")
    with open(manifest_path, encoding="utf-8") as handle:
        manifest = json.load(handle)

    audit.check(manifest.get("feature_schema_version") == SCHEMA_VERSION,
                f"schema version is {manifest.get('feature_schema_version')}")
    audit.check(manifest.get("dimension") == INPUT_DIM,
                f"dimension is {manifest.get('dimension')}, expected {INPUT_DIM}")
    audit.check(manifest.get("normalization") == NORMALIZATION,
                "manifest normalization differs from the audit profile")
    audit.check(manifest.get("excluded_records") == 0,
                f"excluded records: {manifest.get('excluded_by_reason')}")
    audit.check(manifest.get("skipped_games") == 0,
                f"{manifest.get('skipped_games')} games had no valid states")

    ids = {name: set(values) for name, values in manifest.get("game_ids", {}).items()}
    audit.check(set(ids) == {"train", "val", "test"}, "manifest game_ids keys are not train/val/test")
    for name in ("train", "val", "test"):
        audit.check(bool(ids.get(name)), f"{name} split has no games")
        audit.check(ids.get(name) == set(manifest.get(f"{name}_game_ids", [])),
                    f"{name}: nested and flat game ID lists disagree")

    audit.check(not (ids.get("train", set()) & ids.get("val", set()))
                and not (ids.get("train", set()) & ids.get("test", set()))
                and not (ids.get("val", set()) & ids.get("test", set())),
                "a game appears in more than one split")
    audit.check(set().union(*ids.values()) == raw_games,
                "dataset game IDs do not match the raw collector game IDs")

    shards: Dict[str, List[Dict[str, Any]]] = {}
    seen_keys: Set[Tuple[str, int]] = set()
    class_mismatches = dense_mismatches = 0

    for name in ("train", "val", "test"):
        shard_path = os.path.join(dataset_dir, f"{name}.jsonl")
        records = read_jsonl(shard_path)
        shards[name] = records
        audit.check(len(records) == manifest.get("sample_counts", {}).get(name),
                    f"{name}: shard line count differs from sample_counts")
        audit.check(len(records) == manifest.get(f"{name}_samples"),
                    f"{name}: shard line count differs from flat sample count")

        for record in records:
            game_id = record.get("game_id")
            state_version = record.get("state_version")
            audit.check(game_id in ids.get(name, set()),
                        f"{name}: record from foreign game {game_id}")
            key = (game_id, state_version)
            audit.check(key not in seen_keys, f"duplicate dataset key {key}")
            seen_keys.add(key)

            classes = record.get("card_classes", [])
            numeric = record.get("numeric", [])
            binary = record.get("binary", [])
            audit.check(len(classes) == CARD_COUNT, f"{name}: card_classes has {len(classes)} entries")
            audit.check(len(numeric) + len(binary) == NONCARD_GROUP_LEN,
                        f"{name}: non-card vectors have {len(numeric) + len(binary)} entries")
            audit.check(all(0 <= c < LOCATION_CLASSES for c in classes),
                        f"{name}: card class out of range")
            audit.check(all(math.isfinite(v) for v in numeric),
                        f"{name}: non-finite numeric value")
            audit.check(all(v == 0.0 or v == 1.0 for v in binary),
                        f"{name}: binary feature is not 0.0 or 1.0")

            if key not in states:
                audit.check(False, f"dataset state missing from raw records: {key}")
                continue
            view = states[key]
            audit.check(record.get("round") == view.get("round"),
                        f"{name}: round metadata differs from raw view for {key}")

            if expected_card_classes(view) != classes:
                class_mismatches += 1
            if not matches(expected_noncard_dense(view), unpack_noncard(record, audit)):
                dense_mismatches += 1

    audit.check(class_mismatches == 0, f"{class_mismatches} card-class vectors differ from raw views")
    audit.check(dense_mismatches == 0, f"{dense_mismatches} dense feature vectors differ from raw views")

    total = sum(len(records) for records in shards.values())
    # `states` is keyed by (game_id, state_version), so duplicates from rejected
    # actions are already collapsed and must not be subtracted again. Records
    # excluded as invalid_json were never parsed into `states`; every other
    # excluded state was indexed, so only those are subtracted.
    unparsed = sum(count for reason, count in manifest.get("excluded_by_reason", {}).items()
                   if reason.startswith("invalid_json"))
    expected_samples = (len(states)
                        - (manifest.get("excluded_records", 0) - unparsed))
    audit.check(total == expected_samples,
                f"sample accounting: {total} shards records != {expected_samples} "
                "(distinct states minus excluded states)")
    audit.note(f"dataset: {manifest.get('dataset_id')}, games={len(raw_games)}, "
               f"samples={total}, duplicates={manifest.get('duplicate_records')}")
    return shards


def audit_determinism(first: str, second: str, audit: Audit) -> None:
    """Check that two builds from the same raw input produce identical shards."""
    def load(directory: str) -> Tuple[Dict[str, Any], Dict[str, bytes]]:
        with open(os.path.join(directory, "manifest.json"), "rb") as handle:
            manifest = json.load(handle)
        shards = {}
        for name in ("train", "val", "test"):
            with open(os.path.join(directory, f"{name}.jsonl"), "rb") as handle:
                shards[name] = handle.read()
        return manifest, shards

    first_manifest, first_shards = load(first)
    second_manifest, second_shards = load(second)
    for key in ("game_ids", "sample_counts", "split_seed", "feature_schema_version", "dimension"):
        audit.check(first_manifest.get(key) == second_manifest.get(key),
                    f"determinism: manifest {key} differs between builds")
    for name in ("train", "val", "test"):
        audit.check(first_shards[name] == second_shards[name],
                    f"determinism: {name}.jsonl differs between builds")


def main(argv: Optional[List[str]] = None) -> int:
    parser = argparse.ArgumentParser(
        description="Audit raw collector output and a derived ML dataset (feature schema v1).",
        epilog="See tools/README.md for the full procedure and pass criteria.",
    )
    parser.add_argument("--raw", required=True, help="directory holding collector JSONL + manifest.json")
    parser.add_argument("--dataset", required=True, help="dataset directory from build-dataset")
    parser.add_argument("--rerun", help="optional second build from the same raw input, for determinism")
    parser.add_argument(
        "--known-damage",
        action="append",
        default=[],
        metavar="CHECK_ID",
        help="declare a check ID as an expected, deliberate failure (repeatable); "
             "such failures are reported as notes and do not fail the run. "
             "Current IDs: raw.manifest.games, raw.manifest.records. "
             "An ID that matches no failing check is an error, so typos cannot "
             "silently disable the audit.",
    )
    args = parser.parse_args(argv)

    # Preflight (ticket 18 round-1 item 6): if the raw run contains .zst
    # files but this Python lacks stdlib compression.zstd, fail ONCE with a
    # clear message (exit 2) instead of a per-file cascade.
    if glob.glob(os.path.join(args.raw, "*.jsonl.zst")) and not zstd_available():
        print(
            "error: raw run contains .jsonl.zst files but stdlib "
            "compression.zstd is unavailable on this Python; auditing "
            "compressed runs requires CPython 3.14+ with the optional "
            "compression.zstd module (plain .jsonl runs audit on any "
            "Python 3). Use a newer Python or audit a decompressed copy.",
            file=sys.stderr,
        )
        return 2

    audit = Audit(known_damage=set(args.known_damage))
    try:
        states, game_ids = audit_raw(args.raw, audit)
        audit_dataset(args.dataset, states, game_ids, audit)
        if args.rerun:
            audit_determinism(args.dataset, args.rerun, audit)
    except (OSError, ValueError, KeyError) as error:
        print(f"audit could not read input: {error}", file=sys.stderr)
        return 2

    for note in audit.notes:
        print(f"note: {note}")
    unused = audit.known_damage - audit.matched_known
    if unused:
        print("\nERROR: --known-damage named a check that did not fail:", file=sys.stderr)
        for check_id in sorted(unused):
            print(f" - {check_id}", file=sys.stderr)
        print("fix the ID (see --help) so the flag cannot mask a real regression",
              file=sys.stderr)
        return 2
    if audit.failures:
        print("\nFAIL")
        for check_id, failure in audit.failures:
            print(f" - {failure}")
            if check_id:
                print(f"   (check id: {check_id}; if this failure is deliberate, "
                      f"re-run with --known-damage {check_id})")
        return 1
    print("\nPASS: raw collector, dataset accounting, splits, and all re-encoded features agree")
    return 0


if __name__ == "__main__":
    sys.exit(main())
