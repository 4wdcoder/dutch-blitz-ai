# 18: Compress collector JSONL output at write time

**What to build:** The headless collector currently writes one uncompressed JSONL file per game.
Compress each game file as it is written, and make every reader decompress transparently.

**Blocked by:** None.

**Status:** ready-for-demo

## Why

`data/raw/smoke-001` (current seed-428 baseline) is 20 files, 25,618 records, and **387 MB**
(~15 KB per record). For scale, a single 18.5 MB file in the previous seed-42 corpus compressed
to **0.23 MB with plain gzip (79x)** because the records are extremely
redundant. Compression is the only size fix that changes nothing semantically, so it should land
first and independently of the record-format work in ticket 19.

## Where

- Writer: `crates/bot/src/bin/collect.rs:137-146` (`File::create` + `BufWriter` +
  `serde_json::to_string` per record; file name `format!("{}-{}.jsonl", cli.seed, game_index)`).
- Readers that currently assume plain text:
  - `crates/ml/src/dataset/builder.rs:74` (`fs::read_to_string`), file discovery in
    `collect_files`/`walk_dir` at `builder.rs:225+`.
  - `crates/ml/src/dataset/policy.rs:220` and `:305` (raw transition text).
  - `crates/server/src/replay.rs:486` (`fs::read`, UTF-8 check) and the line parser at `:668`.
  - Replay **listing** seeks a 64 KB tail per game (`TAIL_BYTES` at `replay.rs:29`, used at
    `replay.rs:286-288`) and enforces `MAX_REPLAY_BYTES` on the on-disk size. You cannot seek into
    a gzip/zstd stream, so this path needs a real answer (see below).

## Acceptance criteria

- [x] The collector writes `{seed}-{index}.jsonl.zst` (zstd preferred; gzip acceptable if the
      dependency footprint matters) and records the compression in the run `manifest.json`.
- [x] `build_dataset` and the policy loader read both compressed and uncompressed `.jsonl`, chosen
      by extension; a run that mixes both works.
- [x] Replay loading and replay listing work against compressed runs, with `MAX_REPLAY_BYTES`
      reinterpreted as a decompressed-size guard rather than a raw file-size check.
- [x] Replay listing does not need to seek into a compressed file. Preferred: the collector writes
      the per-game end summary (final scores, winners, blitzer, record count) into `manifest.json`,
      so listing never opens the game file. A tiny uncompressed `.jsonl.tail` sidecar is acceptable.
- [x] A round-trip test asserts that building a dataset from the compressed run produces
      byte-identical shards to the uncompressed run of the same seed.
- [x] Measured compression ratio on `data/raw/smoke-001` is reported in the ticket comments
      (expect >=20x; gzip measured 79x on one file).
- [x] No change to any record field, and the collector's existing hidden-id leak test still passes.

## Notes

- Do not bundle the semantic changes from ticket 19 into this one. Keeping compression separate
  means it can land and be validated against existing fixtures with zero risk of changing what the
  model sees.
- Decompressing a whole game file is bounded and small (a 387 MB corpus becomes ~5 MB; the largest
  decompressed file in the seed-428 corpus is ~28 MB), so streaming the full file for frame
  building is fine once the size guard is expressed in decompressed bytes.
- Reuse the rebuild test from ticket 17 as the lossless check.

## Comments

### 2026-12-13 — agent run: zstd at write time, transparent readers (test-first)

**Format decision: zstd, level 10, `.jsonl.zst`.** Rationale: `zstd` 0.11 already
resolved transitively in `Cargo.lock` (0.11.2+zstd.1.5.2), so making it a direct
workspace dependency (`zstd = "0.11"`, added to bot/ml/server + dev-deps where
integration tests compress fixtures) added no new crate version to the lockfile
(`Cargo.lock` +3 direct-edge lines; verified `cargo check --offline`). Measurements
(system zstd 1.5.7 CLI on temp copies, archival corpus untouched): three seed-428
files at level 3 ≈135x, level 10 ≈265x, level 19 ≈300x at ~30x level-10 encode
time; gzip -6 ≈80x on the same files. Level 10 is the balance point and is recorded
in every new manifest. No record field changed; only container bytes differ, so the
ticket-17 decode-back-to-`PublicGameView` round trip is preserved by construction.

**Measured ratio (whole corpus, temp copy):** all 20 seed-428 `smoke-001` files
recompressed at level 10 in a temp directory (source corpus untouched, verified by
its `SHA256SUMS` pin afterwards): **387,076,516 → 1,478,424 bytes = 261.8x**
(387 MB → ~1.48 MB), well above the >=20x expectation. Method: `zstd -10` per file
into a temp copy, summed `stat` sizes.

**Writer (`crates/bot/src/bin/collect.rs`):** writes `{seed}-{index}.jsonl.zst` via
`zstd::stream::write::Encoder` (finish() flushes the frame trailer) and records in
`manifest.json`: `compression: {format: "zstd", extension: ".jsonl.zst", level: 10}`
plus `game_summaries` (per game: `index`, `file`, `records`, `steps` = highest
transition step, `scores`, `winners`, `blitzer` — derived from the already-collected
terminal `game_end` record; no new record fields).

**Readers (extension-chosen, streaming):**
- ml: new shared `crates/ml/src/dataset/raw_io.rs` (`is_raw_jsonl` = non-dotfile
  `*.jsonl`/`*.jsonl.zst`; `open_raw_jsonl` plain File or zstd Decoder). `builder.rs`
  discovery (dir walk + explicit files) and `policy.rs::raw_files` both use it;
  both now stream decoded lines via `BufReader::lines()` instead of `read_to_string`
  (a corrupt zstd stream aborts the build rather than silently truncating a game;
  invalid JSON lines are still counted-excluded as before). Mixed plain+zstd runs
  ingest whole; `manifest.json`/`SHA256SUMS`/dotfiles/stray notes remain ignored.
- server replay: `Manifest` gains optional `compression` + `game_summaries`
  (serde-defaulted, so legacy manifests parse unchanged). Resolution candidates in
  order: summary `file`, declared extension, other extension — confined as before
  (existing symlink-escape tests still pass). Listing: summary present → steps/winner
  from the manifest (winner ids mapped through summary scores), the game file is
  only `stat`ed for size, never opened; no summary + plain legacy file → existing
  bounded 64 KiB tail read; no summary + `.zst` → tail fields omitted (cannot seek).
  Parsing: `MAX_REPLAY_BYTES` is now a *decompressed* cap — plain files keep the
  metadata fast-reject, `.zst` streams are read through `take(limit+1)` so a tiny
  compressed bomb fails `replay_invalid` instead of expanding unboundedly.
- Python audit (`tools/audit_dataset.py`): scope deliberately extended because it is
  a production reader of the raw corpus and would otherwise find no files in a new
  compressed run (demonstrated RED below). Raw reading now accepts `*.jsonl` and
  `*.jsonl.zst` via stdlib `compression.zstd` (Python 3.14+; clear error otherwise;
  still no third-party packages). Derived dataset shards remain plain `.jsonl`.
  `.jsonl.gz` is *not* read anywhere: zstd was chosen, so gzip gets no reader.

**Red → green evidence:** before implementation — ml builder test failed
(`no input files found`, `.zst` ignored), policy compressed test failed (0 train
samples), replay parse failed (`422 … not UTF-8`), replay listing/resolve returned
`.jsonl` names, collector e2e failed (no `.jsonl.zst`), Python audit on the
compressed temp corpus failed (`no raw *.jsonl files`). After: all targeted tests
pass (below).

**Tests added:** `crates/ml/tests/dataset.rs::compressed_and_mixed_raw_inputs_build_identical_shards`
(plain vs zstd vs mixed: train/val/test byte-identical; manifests equal after
normalizing only `source_files` directory+extension provenance — the documented
legitimate difference); `policy.rs::compressed_raw_files_load_like_plain`;
`replay.rs` ×6 (`parse_compressed_game_file_matches_plain`,
`list_games_uses_manifest_summaries_for_compressed_run` with garbage/missing game
files proving listing never opens them, `compressed_listing_without_summaries_omits_tail_fields`,
`resolve_game_prefers_declared_extension_and_falls_back`,
`corrupt_compressed_game_file_is_replay_invalid`,
`decompressed_size_guard_rejects_oversized_zstd` via the limit-parameterized parser);
`collect.rs::write_game_file_round_trips_through_zstd` + e2e
`crates/bot/tests/collect_compression.rs` (binary writes `.jsonl.zst`, manifest
compression/summaries match the decompressed terminal records). Existing hidden-id
leak test passes unchanged. Real-corpus e2e (manual, temp copy): `build-dataset`
from the compressed seed-428 temp copy produced train/val/test shards
`cmp`-identical to `data/dataset/smoke-001`, manifests equal except `source_files`;
plain audit on the compressed temp corpus `PASS` exit 0.

**Exact verification results:**
- `cargo fmt --all --check` → exit 0
- `cargo clippy --workspace --all-targets -- -D warnings` → exit 0
- `cargo test --workspace` → exit 0, every suite ok / 0 failed (ml lib 86 passed,
  server lib 110 passed, incl. all new tests above)
- `cargo test -p dutch-blitz-ml --test rebuild_smoke` → ok, 3 passed (17.56s)
- `cargo test -p dutch-blitz-ml --test rebuild_fixture` → ok, 1 passed
- `cd data/raw/smoke-001 && shasum -a 256 -c SHA256SUMS` → exit 0, all 21 OK
  (archival seed-428 corpus untouched)

Docs minimally updated where plain-only assumptions were now wrong:
`docs/ml.md` §4.1/§4.2/§4.3/§9.1/§9.2, `tools/README.md` prerequisites,
`DESIGN.md`/`README.md` replay-format lines. Nothing committed; status remains
`ready-for-agent` pending demo/review.

### Review round 1 fixes

Implemented items 5–13 only; lead adjudications 1–4 respected (AC5 manifest reading
unchanged, zstd accepted, audit extension kept, sync-comments over protocol move).
Acceptance boxes ticked: every criterion re-verified after these fixes.

- **5. Manifest cap vs summaries — done.** Collector now writes `manifest.json`
  compactly (`serde_json::to_string`, via extracted `collector_manifest` helper) —
  no pretty-print expansion. Replay's cap is derived coherently:
  `MAX_MANIFEST_BYTES = 64 KiB base + MAX_GAMES_PER_RUN (10,000) × 2,048 B/game
  = 20,545,536`, read via bounded `take(cap+1)` (hostile files never fully load).
  `validate_manifest` rejects `game_summaries.len() > games`. Boundary test:
  4,000-game summaries manifest (~1.4 MB, over the old 1 MiB) lists successfully;
  the pre-existing listing-limits integration test was updated to pad past the new
  derived cap. RED first: boundary fixture 422'd and over-long summaries listed.
- **6. Python preflight — done.** `tools/audit_dataset.py` `main()` preflights: any
  `*.jsonl.zst` present + `compression.zstd` unavailable → one stderr message, exit 2,
  no cascade. `tools/README.md` now states the accepted risk explicitly (CPython 3.14+
  *and* the optional `compression.zstd` module; plain runs audit on any Python 3).
  New `tools/test_audit_dataset.py` simulates unavailability by patching
  `zstd_available()` to False (cleanest available simulation; no <3.14 interpreter here).
- **7. Ticket-17 guardrail vs compressed corpora — done.** (a) `corpus_present` now
  recognizes `.jsonl.zst` (new unit test was red→green). (b) Doc globs refreshed to
  `*.jsonl`/`*.jsonl.zst` in `rebuild_smoke.rs`; `SHA256SUMS` header regeneration line
  now `shasum -a 256 *.jsonl* manifest.json` (hash lines unchanged, `shasum -c` green).
  (c) `rebuild_fixture` now also builds in-test compressed twins of the committed
  fixture and byte-compares against the same `expected/` (manifest normalized only
  for `source_files` dir+extension).
- **8. Writer→reader contract — done.** `crates/bot/tests/collect_compression.rs`
  gains `collector_output_drives_replay_catalog`: runs the real collector binary,
  then server `ReplayCatalog::list_games` (public async wrapper over the private
  `list_games_sync`) + `load_game`, asserting listing file/size/steps/winner match
  the manifest summaries/decompressed terminal records and the load ends in
  `game_ended`. (Listings/load already worked post-round-0; this tripwires renames.)
- **9. Same-game plain+`.zst` dedupe — done.** Centralized in `raw_io::dedupe_raw_files`
  (sort, exact dedupe, then one file per logical path with `.zst` stripped — plain
  sorts first and wins), used by builder `collect_files` and policy `raw_files`;
  mirrored in the Python audit file list so `games == len(files)` stays coherent.
  Tests: builder twins build with `duplicate_records == 0` and exactly 3 source
  files; policy compressed setup now also writes plain twins and still counts each
  game once. RED first: duplicates=2 / policy train len 2.
- **10. Builder error attribution — done.** New `BuildDatasetError::IoAt{path,source}`
  wraps open/read/decode errors with the file path (mirroring `policy.rs`); test with
  a truncated-`.zst` frame asserts the error names `bad.jsonl.zst` (was: `io error: incomplete frame`).
- **11. ML decompressed bound — done.** `open_raw_jsonl` wraps every reader in a
  counting reader capped at `MAX_RAW_JSONL_DECOMPRESSED_BYTES = 512 MiB` (seed-428 max
  game ~28 MB, ~18× headroom); past the cap it errors `InvalidData` naming the limit,
  never truncates. `open_raw_jsonl_with_limit` parameterizes it; unit test covers
  plain+zstd over/under a small limit (added with the API — compile-red stage).
- **12. Replay trust/error nits — done.** (a) `is_plain_file_name` (single normal
  component, mirroring `validate_run_name`) gates summary `file` candidates before
  joining/echoing; traversal test proved pre-fix cross-run resolution (`../other/…`
  resolved and statted) and now 404s with canonical-name listing. (b) Parser stages
  `File::open` (→404 not-found for plain and `.zst`) separately from decoder
  construction (→422 zstd message); chmod-000 test was 422→404. (c) Corrupt/oversized
  tests now assert message text (`zstd` / `byte limit`+`exceeds`), not only 422.
- **13. Polish — done.** (a) Listing builds a first-wins `HashMap` summary lookup once
  per run. (b) *Version correction (does not rewrite the round-0 comment):* `Cargo.lock`
  has the `zstd` crate at `0.11.2+zstd.1.5.2`, `zstd-safe` at `5.0.2+zstd.1.5.2`, but the
  bundled C library comes from `zstd-sys 2.1.3+zstd.1.5.7`. The 261.8× whole-corpus
  measurement was produced by the **system CLI zstd 1.5.7** (`zstd -10` on temp copies),
  not by the Rust crate; the shipped writer uses the bundled 1.5.7 library via zstd-sys.
  Accepted risks per adjudication 2 also include `zstd-sys` building vendored C for
  bot/ml/server. (c) Hidden-id leak unit test now also asserts over the serialized
  manifest (via the extracted `collector_manifest` helper). (d) README Replay section
  states listing steps/winner come from manifest summaries and `MAX_REPLAY_BYTES` is a
  decompressed cap. (e) Audit cross-check implemented (low-risk): when
  `game_summaries` present, per-file `file/records/steps/scores/winners/blitzer` must
  match the recomputed terminal record, `len(summaries) <= games` checked — verified
  PASS on a real collector-generated run and FAIL with the exact mismatch message on a
  tampered copy. (f) `// Keep in sync with …` comments added at collect.rs constants,
  `raw_io.rs` extension sites, `replay.rs` extension sites, and `audit_dataset.py`.

**Final checks (exact):** `cargo fmt --all --check` → exit 0;
`cargo clippy --workspace --all-targets -- -D warnings` → exit 0;
`cargo test --workspace` → exit 0 (439 passed, 0 failed, 6 ignored);
`cargo test -p dutch-blitz-ml --test rebuild_smoke` → ok, 4 passed;
`--test rebuild_fixture` → ok, 2 passed;
`cd data/raw/smoke-001 && shasum -a 256 -c SHA256SUMS` → exit 0, all 21 OK;
`python3 tools/test_audit_dataset.py` → OK (3 tests);
`python3 tools/audit_dataset.py --raw data/raw/smoke-001 --dataset data/dataset/smoke-001
--rerun data/dataset/smoke-001-rerun` → PASS exit 0 (plain, and likewise on the
compressed temp corpus). Nothing committed; status remains `ready-for-agent`.

## Review findings

Three parallel reviews (Rusty-reviewer: code quality + spec conformance; general: architecture;
researcher: requirement fitness). Rusty ran fmt/clippy green; architecture ran server/ml test
slices green; cargo test was permission-denied for Rusty/researcher, so implementer test passes are
partly inspection-corroborated. All seven acceptance criteria were judged MET by Rusty; researcher:
fit-with-caveats. Aggregated below with dispositions.

### Adjudicated by lead (no or clarifying-only code change)

1. **AC5 "byte-identical shards" vs manifest provenance — accepted reading.** Train/val/test shards
   are byte-identical; `manifest.json` legitimately differs only in `source_files` directory +
   `.jsonl`/`.jsonl.zst` extension, because provenance must name the actual raw files (ticket-17
   design). All reviewers agree this is the only consistent reading. Ticket 19 inherits the same
   reading. No code change.
2. **zstd-over-gzip choice — accepted.** The ticket prefers zstd; zstd 0.11 was already transitive
   in the lockfile, so the footprint argument favors zstd here. Level 10 is recorded in every
   manifest. Accepted risks to document (round-1 docs/comment): Python audit requires CPython 3.14+
   *and* the optional `compression.zstd` stdlib module; `zstd-sys` builds vendored C for
   bot/ml/server.
3. **Python audit extension — in scope, not creep.** The audit is a production raw reader; without
   zstd support it would find zero files in new runs. Keep, with the portability fix in item 6 below.
4. **Format-constant sharing — proportionate fix chosen.** Moving file I/O into `dutch-blitz-protocol`
   is not required; instead add cross-referencing "keep in sync" comments at the hard-coded
   `.jsonl.zst`/`zstd` sites and close the loop with the writer→reader contract test (item 8).
   Constants-only centralization in protocol is acceptable only if trivial and cycle-free.

### Sent back to coder (round 1)

5. **Manifest cap vs `game_summaries` (worst finding; all three reviewers).** Pretty-printed summaries
   (~0.6–1 KB/game) blow replay's fixed 1 MiB `MAX_MANIFEST_BYTES` at ~1–2k games while
   `MAX_GAMES_PER_RUN = 10_000`; the run then 422s and silently vanishes from listing. Fix: write the
   collector manifest compactly and/or scale the cap from `MAX_GAMES_PER_RUN` worst case, validate
   `game_summaries.len() <= games`, and add a boundary test with a summaries-bearing manifest at/above
   the old cap.
6. **Python audit preflight.** On Python <3.14 (or 3.14 without `compression.zstd`), fail once
   clearly (message or exit 2) when `.zst` files are present instead of per-file cascades; document
   the 3.14+ optional-module requirement as an accepted risk.
7. **Ticket-17 guardrail vs compressed corpora.** `rebuild_smoke::corpus_present` only recognizes
   `*.jsonl`, so a future all-`.zst` corpus looks absent (skip, or loud failure under CI). Fix:
   recognize `.jsonl.zst` too; refresh stale plain-glob recipes (failure text, `SHA256SUMS` header
   regeneration glob). Also make the always-running `rebuild_fixture` guard traverse the zstd branch
   (compress fixture in-test or emit `.zst` twins) against the same expected bytes.
8. **Writer→reader manifest contract test.** Add an end-to-end test: run the collector binary into a
   temp run dir, then drive server `ReplayCatalog::list_games_sync` + `load_game` on the real output
   (bot tests already dev-depend on `dutch-blitz-server`). This tripwires field renames that serde
   defaults would otherwise swallow silently.
9. **Same-game plain+`.zst` coexistence double-ingests.** If both `N.jsonl` and `N.jsonl.zst` exist,
   builder discovery ingests both (identical shards via dedupe, but inflated `duplicate_records`;
   audit `games == len(files)` fails). Dedupe by logical file (strip compression suffix) keeping one
   deterministically, with a test.
10. **Builder error attribution + corrupt-`.zst` test.** Wrap builder open/read errors with the file
    path (mirror `policy.rs`), and add the missing corrupt/truncated-`.zst` builder test.
11. **ML decompressed-size bound.** `raw_io` readers (builder/policy) expand `.zst` unbounded; add a
    documented per-file decompressed ceiling in `open_raw_jsonl` that errors (never silently
    truncates), sized generously above legitimate files (~28 MB max in seed-428), with a test.
12. **Trust-boundary nits in replay.** Validate `game_summaries[].file` as a plain file name (reject
    separators/absolute/dot segments) before joining/echoing; map `File::open` failures to
    not-found for both plain and `.zst` (reserve the zstd message for decode-stage errors); make the
    corrupt/oversized tests discriminate by asserting error text (`zstd`/decompressed/byte limit).
13. **Cheap polish while in the area.** Build the listing summary lookup once (O(games), not per-game
    `find`); correct the zstd version notation in the ticket comment (crate 0.11.2 vs bundled
    zstd-sys library version per `Cargo.lock` — verify which is which); extend the hidden-id leak
    assertion to the new `manifest.json` if low-risk; one README/DESIGN sentence stating listing
    fields come from manifest summaries and `MAX_REPLAY_BYTES` is a decompressed cap. If low-risk,
    cross-check `game_summaries` against recomputed terminal records in `tools/audit_dataset.py`.

### Carried / deferred (not blocking this ticket)

- Ticket 19 exposure (recorded for its implementation): prefer manifest `format_version` over
  filename-version schemes (additive — replay manifest tolerates unknown fields); builder moved to
  streamed lines so backfill needs one-record lookahead; `RawRecord` needs tolerance for new record
  kinds or `excluded_records == 0` guards trip; `game_summaries` winner joining assumes current
  `PlayerScoreView` identity semantics — preserve or version it.
- Duplicate `zstd` in `[dependencies]` + `[dev-dependencies]` (ml/bot) — harmless if cargo needs it
  for integration tests; leave unless trivially removable with tests green.
- `.scratch/web-monitor-replay/spec.md` tail-read wording is scratch history; update only if treated
  as living docs.

## Delivery

Commit `6c8aae0b7dab033c695d0453c53c4502e14fc881` on `work/bot-ml1` — "Compress collector JSONL at write time (ticket 18)".

Demo summary (accepted 2026-12-13): collector writes zstd level-10 `.jsonl.zst` with manifest compression + game summaries; builder/policy/replay/audit read plain+zstd transparently (mixed runs, twin dedupe, bounded ML readers, decompressed replay cap, summary-first listing with legacy fallbacks); 261.8x measured on seed-428 temp copy (387 MB -> 1.48 MB), archival corpus untouched; round-trip shards byte-identical (manifest source_files extension provenance excepted); workspace fmt/clippy/test green (439 passed). Review findings dispositioned in `## Review findings`; ticket-19 exposure notes carried there.

Status: ready-for-demo
