# 19: Make the lossless collector size reductions (dedupe views, intern players, compact cards)

**What to build:** Three changes to the collector's record encoding that remove redundancy without
changing any information: stop storing a duplicated `observation_after`, refer to players by seat
instead of a 36-char UUID, and encode a card as a small tuple instead of a 123-byte object.

**Blocked by:** 18 (same writer). Use the rebuild test from 17 as the lossless harness.

**Status:** ready-for-demo

## Why

Measured on the previous seed-42 `data/raw/smoke-001` corpus (superseded by the seed-428
baseline; remeasure when implementing):

- **4763 of 4798 consecutive transition pairs (99.3%) have `after == next before` byte-for-byte**
  in `42-0` through `42-3`. A full observation is 3.4-3.6 KB, so about half of every log is
  duplicate view data.
- Every visible card is serialized as **123 bytes**:

  ```json
  {"id":"5800267d-84ab-4c91-a97f-72bd4e592571:red:4","owner":"5800267d-84ab-4c91-a97f-72bd4e592571","color":"red","number":4}
  ```

  The 36-char owner UUID appears twice, and `id` is *exactly* `owner:color:number`, so the whole
  object is derivable from `(seat, color, number)`. A view peaks at **86 visible cards**.
- The four player UUIDs repeat hundreds of times per line; `game_id`, `seed`, `state_version`, and
  `started_at` repeat every record.
- The compact shard format (`crates/ml/src/dataset/loader.rs:82`, `card_classes: [u8; 160]`)
  already proves one byte per card is enough for training.

## Parts

### A. Omit duplicate `observation_after`

- Record shape: `crates/ml/src/features/validation.rs:52-77` (`Record::Transition`).
- Writer: `collect.rs:286` (push) and `:137-146` (serialize). `records` is a `Vec<Record>` built
  up-front for a whole game, so adjacent records can be compared before serializing.
- Omit `after` when it equals the following transition's `before` in the same game and round. Keep
  it explicit when it differs, and for the last transition of a round/game.
- On read, backfill a missing `after` from the next record's `before`. Keep the in-memory
  `Record::Transition` type unchanged so consumers need no changes.
- The 35/4798 exceptions need a one-line explanation in the comments (likely a stall rotation or a
  between-step broadcast); confirm before assuming the 99.3% rule.

### B. Intern player handles

- Write one header record per game mapping `player_id -> seat`; refer to players by seat afterwards.
- Keep `player_id` on the transition (it is the acting player and is the join key for policy
  training), but drop the repeated `owner` UUID from card objects.

### C. Compact card encoding

- Encode a card as `[seat, color, number]` or as the existing `card_index` byte
  (`crates/ml/src/features/card_encoder.rs`, `seat * 40 + color_index * 10 + (number - 1)`).
  Prefer the tuple if replay must stay human-readable, the index if size wins.
- Add a `format_version` to the run manifest and keep reading v0 records.
- Provide `decode(record) -> PublicGameView` that reconstructs exactly what is stored today, so
  `build_dataset`, the policy loader, and replay keep consuming a normal `PublicGameView`.
- Do **not** drop the identity validation needs: duplicate-visible checks and owner checks must
  still see `(owner, color, number)`.

## Acceptance criteria

- [x] `parse(serialize(records)) == records` for all of `data/raw/smoke-001`, including the 35
      exceptions where `after` genuinely differs. (Verified round 1: 0 same-round exceptions
      on seed-428; round-boundary explicit afters round-trip; Rust corpus codec test.)
- [x] `decode(encode(view)) == view` for every view in `data/raw/smoke-001` (empty piles, absent
      tops, 2-player 5-post games, round-over views).
- [x] `build_dataset` produces byte-identical shards from v1 and v0 input for the same seed
      (the ticket-17 harness).
- [x] Replay frame building produces identical frames.
- [x] Measured size reduction on `data/raw/smoke-001` is reported: expect >=40% from part A alone
      and >=2x uncompressed after parts A-C. (−47.9% A alone; 6.40× A–C uncompressed.)
- [x] The hidden-id leak test still passes, and no new field can carry a hidden card.
- [x] The format version is recorded in `manifest.json` and in the dataset `source_files`
      provenance. (Round-1 shape: run-manifest `format_version`; dataset
      `raw_format_versions: Vec<u32>` aggregate set.)

## Notes

- These are storage changes only. If any card encoding starts to differ from `card_index`, or the
  dense input changes shape, that is a feature-schema change and belongs in a separate ticket.
- Consider gating the new format behind `--format v1` for one release so existing replay runs stay
  readable.
- Keep parts A/B/C in one ticket only because they edit the same writer and must be tested
  together; land them in that order.

## Comments

Implemented on `work/bot-ml1` (uncommitted, on top of ticket-18 `6c8aae0`). Status stays
`ready-for-agent`. The archival corpus `data/raw/smoke-001` was never modified — all
conversions/measurements ran on temp copies under `/tmp/v1probe/`; `shasum -a 256 -c
SHA256SUMS` in the corpus still passes for all 20 files.

### Design (as implemented)

- **Format v1, per game file:** first line is a header record
  `{"kind":"header","format_version":1,"game_id":...,"seed":...,"players":[{"seat":N,"player_id":"<uuid>"}...]}`
  mapping seat → player UUID. Stored records then refer to players by seat: transitions drop
  `player_id` (seat + header reconstruct it), view `players[]`/`scores[]` use `seat`,
  `blitzer`/`winners` are seat numbers, action `card_id`s are `"<seat>:<color>:<number>"`,
  and `game_end` scores/winners/blitzer are seat forms. Every visible card is the tuple
  `[seat, color, number]` (color as its string name); decode reconstructs
  `{"id":"<uuid>:<color>:<number>","owner":"<uuid>","color":...,"number":...}` exactly.
- **Part A:** a transition omits `observation_after` iff the next record is a transition in
  the same game+round whose `observation_before` equals it. Round-final (after =
  `round_over`, next before = next round's `in_progress`), same-round-exception, and
  game-final transitions keep it explicit. Readers backfill from the next decoded transition
  with one-record lookahead and error when no same-game+round successor exists (v1 only;
  v0 records missing the field surface to typed parsers exactly as before, preserving the
  policy loader's subset-record tolerance).
- **Collector:** `--format v0|v1`, default **v1** (v0 = rollback for one release; compression
  independent, still zstd level 10). Run `manifest.json` gains `"format_version": 1|0`;
  `game_summaries` keep UUID winners/scores and count decoded records (header excluded).
  V1 lines are produced by the ml encoder (`encode_raw_records_v1` in
  `crates/ml/src/dataset/raw_io.rs`); the collector only converts its in-memory records to
  the typed `RawRecord` and calls it.
- **Readers:** `RawRecordReader` (ml `raw_io`) is the centralized v0/v1 decode seam —
  extension-independent per-file header detection, header consumed internally, decoded
  v0-shaped JSON values — used by `build_dataset` (decode **before** validation/dedup, so
  duplicate-visible and owner checks see reconstructed `(owner,color,number)`) and by the
  policy loader (which then applies its lenient `RawLine` subset parse to the decoded
  values, preserving the acting-player join semantics: decoded records carry the same
  `player_id` as v0). Server replay carries the equivalent decode in its parser (it cannot
  depend on ml) plus header backfill; frames are identical (test below). The replay
  `Manifest` tolerates/parses `format_version` (`Option<u32>`, serde default for legacy),
  and the legacy tail reader additionally resolves seat-form winners. `tools/audit_dataset.py`
  decodes v1 the same way (`decode_raw_records`) before all checks, including the
  `game_summaries` cross-check against the decoded terminal record.
- **Dataset provenance:** `DatasetManifest` gains
  `raw_format_version: Option<String>` with `skip_serializing_if = "Option::is_none"` —
  `"v1"` for all-v1 inputs, `"mixed"` for v0+v1 inputs, absent for all-v0 inputs so v0
  manifest bytes are unchanged (ticket-17 `rebuild_smoke` still byte-matches). Mirrored on
  `BuildDatasetReport`.
- **Docs:** canonical v1 format description in `docs/ml.md` §4.2 (new subsection under the
  contract), `--format` in §4.1, v1 decode note in `tools/README.md`, one-liners in
  `DESIGN.md` §8 and `README.md` (Replay). No feature-schema/dense-input change.

### Exception measurement (seed-428 corpus, measured before implementing)

25,598 transitions in 20 games. Consecutive same-game+round pairs: 25,411 — **0 exceptions**
(`after == next.before` for every one; no stall-rotation or broadcast exceptions occur in
this corpus). All 167 cross-round `after != next.before` pairs are exactly round boundaries:
after-phase `round_over` (round N) → before-phase `in_progress` (round N+1, state_version +1).
The remaining 20 transitions are game-final (no successor). So 25,411 `observation_after`
values are omittable and 187 stay explicit (167 round-final + 20 game-final) — matching the
writer rule exactly. (The old seed-42 35/4798 figure does not reproduce on seed-428; the
stall-rotation hypothesis was checked in the data and is not needed to explain anything
here: between-step idle refreshes never changed the view in this corpus.)

### Size measurements (temp copy of seed-428, original v0 bytes = 387,076,516)

Method: a Python mirror encoder implementing the format above was applied to a temp copy of
the corpus (its v0 re-encode reproduced the original byte count exactly, `387,076,516`);
the converted copy was then decoded back with the updated audit decoder and asserted equal
to the original records for every file, built through the Rust `build_dataset` (shards
byte-identical, see below), and audited. Uncompressed totals over the 20 game files:

- **Part A alone** (omit duplicate `observation_after`, everything else v0):
  201,627,507 bytes — **−47.9% (1.92×)**, above the ≥40% expectation.
- **Parts A–C** (full v1, uncompressed): 60,529,437 bytes — **−84.4% (6.40×)**, above the
  ≥2× expectation.
- **v1 + zstd level 10** (the collector's write-time compression): 932,713 bytes total
  (415× vs plain v0; ticket-18's v0+zstd measured 1.48 MB).

### Tests added (red → green)

- `crates/ml/tests/raw_format_v1.rs` (new): v1 round-trip preserves records including the
  same-round exception, header/tuple/seat assertions, v0-through-same-reader, and
  `build_dataset` byte-identical shards v1-vs-v0 (manifests equal after normalizing only
  `source_files` + `raw_format_version`) plus identical policy-loader samples/counts.
  Red first: compile failures (no encoder/reader API, `RawRecord` not `Serialize`, no
  report field); green after implementation.
- `crates/ml/src/dataset/raw_io.rs` unit tests: backfill + explicit-after preservation,
  un-backfillable missing-after errors (EOF and next-round), unknown-seat/duplicate-header/
  bad-version errors, JSON-error-and-continue, format detection.
- `crates/server/src/replay.rs` tests: `v1_game_builds_identical_frames_to_v0` (red first:
  `invalid type: integer 0, expected a string` on seat refs; green after the replay decode)
  and `manifest_with_format_version_still_lists`.
- `crates/bot/tests/collect_format.rs` (new): default collector output is v1 (header,
  `format_version: 1`, seat-form transitions, omissions, no `"owner"` objects, summary
  counts = decoded records), decodes through the ml reader with UUIDs restored, and drives
  both replay listing/frames and `build_dataset` (provenance `"v1"`).
- `crates/bot/tests/collect_compression.rs` updated to pin `--format v0` explicitly (it
  keeps guarding the ticket-18 contract verbatim; added `format_version: 0` assertion).
- `crates/bot/src/bin/collect.rs` unit tests: v1 write → ml-reader round-trip (header,
  omission, explicit last after); hidden-id leak test extended to v1 lines + manifest
  `format_version`. One real bug found by the red run and fixed: views listing no players
  left the header seat map empty — the encoder now falls back to transition
  `(seat, player_id)` pairs.

### Exact check results

- `cargo fmt --all --check` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace` — all suites pass: 435 passed, 0 failed, 5 ignored.
- Guardrails on the legacy v0 corpus:
  `cargo test -p dutch-blitz-ml --test rebuild_smoke --test rebuild_fixture` — 6 passed
  (including byte-exact seed-428 rebuild and `SHA256SUMS` pin);
  `cargo test -p dutch-blitz-bot --test collect_compression` — 2 passed;
  `cd data/raw/smoke-001 && shasum -a 256 -c SHA256SUMS` — all OK;
  `python3 tools/audit_dataset.py --raw data/raw/smoke-001 --dataset data/dataset/smoke-001`
  — PASS, exit 0.
- Temp v1-converted seed-428 copy (`/tmp/v1probe/raw-v1`, plain `.jsonl` v1 + generated
  summaries): Rust `build-dataset --seed 428` produces train/val/test shards **byte-identical**
  to `data/dataset/smoke-001` (manifest equal after normalizing only `source_files` +
  `raw_format_version: "v1"`), and
  `python3 tools/audit_dataset.py --raw /tmp/v1probe/raw-v1 --dataset /tmp/v1probe/ds-v1`
  — PASS, exit 0 (summary cross-check active).
- Seed-94 all-simple CLI collect (default v1+zstd, release binary):
  `collect --games 1 --seed 94 --target-score 75 --players 2 --policy-mix simple`
  completed: 301,880 records → `94-0.jsonl.zst` (1,541,264 bytes), manifest
  `format_version: 1`. The in-binary unit test `seed_94_all_simple_game_completes` also passes.
- `graphify update .` run after code changes.

### Review round 1 fixes

Items 6–16 implemented (adjudications 1–5 respected; `## Review findings` untouched).
Status stays `ready-for-agent`; uncommitted.

- **6. Golden tripwire + richer fixtures.** `crates/ml/tests/generate_fixture.rs` now builds
  rich records (PlayToDutch/MoveToPost card_id actions, RoundOver + Finished views with
  blitzer/winners, `started_at=Some`, 2-player 5-post and 4-player games) and writes both
  the v0 `raw-run/` corpus and golden `raw-v1/` via the Rust encoder; `expected/` regenerated
  (excluded=0, train=12/val=3/test=3). Consumed by: `rebuild_fixture` v1-twin byte-compare vs
  `expected/` + `golden_v1_bytes_match_rust_encoder_output` tripwire; Python
  `test_audit_dataset.py::test_golden_v1_fixtures_decode_to_v0_records`; server
  `golden_fixture_twins_build_identical_frames`. New data-gated
  `smoke_corpus_round_trips_through_rust_v1_codec` in `rebuild_smoke.rs` proves the Rust
  encoder over all of seed-428 (skip-if-absent like the rebuild guard).
- **7. Header enforcement (ml/server/Python).** Header only as first non-empty line;
  duplicate/late headers rejected; header `game_id`/`seed` validated against body records.
  Tests in all three: duplicate header, late header (after v0 records), game_id/seed mismatch.
- **8. Decoder convergence.** One contract everywhere: backfill successor = next *transition*
  (unknown kinds skipped in the search, still yielded); duplicate header `player_id` rejected
  (Python fixed; already rejected in Rust); seat must be a JSON int in u8 range (bool/float
  rejected); card number must be a JSON integer u8; successor `observation_before` must be an
  object → clean format/ValueError (Python `_decode_view_v1` now guards non-dict views).
  Python unit tests cover unknown seat, duplicate header id, successor shapes, seat-form ids.
- **9. Backfill integrity.** Step adjacency (`next.step == current.step + 1`) required in all
  three decoders; deleted-line tests (ml reader + server replay + Python). Pinned: explicit-null
  `observation_after` in v1 = missing (backfilled, tested); v0 missing-after passes through
  untouched (tested; policy subset tolerance preserved).
- **10. Seat-form card_id errors.** `decode_card_id` now returns `Result` in ml + server
  (dead `rsplitn` guard deleted) and raises `ValueError` in Python: seat-form-looking ids
  (canonical small-int segment + known color) with unmapped seat/invalid number are format
  errors; genuine UUID-form passes through. Round-trip assertions via the widened fixtures.
- **11. Policy loader dispatch + builder bucket.** `load_policy_dataset` dispatches on `kind`
  first: a `transition` failing the subset parse is a `PolicyDataError`, never Other/continue;
  headerless-v1 test asserts an error (never Ok-empty). Builder labels format decode failures
  `invalid_raw_format:` (distinct from `invalid_json:`).
- **12. Encoder invariants.** Seat via `lookup(player_id)` must equal the stored seat; card
  `id` must be exactly the derivable `owner:color:number`; duplicate seat/id in header pairs
  refused; non-canonical action card_ids (unknown color / non-canonical u8 number) refused.
  `PlayerView`/`PlayerScoreView` exhaustively destructured in `encode_view_v1` (new protocol
  fields fail compilation); `encode_view_v1` narrowed to `pub(crate)` (no external caller).
- **13. Provenance numbers.** `raw_format_version: Option<String>` replaced by
  `raw_format_versions: Vec<u32>` (sorted aggregate set, skip-if-empty; pure-v0 builds record
  the empty set so legacy manifest bytes are identical — `rebuild_smoke` stays byte-exact).
  Reader tracks saw-v0-records and saw-v1-header separately (`format_versions_seen()`); corrupt
  headers error and never count as v0. Server `validate_manifest` rejects `format_version ∉
  {0,1}`. Mixed v0+v1 single-invocation test asserts `[0, 1]`. Docs §4.2 updated to the
  aggregate-set contract.
- **14. Replay tail winners.** Unresolved numeric winner falls back to `"seat N"` display;
  `read_tail` unit test over a plain v1 file (seat-resolved name + unresolved seat fallback).
- **15. Measurement correction.** From ACTUAL Rust encoder output over seed-428 (temporary
  measurement harness, deleted after use): uncompressed v1 = **60,529,437 B** (identical to the
  round-0 mirror total; 6.395× stands) and **zstd-10 = 921,411 B** (420.1× vs plain v0),
  correcting the round-0 Python-mirror estimate of 932,713 B. Round-0 text above is unchanged;
  `docs/ml.md` §4.2 now quotes the corrected figure.
- **16. Collector encode failure.** `record_lines` returns `io::Result` (encode failure =
  `InvalidData`) and `write_game_file` encodes **before** creating the file — no panic, no
  partial file; unit test asserts Err + file absence.

Tests added this round (red→green where new coverage): ml reader header/adjacency/null/
unknown-skip/card_id/float-number tests, policy headerless-v1 error test, server deleted-line +
bad-manifest-version + tail + golden tests, Python `V1DecodeTest` (11 tests), collector
no-partial-file test, rebuild_fixture v1-twin + golden tripwire, smoke corpus codec test.

Exact results (round 1): `cargo fmt --all --check` clean; `cargo clippy --workspace
--all-targets -- -D warnings` clean; `cargo test --workspace` — **481 passed, 0 failed,
6 ignored** (incl. rebuild_smoke byte-exact + new corpus codec test, rebuild_fixture v1 twin,
collect_compression, collect_format); `python3 tools/test_audit_dataset.py` — 14 tests OK;
Python audit PASS (exit 0) on v0 seed-428 and on the temp v1 copy rebuilt with round-1 code
(shards cmp-identical, `raw_format_versions: [1]`); `shasum -a 256 -c SHA256SUMS` OK (21 files);
seed-94 all-simple CLI collect completes on round-1 code (653,783 records this run —
timing-dependent count — v1+zstd, `format_version: 1`); `graphify update .` run.

## Review findings

Three parallel reviews (Rusty-reviewer: code quality + spec; general: architecture; researcher:
requirement fitness). No functional blocker for valid files; researcher fit-with-caveats. Rusty
criteria (c)(d)(e)(f) MET; (a)(b)(g) PARTIAL on proof breadth/provenance shape. Aggregated with
dispositions.

### Adjudicated by lead

1. **Part B stored-vs-decoded**: stored v1 transitions drop `player_id` (seat+header reconstruct it);
   decoded in-memory records are identical to v0, which is what every consumer uses. Docs already
   state the stored form; round-1 adds the explicit stored-vs-decoded sentence to the ticket docs
   note. No encoding change.
2. **Provenance shape**: replace lossy string `"v1"`/`"mixed"` with one numeric representation —
   dataset `raw_format_versions: Vec<u32>` (sorted set of versions present, skip-empty so all-v0
   manifest bytes stay identical, preserving ticket-17 byte-compare). Aggregate-set contract
   documented in docs/ml.md (per-file format mapping deferred; `source_files` remains the path list).
3. **Backfill contract (all decoders)**: successor = next *transition* (unknown-kind lines skipped
   when searching), and step adjacency required (`next.step == current.step + 1`). This closes the
   deleted-line silent-fabrication hole while keeping stall-rotation-between-steps safe (writer only
   omits on exact equality; a rotation between steps makes afters differ -> explicit).
4. **Header fields**: keep `game_id`/`seed` in header and actually validate them (first-line-only
   enforcement below) rather than dropping the fields.
5. **Perf/clone refactors deferred**: deep-clone elimination in decode/collector conversion and
   `DatasetManifest::new` provenance parameter are nice-to-haves; not blocking (recorded here).

### Sent back to coder (round 1)

6. **Golden tripwire + richer committed fixtures (top priority).** Commit golden v1 bytes generated
   from the committed v0 fixture (`crates/ml/tests/fixtures/raw-v1/`, via Rust encoder) and consume
   the SAME files from: (a) `rebuild_fixture` v1-twin byte-compare vs `expected/`, (b) Python
   `test_audit_dataset.py` decode-equality vs v0 records, (c) server frame test where feasible.
   Extend fixtures: PlayToDutch + MoveToPost candidates/chosen (card_id-bearing actions),
   RoundOver/Finished views with blitzer/winners, started_at=Some, 4-player view, richer replay
   fixture (wood_top tuple, post/Dutch cards). Add a data-gated Rust corpus round-trip in the
   `rebuild_smoke` pattern (Rust `encode_raw_records_v1` -> reader over smoke-001, skip-if-absent
   like rebuild_smoke) so the Rust encoder itself is corpus-proven, not only the Python mirror.
7. **Header enforcement (all 3 decoders).** Header only as first non-empty line; reject second header
   and header-after-records; validate header game_id/seed against body records. Tests: duplicate
   header, game_id mismatch, header-after-v0-records.
8. **Decoder convergence on edges.** Pin one contract in ml/server/Python: unknown-kind skipping per
   adjudication 3; duplicate header player_id rejected (Python fix); seat must be int (not bool) in
   range; card number must be JSON integer u8 (reject bool/float/str); successor `observation_before`
   must be an object -> clean ValueError/format error (no bare KeyError). Add Python unit tests
   (unknown seat, duplicate header id, missing-after successor, seat-form card_id) + golden edge vectors.
9. **Backfill integrity.** Require step adjacency (adjudication 3) in all three decoders; deleted-line
   test (remove step 1 -> step 0 backfill errors, no fabrication). Pin explicit-null `observation_after`
   semantics (v1: treated as missing — test it) and v0 missing-after pass-through (test it).
10. **Seat-form card_id decode must error, not pass through.** When an id looks seat-form (small-int
    first segment + known color) but seat unmapped/number invalid -> format error in all three
    decoders; genuine UUID-form ids pass through. Delete the dead `decode_card_id` guard in both Rust
    copies. Add PlayToDutch/MoveToPost round-trip assertions (covered by item 6 fixtures).
11. **Policy loader must not silently drop headerless-v1 transitions.** Dispatch on `kind` first: a
    `transition` failing the subset parse is a `PolicyDataError`, not `Other`/continue. Headerless-v1
    test asserts an error (never Ok-empty). Builder: label Format errors `invalid_raw_format:` instead
    of `invalid_json:` (arch S5 distinct-variant design acceptable if clean).
12. **Encoder invariants.** Encode seat via lookup(player_id) and error if it differs from stored
    `seat`; verify `card.id` owner segment == `card.owner` / derivable form, error otherwise; error on
    duplicate seat/id when building header pairs; error on non-canonical action card_ids the decoder
    cannot reverse. Exhaustive destructuring for PlayerView/PlayerScoreView in `encode_view_v1` so new
    protocol fields fail compilation instead of silently dropping. Narrow `encode_view_v1` visibility
    (pub(crate)) if no external caller needs it.
13. **Provenance numbers + server validation.** Per adjudication 2: builder combines per-file
    saw-v0/saw-v1 (reader tracks both; sticky-any-header fixed; corrupt header is an error, not v0);
    server `validate_manifest` rejects `format_version` outside {0,1}. Mixed v0+v1 single-invocation
    test asserting the new provenance field.
14. **Replay tail seat winners.** Fall back to a seat-derived display string for unresolved numeric
    winners; add `read_tail` unit test over a plain v1 file.
15. **Measurement correction.** Recompute zstd-on-v1 size from actual Rust encoder output over the
    seed-428 corpus (or label 932,713 B a mirror estimate everywhere quoted); append corrected figure
    to ticket comments without rewriting round-0 text silently.
16. **Cheap nits if trivial**: collector encode failure returns io::Error instead of panic-after-create;
    `format_version()` temporal coupling documented at builder call site (already read-after-exhaustion —
    keep).

### Carried / deferred

- Shared raw-format crate extraction (protocol leaf) — pre-v2 refactor; golden tripwire (item 6) is
  the interim guard. Keep-in-sync comments stay until then.
- Deep-clone elimination in decode/collector conversion (item 5 adjudication).
- Per-file format provenance mapping (aggregate set only for now, per adjudication 2).
- `RawRecord::from_json_str` v0-only footgun: document or remove if trivial, else carried.

## Delivery

Commit `7d8c9717673523b8ac0cb19b786fd3e65b9700b3` on `work/bot-ml1` — "Make lossless collector size reductions (ticket 19)".

Demo summary (approved 2026-12-13): raw format v1 (per-game seat header, [seat,color,number] tuples, omitted duplicate observation_after with step-adjacent backfill) behind collector `--format v0|v1` (default v1); all readers (builder/policy/replay/Python audit) decode transparently with one pinned edge contract; golden v1 fixture tripwire across Rust/Python/server; dataset provenance numeric `raw_format_versions` (v0 manifest bytes preserved). Seed-428 measurements: 0 same-round exceptions, Part A -47.9%, A-C 6.40x uncompressed, Rust zstd-10 921,411 B (420x). Workspace 481 passed; seed-94 completes on v1+zstd. Review findings dispositioned above; shared-crate/clone/per-file-provenance items carried.

Status: ready-for-demo
