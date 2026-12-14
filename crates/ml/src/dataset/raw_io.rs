//! Collector raw JSONL reading and the v1 record format (tickets 18–19):
//! plain `*.jsonl` and zstd-compressed `*.jsonl.zst` (chosen by extension)
//! behind one seam, so `build_dataset` and the policy loader stay
//! format-agnostic and a run may mix both forms. Compression changes only
//! the bytes on disk; the decoded lines (and therefore every record field)
//! are identical.
//!
//! Raw format v1 (ticket 19) is lossless and announced per file by a
//! `{"kind":"header","format_version":1,...}` first record mapping each
//! seat to its player UUID. In v1, stored records refer to players by seat
//! (the transition's `player_id`, view `players[]`/`scores[]` ids, card
//! owners, `blitzer`/`winners`, and action `card_id` owners), each visible
//! card is the tuple `[seat, color, number]`, and a transition whose
//! `observation_after` equals the next transition's `observation_before`
//! in the same game and round omits `observation_after` entirely.
//! [`RawRecordReader`] decodes v0 and v1 transparently (extension
//! independent, per-file header detection) into v0-shaped JSON values —
//! backfilling a missing `observation_after` from the next record — so
//! validation and encoding always see the fully reconstructed records,
//! owner/card identity checks included. [`encode_raw_records_v1`] is the
//! matching writer used by the collector.
//!
//! Keep in sync: the `.jsonl.zst`/`zstd` spellings here must match the
//! collector writer constants in `crates/bot/src/bin/collect.rs`
//! (`COMPRESSION_EXTENSION`), the replay reader in
//! `crates/server/src/replay.rs`, and `tools/audit_dataset.py`. The
//! writer→reader contract is pinned by `crates/bot/tests/collect_compression.rs`
//! (v0) and `crates/bot/tests/collect_format.rs` (v1); the v1 decode logic
//! is duplicated in the server replay parser (the server cannot depend on
//! this crate) and in the Python audit, both pinned by round-trip tests.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};

use dutch_blitz_protocol::{CardColor, PlayerScoreView, PlayerView, PublicCard, PublicGameView};
use serde_json::{json, Map, Value};
use thiserror::Error;

use crate::features::validation::RawRecord;

/// Legacy raw record format: full `PublicGameView` objects, UUID player
/// references, explicit `observation_after` on every transition.
pub const RAW_FORMAT_V0: u32 = 0;
/// Ticket-19 compact raw format: header record, seat references, card
/// tuples `[seat, color, number]`, omitted duplicate `observation_after`.
pub const RAW_FORMAT_V1: u32 = 1;

const COLOR_NAMES: [&str; 4] = ["blue", "red", "yellow", "green"];

fn color_name(color: CardColor) -> &'static str {
    match color {
        CardColor::Blue => "blue",
        CardColor::Red => "red",
        CardColor::Yellow => "yellow",
        CardColor::Green => "green",
    }
}

/// A raw-format encode/decode failure with a human-readable message.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct RawFormatError(pub String);

impl From<&str> for RawFormatError {
    fn from(message: &str) -> Self {
        Self(message.to_owned())
    }
}

impl From<String> for RawFormatError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

type RawFormatResult<T> = Result<T, RawFormatError>;

/// A per-line raw record read/decode failure. `Json` and `Format` errors
/// are per-record problems callers may count and skip (the dataset
/// builder) or abort on (the policy loader); `Io` errors abort.
#[derive(Debug, Error)]
pub enum RawRecordError {
    /// Filesystem/decompression read failed at `line` (0-based).
    #[error("io error at line {line}: {source}")]
    Io {
        /// Zero-based physical line index when the read failed.
        line: u64,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// The line was not valid JSON.
    #[error("invalid JSON at line {line}: {source}")]
    Json {
        /// Zero-based physical line index.
        line: u64,
        /// Underlying serde error.
        source: serde_json::Error,
    },
    /// The line was JSON but not a decodable v0/v1 record (unknown seat,
    /// malformed card tuple, un-backfillable missing `observation_after`,
    /// unsupported header version, …).
    #[error("invalid raw record at line {line}: {message}")]
    Format {
        /// Zero-based physical line index.
        line: u64,
        /// Human-readable reason.
        message: String,
    },
}

/// Per-file ceiling on decoded raw JSONL bytes (ticket 18 round-1 item 11).
/// Legitimate game files are far below this — the largest seed-428 game is
/// ~28 MB decoded — so 512 MiB gives ~18x headroom while still bounding a
/// corrupt/hostile `.zst` expansion. Exceeding it is an *error*, never a
/// silent truncation: callers abort rather than ingest a partial game.
pub(crate) const MAX_RAW_JSONL_DECOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;

/// Counting reader that errors once more than `limit` bytes have been read.
struct CountingReader<R> {
    inner: R,
    limit: u64,
    count: u64,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count = self.count.saturating_add(n as u64);
        if self.count > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "raw JSONL decompressed size exceeds {} byte limit",
                    self.limit
                ),
            ));
        }
        Ok(n)
    }
}

/// Whether `path` is ingested as collector output: a non-dotfile named
/// `*.jsonl` or `*.jsonl.zst`.
///
/// Directory walks use this to skip `.DS_Store`, the tracked `SHA256SUMS`
/// pin, the collector `manifest.json`, stray notes such as
/// `<seed>-sample.json`, and any other non-JSONL file in a corpus directory;
/// explicit file arguments go through the same filter so a documented
/// `build-dataset -i DIR` invocation cannot ingest something else (and so a
/// binary file aborts with "no input files" instead of "stream did not
/// contain valid UTF-8"). See ticket 17, review finding 5.
pub(crate) fn is_raw_jsonl(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    // Keep in sync with collect.rs `COMPRESSION_EXTENSION` (see module doc).
    !name.starts_with('.') && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"))
}

/// Whether `path` is a zstd-compressed raw JSONL file (`.jsonl.zst`).
/// Keep in sync with collect.rs `COMPRESSION_EXTENSION` (see module doc).
pub(crate) fn is_zstd_raw_jsonl(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.ends_with(".jsonl.zst"))
}

/// Sort, exact-dedupe, then keep ONE file per logical game path: `N.jsonl`
/// and its compressed twin `N.jsonl.zst` share a logical name (the `.zst`
/// suffix stripped), so a directory carrying both forms ingests the game
/// once. Sorted order makes plain `.jsonl` win over `.jsonl.zst`
/// deterministically (it sorts first). Round-1 item 9.
pub(crate) fn dedupe_raw_files(mut files: Vec<PathBuf>) -> Vec<PathBuf> {
    files.sort();
    files.dedup();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        let display = file.display().to_string();
        let logical = display
            .strip_suffix(".zst")
            .map_or_else(|| display.clone(), str::to_owned);
        if seen.insert(logical) {
            out.push(file);
        }
    }
    out
}

/// Open a raw collector file as a byte reader, decompressing transparently
/// when the name ends in `.jsonl.zst`, bounded by
/// [`MAX_RAW_JSONL_DECOMPRESSED_BYTES`] decoded bytes.
pub(crate) fn open_raw_jsonl(path: &Path) -> io::Result<Box<dyn Read + Send>> {
    open_raw_jsonl_with_limit(path, MAX_RAW_JSONL_DECOMPRESSED_BYTES)
}

/// [`open_raw_jsonl`] with an explicit decoded-size limit (for tests).
pub(crate) fn open_raw_jsonl_with_limit(
    path: &Path,
    limit: u64,
) -> io::Result<Box<dyn Read + Send>> {
    let file = File::open(path)?;
    let inner: Box<dyn Read + Send> = if is_zstd_raw_jsonl(path) {
        Box::new(zstd::stream::read::Decoder::new(file)?)
    } else {
        Box::new(file)
    };
    Ok(Box::new(CountingReader {
        inner,
        limit,
        count: 0,
    }))
}

/// Seat of `player_id` in the v1 seat map, or an encode error.
fn lookup_seat(seat_of: &HashMap<String, u8>, player_id: &str) -> RawFormatResult<u8> {
    seat_of.get(player_id).copied().ok_or_else(|| {
        RawFormatError(format!(
            "player id {player_id} is not among the game's seats; cannot encode v1 record"
        ))
    })
}

fn encode_card(card: &PublicCard, seat_of: &HashMap<String, u8>) -> RawFormatResult<Value> {
    // The tuple drops `id`, so only encode cards whose id is exactly the
    // derivable `<owner>:<color>:<number>` form (round-1 item 12);
    // anything else could not be reconstructed losslessly.
    let PublicCard {
        id,
        owner,
        color,
        number,
    } = card;
    let expected_id = format!("{owner}:{}:{number}", color_name(*color));
    if *id != expected_id {
        return Err(RawFormatError(format!(
            "card id {id:?} is not the derivable {expected_id:?}; cannot encode v1 card"
        )));
    }
    Ok(json!([
        lookup_seat(seat_of, owner)?,
        color_name(*color),
        number
    ]))
}

fn encode_card_top(
    card: &Option<PublicCard>,
    seat_of: &HashMap<String, u8>,
) -> RawFormatResult<Value> {
    match card {
        Some(card) => encode_card(card, seat_of),
        None => Ok(Value::Null),
    }
}

/// Encode one public view in v1 compact form (seat references, card
/// tuples). The seat map must cover every player/card owner the view
/// references; unknown ids are an error, never a silent drop. Crate-private:
/// the only supported entry point is [`encode_raw_records_v1`].
pub(crate) fn encode_view_v1(
    view: &PublicGameView,
    seat_of: &HashMap<String, u8>,
) -> RawFormatResult<Value> {
    let mut scores = Vec::with_capacity(view.scores.len());
    for score in &view.scores {
        // Exhaustive destructuring: a new PlayerScoreView field must fail
        // compilation here instead of being silently dropped (item 12).
        let PlayerScoreView {
            player_id,
            name,
            score: points,
            round_score,
        } = score;
        scores.push(json!({
            "seat": lookup_seat(seat_of, player_id)?,
            "name": name,
            "score": points,
            "round_score": round_score,
        }));
    }
    let mut dutch = Map::new();
    for color in [
        CardColor::Blue,
        CardColor::Red,
        CardColor::Yellow,
        CardColor::Green,
    ] {
        let mut piles = Vec::new();
        for pile in view.dutch_piles.piles_for(color) {
            let mut cards = Vec::with_capacity(pile.cards.len());
            for card in &pile.cards {
                cards.push(encode_card(card, seat_of)?);
            }
            piles.push(json!({
                "cards": cards,
                "top": pile.top,
                "complete": pile.complete,
            }));
        }
        dutch.insert(color_name(color).to_owned(), Value::Array(piles));
    }
    let mut players = Vec::with_capacity(view.players.len());
    for player in &view.players {
        // Exhaustive destructuring (item 12): new PlayerView fields must
        // fail compilation instead of being silently dropped.
        let PlayerView {
            player_id,
            name,
            seat,
            deck_design,
            post_piles,
            blitz_count,
            blitz_top,
            wood_count,
            wood_top,
            hand_count,
        } = player;
        // The stored seat must agree with the header seat map lookup.
        let looked_up = lookup_seat(seat_of, player_id)?;
        if looked_up != *seat {
            return Err(RawFormatError(format!(
                "player {player_id} is stored at seat {seat} but the header map says seat {looked_up}"
            )));
        }
        let mut piles_v = Vec::with_capacity(post_piles.len());
        for pile in post_piles {
            let mut cards = Vec::with_capacity(pile.len());
            for card in pile {
                cards.push(encode_card(card, seat_of)?);
            }
            piles_v.push(Value::Array(cards));
        }
        players.push(json!({
            "name": name,
            "seat": seat,
            "deck_design": deck_design,
            "post_piles": piles_v,
            "blitz_count": blitz_count,
            "blitz_top": encode_card_top(blitz_top, seat_of)?,
            "wood_count": wood_count,
            "wood_top": encode_card_top(wood_top, seat_of)?,
            "hand_count": hand_count,
        }));
    }
    let blitzer = match &view.blitzer {
        Some(id) => json!(lookup_seat(seat_of, id)?),
        None => Value::Null,
    };
    let mut winners = Vec::with_capacity(view.winners.len());
    for winner in &view.winners {
        winners.push(json!(lookup_seat(seat_of, winner)?));
    }
    Ok(json!({
        "game_id": view.game_id,
        "phase": view.phase,
        "round": view.round,
        "target_score": view.target_score,
        "state_version": view.state_version,
        "started_at": view.started_at,
        "scores": scores,
        "dutch_piles": Value::Object(dutch),
        "players": players,
        "blitzer": blitzer,
        "winners": winners,
    }))
}

/// Rewrite one action's `card_id` (`"<uuid>:<color>:<number>"`) to v1 seat
/// form (`"<seat>:<color>:<number>"`) anywhere it appears in the value.
fn encode_action_card_ids(value: &mut Value, seat_of: &HashMap<String, u8>) -> RawFormatResult<()> {
    match value {
        Value::Object(map) => {
            for (key, entry) in map.iter_mut() {
                if key == "card_id" {
                    if let Some(card_id) = entry.as_str() {
                        let mut parts = card_id.rsplitn(3, ':');
                        let (Some(number), Some(color), Some(owner)) =
                            (parts.next(), parts.next(), parts.next())
                        else {
                            return Err(RawFormatError(format!(
                                "card_id {card_id:?} is not in <owner>:<color>:<number> form"
                            )));
                        };
                        // Only canonical ids the decoder can reverse
                        // exactly (item 12): known color, canonical u8
                        // number, known owner.
                        if !COLOR_NAMES.contains(&color) {
                            return Err(RawFormatError(format!(
                                "card_id {card_id:?} has unknown color {color:?}"
                            )));
                        }
                        match number.parse::<u8>() {
                            Ok(parsed) if parsed.to_string() == *number => {}
                            _ => {
                                return Err(RawFormatError(format!(
                                    "card_id {card_id:?} has non-canonical card number {number:?}"
                                )));
                            }
                        }
                        let seat = lookup_seat(seat_of, owner)?;
                        *entry = json!(format!("{seat}:{color}:{number}"));
                    }
                } else {
                    encode_action_card_ids(entry, seat_of)?;
                }
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                encode_action_card_ids(item, seat_of)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn encode_action_v1(
    action: &dutch_blitz_protocol::GameAction,
    seat_of: &HashMap<String, u8>,
) -> RawFormatResult<Value> {
    let mut value = serde_json::to_value(action).map_err(|e| RawFormatError(e.to_string()))?;
    encode_action_card_ids(&mut value, seat_of)?;
    Ok(value)
}

/// Encode records for one game as v1 JSONL lines: a header record first,
/// then one line per record. A transition whose `observation_after`
/// equals the next transition's `observation_before` in the same game and
/// round omits `observation_after` (readers backfill it); every other
/// transition — same-round exceptions, round-final, and game-final —
/// keeps it explicit. Decoding the lines with [`RawRecordReader`]
/// reproduces `records` exactly.
pub fn encode_raw_records_v1(records: &[RawRecord]) -> RawFormatResult<Vec<String>> {
    // Seat map from the first transition view that lists players.
    let mut seat_pairs: Vec<(u8, String)> = Vec::new();
    'seats: for record in records {
        if let RawRecord::Transition {
            observation_before,
            observation_after,
            ..
        } = record
        {
            for view in [observation_before, observation_after] {
                if !view.players.is_empty() {
                    seat_pairs = view
                        .players
                        .iter()
                        .map(|p| (p.seat, p.player_id.clone()))
                        .collect();
                    break 'seats;
                }
            }
        }
    }
    if seat_pairs.is_empty() {
        // Views listed no players (e.g. waiting-phase synthetic records):
        // fall back to the transitions' own (seat, player_id) pairs so
        // seat references still resolve through the header. Identical
        // pairs dedupe; conflicting pairs are caught just below.
        for record in records {
            if let RawRecord::Transition {
                seat, player_id, ..
            } = record
            {
                let pair = (*seat, player_id.clone());
                if !seat_pairs.contains(&pair) {
                    seat_pairs.push(pair);
                }
            }
        }
    }
    seat_pairs.sort();
    // Item 12: duplicate seat or duplicate player id in the header map
    // would make seat references ambiguous — refuse to encode.
    for window in seat_pairs.windows(2) {
        if window[0].0 == window[1].0 {
            return Err(RawFormatError(format!(
                "duplicate seat {} in header seat map",
                window[0].0
            )));
        }
    }
    {
        let mut seen_ids: HashSet<&str> = HashSet::new();
        for (_seat, id) in &seat_pairs {
            if !seen_ids.insert(id.as_str()) {
                return Err(RawFormatError(format!(
                    "duplicate player id {id} in header seat map"
                )));
            }
        }
    }
    let seat_of: HashMap<String, u8> = seat_pairs
        .iter()
        .map(|(seat, id)| (id.clone(), *seat))
        .collect();

    let (game_id, seed) = match records.first() {
        Some(RawRecord::Transition { game_id, seed, .. })
        | Some(RawRecord::GameEnd { game_id, seed, .. }) => (game_id.clone(), *seed),
        None => (String::new(), 0),
    };
    let header_players: Vec<Value> = seat_pairs
        .iter()
        .map(|(seat, id)| json!({"seat": seat, "player_id": id}))
        .collect();
    let mut lines = vec![json!({
        "kind": "header",
        "format_version": RAW_FORMAT_V1,
        "game_id": game_id,
        "seed": seed,
        "players": header_players,
    })
    .to_string()];

    // Part A: omit a transition's `observation_after` only when the next
    // record is a transition in the same game+round whose
    // `observation_before` is exactly that after-view.
    let mut omit_after: HashSet<usize> = HashSet::new();
    for i in 0..records.len().saturating_sub(1) {
        if let (
            RawRecord::Transition {
                game_id: a_game,
                round: a_round,
                observation_after,
                ..
            },
            RawRecord::Transition {
                game_id: b_game,
                round: b_round,
                observation_before,
                ..
            },
        ) = (&records[i], &records[i + 1])
        {
            if a_game == b_game && a_round == b_round && observation_after == observation_before {
                omit_after.insert(i);
            }
        }
    }

    for (index, record) in records.iter().enumerate() {
        let value = match record {
            RawRecord::Transition {
                game_id,
                seed,
                round,
                step,
                seat,
                policy,
                observation_before,
                candidates,
                chosen,
                accepted,
                observation_after,
                player_id: _,
            } => {
                let mut candidates_v = Vec::with_capacity(candidates.len());
                for candidate in candidates {
                    candidates_v.push(json!({
                        "label": candidate.label,
                        "action": encode_action_v1(&candidate.action, &seat_of)?,
                    }));
                }
                let mut object = Map::new();
                object.insert("kind".into(), json!("transition"));
                object.insert("game_id".into(), json!(game_id));
                object.insert("seed".into(), json!(seed));
                object.insert("round".into(), json!(round));
                object.insert("step".into(), json!(step));
                object.insert("seat".into(), json!(seat));
                object.insert("policy".into(), json!(policy));
                object.insert(
                    "observation_before".into(),
                    encode_view_v1(observation_before, &seat_of)?,
                );
                object.insert("candidates".into(), Value::Array(candidates_v));
                object.insert("chosen".into(), encode_action_v1(chosen, &seat_of)?);
                object.insert("accepted".into(), json!(accepted));
                if !omit_after.contains(&index) {
                    object.insert(
                        "observation_after".into(),
                        encode_view_v1(observation_after, &seat_of)?,
                    );
                }
                Value::Object(object)
            }
            RawRecord::GameEnd {
                game_id,
                seed,
                finished,
                scores,
                winners,
                blitzer,
            } => {
                if seat_of.is_empty() {
                    // No players were ever observed (e.g. a game that
                    // finished before any transition): there is no seat
                    // map to intern against, so keep the v0 field shapes.
                    // The decoder accepts both shapes in a v1 file.
                    json!({
                        "kind": "game_end",
                        "game_id": game_id,
                        "seed": seed,
                        "finished": finished,
                        "scores": scores,
                        "winners": winners,
                        "blitzer": blitzer,
                    })
                } else {
                    let mut scores_v = Vec::with_capacity(scores.len());
                    for score in scores {
                        scores_v.push(json!({
                            "seat": lookup_seat(&seat_of, &score.player_id)?,
                            "name": score.name,
                            "score": score.score,
                            "round_score": score.round_score,
                        }));
                    }
                    let mut winners_v = Vec::with_capacity(winners.len());
                    for winner in winners {
                        winners_v.push(json!(lookup_seat(&seat_of, winner)?));
                    }
                    let blitzer_v = match blitzer {
                        Some(id) => json!(lookup_seat(&seat_of, id)?),
                        None => Value::Null,
                    };
                    json!({
                        "kind": "game_end",
                        "game_id": game_id,
                        "seed": seed,
                        "finished": finished,
                        "scores": scores_v,
                        "winners": winners_v,
                        "blitzer": blitzer_v,
                    })
                }
            }
        };
        lines.push(value.to_string());
    }
    Ok(lines)
}

/// Player UUID for a v1 seat reference, or a decode error.
fn header_player(header: &HashMap<u8, String>, seat: &Value) -> RawFormatResult<String> {
    let seat_u64 = seat.as_u64().ok_or_else(|| {
        RawFormatError(format!("seat reference {seat} is not an unsigned integer"))
    })?;
    let seat_u8 = u8::try_from(seat_u64)
        .map_err(|_| RawFormatError(format!("seat reference {seat} is out of range")))?;
    header.get(&seat_u8).cloned().ok_or_else(|| {
        RawFormatError(format!(
            "seat {seat_u8} is not present in the v1 header seat map"
        ))
    })
}

/// Decode one `[seat, color, number]` card tuple to the v0 card object
/// `{"id": "<uuid>:<color>:<number>", "owner": uuid, ...}`.
fn decode_card_tuple(value: &Value, header: &HashMap<u8, String>) -> RawFormatResult<Value> {
    let parts = value.as_array().ok_or_else(|| {
        RawFormatError(format!(
            "v1 card {value} is not a [seat, color, number] tuple"
        ))
    })?;
    if parts.len() != 3 {
        return Err(RawFormatError(format!(
            "v1 card tuple {value} does not have exactly 3 elements"
        )));
    }
    let owner = header_player(header, &parts[0])?;
    let color = parts[1]
        .as_str()
        .ok_or_else(|| RawFormatError(format!("v1 card color {} is not a string", parts[1])))?;
    if !COLOR_NAMES.contains(&color) {
        return Err(RawFormatError(format!(
            "v1 card color {color:?} is not one of {COLOR_NAMES:?}"
        )));
    }
    // Card number must be a JSON integer in u8 range (item 8): booleans,
    // floats, and strings are format errors at decode time, not later.
    let number = parts[2].as_u64().ok_or_else(|| {
        RawFormatError(format!(
            "v1 card number {} is not an unsigned integer",
            parts[2]
        ))
    })?;
    if number > u64::from(u8::MAX) {
        return Err(RawFormatError(format!(
            "v1 card number {number} is out of u8 range"
        )));
    }
    Ok(json!({
        "id": format!("{owner}:{color}:{number}"),
        "owner": owner,
        "color": color,
        "number": number,
    }))
}

/// Decode a card position: `null` stays null, a tuple becomes the v0 card
/// object, and an already-plain card object passes through untouched
/// (robustness for mixed/hand-written lines).
fn decode_card_position(value: &Value, header: &HashMap<u8, String>) -> RawFormatResult<Value> {
    match value {
        Value::Null | Value::Object(_) => Ok(value.clone()),
        Value::Array(_) => decode_card_tuple(value, header),
        other => Err(RawFormatError(format!(
            "v1 card position {other} is not null, a card object, or a tuple"
        ))),
    }
}

/// Resolve a seat-or-UUID reference (game_end blitzer/winners entries):
/// integers map through the header, strings/null pass through.
fn decode_seat_ref(value: &Value, header: &HashMap<u8, String>) -> RawFormatResult<Value> {
    match value {
        Value::Null | Value::String(_) => Ok(value.clone()),
        Value::Number(_) => Ok(json!(header_player(header, value)?)),
        other => Err(RawFormatError(format!(
            "player reference {other} is neither a seat, a player id, nor null"
        ))),
    }
}

/// Decode a v1 compact view value to the v0 `PublicGameView` JSON shape.
fn decode_view_v1(value: &Value, header: &HashMap<u8, String>) -> RawFormatResult<Value> {
    let mut out = value.clone();
    let obj = out
        .as_object_mut()
        .ok_or_else(|| RawFormatError(format!("v1 observation {value} is not an object")))?;
    if let Some(scores) = obj.get_mut("scores") {
        let scores = scores
            .as_array_mut()
            .ok_or_else(|| RawFormatError("v1 scores is not an array".to_owned()))?;
        for score in scores {
            let score = score
                .as_object_mut()
                .ok_or_else(|| RawFormatError("v1 score entry is not an object".to_owned()))?;
            if let Some(seat) = score.remove("seat") {
                let player_id = header_player(header, &seat)?;
                score.insert("player_id".into(), json!(player_id));
            }
        }
    }
    if let Some(players) = obj.get_mut("players") {
        let players = players
            .as_array_mut()
            .ok_or_else(|| RawFormatError("v1 players is not an array".to_owned()))?;
        for player in players {
            let player = player
                .as_object_mut()
                .ok_or_else(|| RawFormatError("v1 player entry is not an object".to_owned()))?;
            if !player.contains_key("player_id") {
                let seat = player.get("seat").cloned().ok_or_else(|| {
                    RawFormatError("v1 player entry has neither player_id nor seat".to_owned())
                })?;
                let player_id = header_player(header, &seat)?;
                player.insert("player_id".into(), json!(player_id));
            }
            if let Some(post_piles) = player.get_mut("post_piles") {
                let post_piles = post_piles
                    .as_array_mut()
                    .ok_or_else(|| RawFormatError("v1 post_piles is not an array".to_owned()))?;
                for pile in post_piles {
                    let pile = pile
                        .as_array_mut()
                        .ok_or_else(|| RawFormatError("v1 post pile is not an array".to_owned()))?;
                    for card in pile.iter_mut() {
                        *card = decode_card_position(card, header)?;
                    }
                }
            }
            for top in ["blitz_top", "wood_top"] {
                if let Some(card) = player.get(top).cloned() {
                    let decoded = decode_card_position(&card, header)?;
                    player.insert(top.into(), decoded);
                }
            }
        }
    }
    if let Some(dutch) = obj.get_mut("dutch_piles") {
        let dutch = dutch
            .as_object_mut()
            .ok_or_else(|| RawFormatError("v1 dutch_piles is not an object".to_owned()))?;
        for (_color, piles) in dutch.iter_mut() {
            let piles = piles
                .as_array_mut()
                .ok_or_else(|| RawFormatError("v1 Dutch piles are not an array".to_owned()))?;
            for pile in piles {
                let pile = pile
                    .as_object_mut()
                    .ok_or_else(|| RawFormatError("v1 Dutch pile is not an object".to_owned()))?;
                if let Some(cards) = pile.get_mut("cards") {
                    let cards = cards.as_array_mut().ok_or_else(|| {
                        RawFormatError("v1 Dutch pile cards are not an array".to_owned())
                    })?;
                    for card in cards.iter_mut() {
                        *card = decode_card_tuple(card, header)
                            .or_else(|_| decode_card_position(card, header))?;
                    }
                }
            }
        }
    }
    if let Some(blitzer) = obj.get("blitzer").cloned() {
        let decoded = decode_seat_ref(&blitzer, header)?;
        obj.insert("blitzer".into(), decoded);
    }
    if let Some(winners) = obj.get_mut("winners") {
        let winners = winners
            .as_array_mut()
            .ok_or_else(|| RawFormatError("v1 winners is not an array".to_owned()))?;
        for winner in winners.iter_mut() {
            *winner = decode_seat_ref(winner, header)?;
        }
    }
    Ok(out)
}

/// Decode a v1 seat-form `card_id` (`"<seat>:<color>:<number>"`) back to
/// `"<uuid>:<color>:<number>"` (item 10). An id that *looks* seat-form
/// (canonical small-int first segment + known color) but whose seat is
/// unmapped or whose number is not a valid u8 is a format error, never a
/// silent pass-through; genuine UUID-form ids (first segment is not a
/// canonical small int) pass through unchanged.
fn decode_card_id(card_id: &str, header: &HashMap<u8, String>) -> RawFormatResult<Option<String>> {
    let mut parts = card_id.rsplitn(3, ':');
    let (Some(number), Some(color), Some(seat_str)) = (parts.next(), parts.next(), parts.next())
    else {
        return Ok(None);
    };
    let seat: u8 = match seat_str.parse::<u8>() {
        Ok(seat) if seat.to_string() == seat_str => seat,
        _ => return Ok(None),
    };
    if !COLOR_NAMES.contains(&color) {
        return Ok(None);
    }
    let owner = header.get(&seat).ok_or_else(|| {
        RawFormatError(format!(
            "card_id {card_id:?} is seat-form but seat {seat} is not in the v1 header seat map"
        ))
    })?;
    if number.parse::<u8>().is_err() {
        return Err(RawFormatError(format!(
            "card_id {card_id:?} is seat-form but number {number:?} is not a valid u8"
        )));
    }
    Ok(Some(format!("{owner}:{color}:{number}")))
}

fn decode_action_card_ids(value: &mut Value, header: &HashMap<u8, String>) -> RawFormatResult<()> {
    match value {
        Value::Object(map) => {
            for (key, entry) in map.iter_mut() {
                if key == "card_id" {
                    if let Some(card_id) = entry.as_str() {
                        if let Some(decoded) = decode_card_id(card_id, header)? {
                            *entry = json!(decoded);
                        }
                    }
                } else {
                    decode_action_card_ids(entry, header)?;
                }
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                decode_action_card_ids(item, header)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Parse a v1 header record value into its seat → player UUID map.
fn parse_header(value: &Value) -> RawFormatResult<HashMap<u8, String>> {
    let version = value
        .get("format_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| RawFormatError("v1 header record has no integer format_version".into()))?;
    if version != u64::from(RAW_FORMAT_V1) {
        return Err(RawFormatError(format!(
            "unsupported raw format_version {version} (this reader supports v0 and v1)"
        )));
    }
    let players = value
        .get("players")
        .and_then(Value::as_array)
        .ok_or_else(|| RawFormatError("v1 header record has no players array".into()))?;
    let mut header = HashMap::with_capacity(players.len());
    let mut seen_ids: HashSet<&str> = HashSet::new();
    for entry in players {
        let seat_value = entry
            .get("seat")
            .ok_or_else(|| RawFormatError("v1 header player entry has no seat".into()))?;
        let seat = u8::try_from(seat_value.as_u64().ok_or_else(|| {
            RawFormatError(format!(
                "v1 header seat {seat_value} is not an unsigned integer"
            ))
        })?)
        .map_err(|_| RawFormatError(format!("v1 header seat {seat_value} is out of range")))?;
        let player_id = entry
            .get("player_id")
            .and_then(Value::as_str)
            .ok_or_else(|| RawFormatError("v1 header player entry has no player_id".into()))?;
        if !seen_ids.insert(player_id) {
            return Err(RawFormatError(format!(
                "v1 header maps player {player_id} more than once"
            )));
        }
        if header.insert(seat, player_id.to_owned()).is_some() {
            return Err(RawFormatError(format!(
                "v1 header maps seat {seat} more than once"
            )));
        }
    }
    Ok(header)
}

/// Decode one parsed record value: v1 records (after a header in this
/// file) are seat/card-tuple decoded to the v0 shape; v0 records pass
/// through untouched. `observation_after` backfill is the reader's job
/// (it needs the following record).
fn decode_record_value(
    mut value: Value,
    header: &HashMap<u8, String>,
    v1: bool,
) -> RawFormatResult<Value> {
    if !v1 {
        return Ok(value);
    }
    match value.get("kind").and_then(Value::as_str) {
        Some("transition") => {
            if let Some(before) = value.get("observation_before").cloned() {
                let decoded = decode_view_v1(&before, header)?;
                value["observation_before"] = decoded;
            }
            if let Some(after) = value.get("observation_after").cloned() {
                if !after.is_null() {
                    let decoded = decode_view_v1(&after, header)?;
                    value["observation_after"] = decoded;
                }
            }
            if value.get("player_id").is_none() {
                let seat = value.get("seat").cloned().ok_or_else(|| {
                    RawFormatError("v1 transition has neither player_id nor seat".into())
                })?;
                let player_id = header_player(header, &seat)?;
                value["player_id"] = json!(player_id);
            }
            decode_action_card_ids(&mut value, header)?;
        }
        Some("game_end") => {
            if let Some(scores) = value.get_mut("scores") {
                let scores = scores
                    .as_array_mut()
                    .ok_or_else(|| RawFormatError("v1 game_end scores is not an array".into()))?;
                for score in scores {
                    let score = score.as_object_mut().ok_or_else(|| {
                        RawFormatError("v1 game_end score entry is not an object".into())
                    })?;
                    if let Some(seat) = score.remove("seat") {
                        let player_id = header_player(header, &seat)?;
                        score.insert("player_id".into(), json!(player_id));
                    }
                }
            }
            if let Some(winners) = value.get_mut("winners") {
                let winners = winners
                    .as_array_mut()
                    .ok_or_else(|| RawFormatError("v1 game_end winners is not an array".into()))?;
                for winner in winners.iter_mut() {
                    *winner = decode_seat_ref(winner, header)?;
                }
            }
            if let Some(blitzer) = value.get("blitzer").cloned() {
                let decoded = decode_seat_ref(&blitzer, header)?;
                value["blitzer"] = decoded;
            }
        }
        _ => {}
    }
    Ok(value)
}

fn kind_of(value: &Value) -> Option<&str> {
    value.get("kind").and_then(Value::as_str)
}

fn needs_observation_after(value: &Value) -> bool {
    kind_of(value) == Some("transition")
        && matches!(value.get("observation_after"), None | Some(Value::Null))
}

/// Whether `next` may backfill `current`'s missing `observation_after`
/// (round-1 adjudication 3): the next *transition* in the same game and
/// round with step adjacency (`next.step == current.step + 1`), whose
/// `observation_before` is an object. Step adjacency closes the
/// deleted-line hole: a removed transition can never be silently
/// fabricated from a later one, while a between-step stall rotation is
/// still safe because the writer only omits on exact view equality (a
/// rotation makes the views differ, so the after stays explicit).
fn can_backfill_from(current: &Value, next: &Value) -> bool {
    kind_of(next) == Some("transition")
        && current.get("game_id") == next.get("game_id")
        && current.get("round") == next.get("round")
        && matches!(
            (
                current.get("step").and_then(Value::as_u64),
                next.get("step").and_then(Value::as_u64)
            ),
            (Some(step), Some(next_step)) if next_step == step.wrapping_add(1)
        )
        && matches!(next.get("observation_before"), Some(Value::Object(_)))
}

/// One decoded record awaiting yield, with its source line and format.
struct QueuedRecord {
    value: Value,
    line: u64,
    is_v1: bool,
}

/// Streaming v0/v1 raw record reader: yields decoded v0-shaped JSON record
/// values (header records consumed internally; a v1 record's missing
/// `observation_after` backfilled from the next transition).
///
/// Header enforcement (round-1 item 7): a header record is valid only as
/// the first non-empty line of the source — a second header, or a header
/// after any record line, is a format error, and every body record's
/// `game_id`/`seed` (when present) must match the header's.
///
/// Backfill lookahead (adjudication 3): the successor searched for is the
/// next *transition*, skipping unknown-kind records (which are still
/// yielded in order). A decode error on an intervening line is stashed
/// and yielded once the queued records ahead of it have flushed, so
/// record order is preserved; in that corrupt case the held transition
/// may itself error if it needed the lost line for backfill. At EOF a
/// transition still missing `observation_after` (the writer always keeps
/// it explicit for the last transition) is an error.
pub struct RawRecordReader<R: BufRead> {
    inner: R,
    line_no: u64,
    header: HashMap<u8, String>,
    header_game_id: Option<Value>,
    header_seed: Option<Value>,
    seen_header: bool,
    /// Any non-empty, non-header line has been processed (record or
    /// garbage), so the first-line window for a header has closed.
    seen_any_line: bool,
    saw_v0_records: bool,
    queue: std::collections::VecDeque<QueuedRecord>,
    stashed: Option<RawRecordError>,
    eof: bool,
}

impl<R: BufRead> RawRecordReader<R> {
    /// Wrap a buffered raw JSONL source (plain or decompressing reader).
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            line_no: 0,
            header: HashMap::new(),
            header_game_id: None,
            header_seed: None,
            seen_header: false,
            seen_any_line: false,
            saw_v0_records: false,
            queue: std::collections::VecDeque::new(),
            stashed: None,
            eof: false,
        }
    }

    /// Raw format versions actually seen in this source, sorted ascending:
    /// `0` iff at least one record was decoded in v0 mode (before/no
    /// header), `1` iff a valid header record was seen (round-1 item 13).
    /// A corrupt header is an error and never counts as either. Callers
    /// read this after exhaustion for dataset provenance.
    pub fn format_versions_seen(&self) -> Vec<u32> {
        let mut versions = Vec::with_capacity(2);
        if self.saw_v0_records {
            versions.push(RAW_FORMAT_V0);
        }
        if self.seen_header {
            versions.push(RAW_FORMAT_V1);
        }
        versions
    }

    /// Read and decode the next non-header record, skipping blank lines
    /// and a valid first-line header record. `None` at EOF.
    fn read_decoded(&mut self) -> Option<Result<QueuedRecord, RawRecordError>> {
        let mut line = String::new();
        loop {
            line.clear();
            match self.inner.read_line(&mut line) {
                Ok(0) => return None,
                Ok(_) => {
                    let current_line = self.line_no;
                    self.line_no += 1;
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let value: Value = match serde_json::from_str(trimmed) {
                        Ok(value) => value,
                        Err(source) => {
                            // A garbage first line still closes the
                            // header window (item 7).
                            self.seen_any_line = true;
                            return Some(Err(RawRecordError::Json {
                                line: current_line,
                                source,
                            }));
                        }
                    };
                    if kind_of(&value) == Some("header") {
                        if self.seen_header {
                            return Some(Err(RawRecordError::Format {
                                line: current_line,
                                message: "duplicate v1 header record".to_owned(),
                            }));
                        }
                        if self.seen_any_line {
                            return Some(Err(RawRecordError::Format {
                                line: current_line,
                                message:
                                    "v1 header record is only valid as the first non-empty line"
                                        .to_owned(),
                            }));
                        }
                        match parse_header(&value) {
                            Ok(header) => {
                                self.header_game_id = value.get("game_id").cloned();
                                self.header_seed = value.get("seed").cloned();
                                self.header = header;
                                self.seen_header = true;
                                continue;
                            }
                            Err(error) => {
                                self.seen_any_line = true;
                                return Some(Err(RawRecordError::Format {
                                    line: current_line,
                                    message: error.0,
                                }));
                            }
                        }
                    }
                    self.seen_any_line = true;
                    // Item 7: body records must agree with the header's
                    // game_id/seed when the header carries them.
                    if self.seen_header {
                        if let (Some(expected), Some(actual)) =
                            (&self.header_game_id, value.get("game_id"))
                        {
                            if actual != expected {
                                return Some(Err(RawRecordError::Format {
                                    line: current_line,
                                    message: format!(
                                        "record game_id {actual} does not match header game_id {expected}"
                                    ),
                                }));
                            }
                        }
                        if let (Some(expected), Some(actual)) =
                            (&self.header_seed, value.get("seed"))
                        {
                            if actual != expected {
                                return Some(Err(RawRecordError::Format {
                                    line: current_line,
                                    message: format!(
                                        "record seed {actual} does not match header seed {expected}"
                                    ),
                                }));
                            }
                        }
                    }
                    let v1 = self.seen_header;
                    if !v1 {
                        self.saw_v0_records = true;
                    }
                    return Some(
                        decode_record_value(value, &self.header, v1)
                            .map(|decoded| QueuedRecord {
                                value: decoded,
                                line: current_line,
                                is_v1: v1,
                            })
                            .map_err(|error| RawRecordError::Format {
                                line: current_line,
                                message: error.0,
                            }),
                    );
                }
                Err(source) => {
                    return Some(Err(RawRecordError::Io {
                        line: self.line_no,
                        source,
                    }));
                }
            }
        }
    }

    /// Read at most one more decoded record into the queue (no-op at EOF
    /// or while an error is stashed).
    fn fill_one(&mut self) {
        if self.eof || self.stashed.is_some() {
            return;
        }
        match self.read_decoded() {
            None => self.eof = true,
            Some(Ok(record)) => self.queue.push_back(record),
            Some(Err(error)) => self.stashed = Some(error),
        }
    }
}

impl<R: BufRead> Iterator for RawRecordReader<R> {
    type Item = Result<Value, RawRecordError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.queue.is_empty() {
                // A stashed error surfaces once nothing is queued ahead.
                if let Some(error) = self.stashed.take() {
                    return Some(Err(error));
                }
                if self.eof {
                    return None;
                }
                self.fill_one();
                continue;
            }
            let front_needs_backfill = {
                let front = &self.queue[0];
                // Backfill is a v1 mechanism: only v1 records may omit
                // `observation_after`. A v0 record missing it is yielded
                // as-is so typed parsers surface it exactly as before
                // this format existed (the builder excludes it; the
                // policy loader's subset parser tolerates records
                // without the field, as it always has).
                front.is_v1 && needs_observation_after(&front.value)
            };
            if !front_needs_backfill {
                let front = self.queue.pop_front().expect("queue checked non-empty");
                return Some(Ok(front.value));
            }
            // Search queued/streamed records for the next *transition*
            // (unknown kinds are skipped here but stay queued to be
            // yielded in order after this record).
            let mut successor_index: Option<usize> = None;
            let mut index = 1;
            loop {
                if index < self.queue.len() {
                    if kind_of(&self.queue[index].value) == Some("transition") {
                        successor_index = Some(index);
                        break;
                    }
                    index += 1;
                    continue;
                }
                if self.eof || self.stashed.is_some() {
                    break;
                }
                let before_len = self.queue.len();
                self.fill_one();
                if self.queue.len() == before_len {
                    break;
                }
            }
            let front = self.queue.pop_front().expect("queue checked non-empty");
            let backfilled = successor_index.and_then(|si| {
                // After the pop, the successor sits at `si - 1`.
                let successor = &self.queue[si - 1];
                can_backfill_from(&front.value, &successor.value)
                    .then(|| successor.value.get("observation_before").cloned())?
            });
            return Some(match backfilled {
                Some(before) => {
                    let mut value = front.value;
                    value["observation_after"] = before;
                    Ok(value)
                }
                None => Err(RawRecordError::Format {
                    line: front.line,
                    message: "transition is missing observation_after and has no following \
                              transition in the same game and round with step adjacency \
                              to backfill from"
                        .to_owned(),
                }),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn write_text(path: &Path, text: &str, compressed: bool) {
        if compressed {
            let file = File::create(path).unwrap();
            let mut encoder = zstd::stream::write::Encoder::new(file, 3).unwrap();
            encoder.write_all(text.as_bytes()).unwrap();
            encoder.finish().unwrap();
        } else {
            std::fs::write(path, text).unwrap();
        }
    }

    /// Round-1 item 11: the decompressed ceiling errors (never truncates)
    /// for both plain and zstd files, and reads fully under the limit.
    #[test]
    fn decompressed_limit_errors_past_the_ceiling() {
        let tmp = tempfile::tempdir().unwrap();
        let text = "123456789"; // 9 bytes
        for compressed in [false, true] {
            let name = if compressed { "g.jsonl.zst" } else { "g.jsonl" };
            let path = tmp.path().join(name);
            write_text(&path, text, compressed);

            let mut bounded = open_raw_jsonl_with_limit(&path, 8).unwrap();
            let mut buf = Vec::new();
            let error = bounded
                .read_to_end(&mut buf)
                .expect_err("reading past the ceiling must error");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(
                error.to_string().contains("byte limit"),
                "error must name the limit, got: {error}"
            );

            let mut roomy = open_raw_jsonl_with_limit(&path, 64).unwrap();
            let mut decoded = Vec::new();
            roomy.read_to_end(&mut decoded).unwrap();
            assert_eq!(decoded, text.as_bytes());
        }
    }

    /// Round-1 item 9: logical dedupe keeps the plain twin (sorts first).
    #[test]
    fn dedupe_keeps_one_file_per_logical_game() {
        let files = dedupe_raw_files(vec![
            PathBuf::from("b.jsonl.zst"),
            PathBuf::from("a.jsonl.zst"),
            PathBuf::from("a.jsonl"),
            PathBuf::from("a.jsonl"),
        ]);
        assert_eq!(
            files,
            vec![PathBuf::from("a.jsonl"), PathBuf::from("b.jsonl.zst")]
        );
    }

    fn reader(text: &str) -> RawRecordReader<std::io::Cursor<Vec<u8>>> {
        RawRecordReader::new(std::io::Cursor::new(text.as_bytes().to_vec()))
    }

    const HEADER: &str = "{\"kind\":\"header\",\"format_version\":1,\"game_id\":\"g\",\
        \"seed\":1,\"players\":[{\"seat\":0,\"player_id\":\"p0\"},{\"seat\":1,\"player_id\":\"p1\"}]}\n";

    fn transition_line(step: u64, round: u64, after: Option<&str>) -> String {
        let after_part = match after {
            Some(after) => format!(",\"observation_after\":{after}"),
            None => String::new(),
        };
        format!(
            "{{\"kind\":\"transition\",\"game_id\":\"g\",\"seed\":1,\"round\":{round},\
             \"step\":{step},\"seat\":0,\"policy\":\"mid\",\
             \"observation_before\":{{\"state_version\":{step}}},\"candidates\":[],\
             \"chosen\":{{\"type\":\"deal_wood\"}},\"accepted\":true{after_part}}}\n"
        )
    }

    /// Ticket 19 part A: a missing `observation_after` backfills from the
    /// next transition in the same game+round; an explicit after (the
    /// same-round exception shape) is never overwritten.
    #[test]
    fn reader_backfills_missing_after_and_keeps_explicit_after() {
        let text = format!(
            "{HEADER}{}\n{}",
            transition_line(0, 1, None).trim_end(),
            transition_line(1, 1, Some("{\"state_version\":99}")).trim_end()
        );
        let items: Vec<Result<Value, RawRecordError>> = reader(&text).collect();
        assert_eq!(items.len(), 2);
        let first = items[0].as_ref().expect("first record decodes");
        assert_eq!(first["observation_after"]["state_version"], 1);
        assert_eq!(first["player_id"], "p0");
        let second = items[1].as_ref().expect("second record decodes");
        assert_eq!(second["observation_after"]["state_version"], 99);
    }

    /// A missing `observation_after` with no following same-game+round
    /// transition (EOF, or the next round's first transition) is an error,
    /// and the following record is still yielded afterwards.
    #[test]
    fn reader_errors_when_missing_after_cannot_backfill() {
        // EOF case.
        let text = format!("{HEADER}{}", transition_line(0, 1, None));
        let mut items = reader(&text);
        let err = items.next().expect("one item").expect_err("must error");
        assert!(matches!(err, RawRecordError::Format { .. }), "got {err:?}");
        assert!(items.next().is_none());

        // Next-round case: backfill must not cross the round boundary.
        let text = format!(
            "{HEADER}{}{}",
            transition_line(0, 1, None),
            transition_line(1, 2, Some("{\"state_version\":7}"))
        );
        let items: Vec<_> = reader(&text).collect();
        assert!(matches!(items[0], Err(RawRecordError::Format { .. })));
        assert!(items[1].is_ok(), "next-round record still yields");
    }

    /// Ticket 19 parts B/C decode failures are errors, never silent drops:
    /// unknown seat in a card tuple, duplicate header seats, and an
    /// unsupported format version.
    #[test]
    fn reader_rejects_unknown_seat_bad_header_and_bad_version() {
        let bad_card = "{\"kind\":\"transition\",\"game_id\":\"g\",\"seed\":1,\"round\":1,\
            \"step\":0,\"seat\":0,\"policy\":\"mid\",\
            \"observation_before\":{\"players\":[{\"seat\":0,\"post_piles\":[[[9,\"blue\",1]]],\
            \"blitz_top\":null,\"wood_top\":null}],\"scores\":[],\"dutch_piles\":{},\
            \"blitzer\":null,\"winners\":[]},\"candidates\":[],\
            \"chosen\":{\"type\":\"deal_wood\"},\"accepted\":true,\
            \"observation_after\":{\"state_version\":1}}\n";
        let text = format!("{HEADER}{bad_card}");
        let err = reader(&text)
            .next()
            .expect("one item")
            .expect_err("unknown seat must error");
        assert!(err.to_string().contains("seat 9"), "got: {err}");

        let dup_header = "{\"kind\":\"header\",\"format_version\":1,\"players\":\
            [{\"seat\":0,\"player_id\":\"p0\"},{\"seat\":0,\"player_id\":\"p1\"}]}\n";
        let err = reader(dup_header)
            .next()
            .expect("one item")
            .expect_err("duplicate seat must error");
        assert!(err.to_string().contains("more than once"), "got: {err}");

        let bad_version = "{\"kind\":\"header\",\"format_version\":2,\"players\":[]}\n\
            {\"kind\":\"game_end\",\"game_id\":\"g\",\"seed\":1,\"finished\":true,\
            \"scores\":[],\"winners\":[],\"blitzer\":null}\n";
        let err = reader(bad_version)
            .next()
            .expect("one item")
            .expect_err("unsupported version must error");
        assert!(err.to_string().contains("format_version 2"), "got: {err}");
    }

    /// An invalid JSON line surfaces as a `Json` error and iteration
    /// continues with the following record (the builder counts it as
    /// excluded rather than aborting the whole file).
    #[test]
    fn reader_yields_json_error_and_continues() {
        let text = format!(
            "{HEADER}not json\n{}",
            transition_line(0, 1, Some("{\"state_version\":1}"))
        );
        let items: Vec<_> = reader(&text).collect();
        assert!(matches!(items[0], Err(RawRecordError::Json { .. })));
        assert!(items[1].is_ok(), "record after the bad line still yields");
        assert_eq!(items.len(), 2);
    }

    /// Format detection (item 13): the sorted set of versions actually
    /// seen — header → [1], no header → [0], nothing read → [].
    #[test]
    fn reader_reports_detected_format_versions_seen() {
        let mut r = reader(&format!(
            "{HEADER}{}",
            transition_line(0, 1, Some("{\"state_version\":1}"))
        ));
        assert_eq!(r.format_versions_seen(), Vec::<u32>::new());
        r.next();
        assert_eq!(r.format_versions_seen(), vec![RAW_FORMAT_V1]);

        let mut plain = reader(&transition_line(0, 1, Some("{\"state_version\":1}")));
        plain.next();
        assert_eq!(plain.format_versions_seen(), vec![RAW_FORMAT_V0]);
    }

    /// Item 7: a header is only valid as the first non-empty line — a
    /// second header and a header after v0 records are both rejected.
    #[test]
    fn reader_rejects_duplicate_and_late_headers() {
        let dup = format!("{HEADER}{HEADER}");
        let err = reader(&dup)
            .next()
            .expect("one item")
            .expect_err("duplicate header must error");
        assert!(
            err.to_string().contains("duplicate v1 header"),
            "got: {err}"
        );

        let late = format!(
            "{}{HEADER}",
            transition_line(0, 1, Some("{\"state_version\":1}"))
        );
        let mut items = reader(&late);
        assert!(items.next().expect("v0 record").is_ok());
        let err = items
            .next()
            .expect("one item")
            .expect_err("late header must error");
        assert!(
            err.to_string().contains("first non-empty line"),
            "got: {err}"
        );
    }

    /// Item 7: body records must agree with the header game_id/seed.
    #[test]
    fn reader_validates_header_game_id_and_seed_against_body() {
        let wrong_game = transition_line(0, 1, Some("{\"state_version\":1}"))
            .replace("\"game_id\":\"g\"", "\"game_id\":\"other\"");
        let text = format!("{HEADER}{wrong_game}");
        let err = reader(&text)
            .next()
            .expect("one item")
            .expect_err("game_id mismatch must error");
        assert!(err.to_string().contains("game_id"), "got: {err}");

        let wrong_seed = transition_line(0, 1, Some("{\"state_version\":1}"))
            .replace("\"seed\":1", "\"seed\":2");
        let text = format!("{HEADER}{wrong_seed}");
        let err = reader(&text)
            .next()
            .expect("one item")
            .expect_err("seed mismatch must error");
        assert!(err.to_string().contains("seed"), "got: {err}");
    }

    /// Item 9: step adjacency — deleting step 1 makes step 0's missing
    /// `observation_after` un-backfillable (no fabrication from step 2).
    #[test]
    fn reader_backfill_requires_step_adjacency() {
        let text = format!(
            "{HEADER}{}{}",
            transition_line(0, 1, None),
            transition_line(2, 1, Some("{\"state_version\":3}"))
        );
        let items: Vec<_> = reader(&text).collect();
        assert!(
            matches!(items[0], Err(RawRecordError::Format { .. })),
            "step 0 must not backfill from step 2: {:?}",
            items[0]
        );
        assert!(items[1].is_ok(), "step 2 record still yields");
    }

    /// Item 9 pins: explicit-null `observation_after` in v1 is treated as
    /// missing (backfilled); a v0 record missing the field passes through
    /// untouched for typed parsers to judge.
    #[test]
    fn reader_null_after_is_missing_in_v1_but_v0_passes_through() {
        let null_after = transition_line(0, 1, None).replace(
            "\"accepted\":true}",
            "\"accepted\":true,\"observation_after\":null}",
        );
        let text = format!(
            "{HEADER}{null_after}{}",
            transition_line(1, 1, Some("{\"state_version\":2}"))
        );
        let items: Vec<_> = reader(&text).collect();
        let first = items[0].as_ref().expect("null after backfills");
        assert_eq!(first["observation_after"]["state_version"], 1);

        let v0_text = transition_line(0, 1, None);
        let items: Vec<_> = reader(&v0_text).collect();
        let only = items[0].as_ref().expect("v0 record passes through");
        assert!(only.get("observation_after").is_none());
    }

    /// Adjudication 3: the backfill successor is the next *transition* —
    /// unknown-kind records in between are skipped for the search but
    /// still yielded, in order.
    #[test]
    fn reader_backfill_successor_skips_unknown_kinds() {
        let text = format!(
            "{HEADER}{}{}{}",
            transition_line(0, 1, None),
            "{\"kind\":\"mystery\",\"game_id\":\"g\",\"seed\":1}\n",
            transition_line(1, 1, Some("{\"state_version\":2}"))
        );
        let items: Vec<_> = reader(&text).collect();
        assert_eq!(items.len(), 3);
        let first = items[0].as_ref().expect("backfilled from step 1");
        assert_eq!(first["observation_after"]["state_version"], 1);
        let unknown = items[1].as_ref().expect("unknown kind still yielded");
        assert_eq!(unknown["kind"], "mystery");
        assert!(items[2].is_ok());
    }

    /// Item 10: a seat-form-looking action card_id with unmapped seat or
    /// invalid number is a format error; genuine UUID-form passes through.
    #[test]
    fn reader_seat_form_card_id_errors_when_unmapped_or_invalid() {
        let with_chosen = |chosen: &str| {
            format!(
                "{HEADER}{{\"kind\":\"transition\",\"game_id\":\"g\",\"seed\":1,\"round\":1,\
                 \"step\":0,\"seat\":0,\"policy\":\"mid\",\
                 \"observation_before\":{{\"state_version\":0}},\"candidates\":[],\
                 \"chosen\":{chosen},\"accepted\":true,\
                 \"observation_after\":{{\"state_version\":1}}}}\n"
            )
        };
        let unmapped = with_chosen(
            "{\"type\":\"play_to_dutch\",\"source\":{\"pile\":\"blitz\"},\
             \"card_id\":\"7:blue:1\",\"target_color\":\"blue\"}",
        );
        let err = reader(&unmapped)
            .next()
            .expect("one item")
            .expect_err("unmapped seat-form card_id must error");
        assert!(err.to_string().contains("seat-form"), "got: {err}");

        let bad_number = with_chosen(
            "{\"type\":\"play_to_dutch\",\"source\":{\"pile\":\"blitz\"},\
             \"card_id\":\"0:blue:x\",\"target_color\":\"blue\"}",
        );
        let err = reader(&bad_number)
            .next()
            .expect("one item")
            .expect_err("invalid seat-form number must error");
        assert!(err.to_string().contains("seat-form"), "got: {err}");

        let uuid_form = with_chosen(
            "{\"type\":\"play_to_dutch\",\"source\":{\"pile\":\"blitz\"},\
             \"card_id\":\"00000000-0000-4000-8000-0000000000aa:blue:1\",\"target_color\":\"blue\"}",
        );
        let ok = reader(&uuid_form)
            .next()
            .expect("one item")
            .expect("UUID-form card_id passes through");
        assert_eq!(
            ok["chosen"]["card_id"],
            "00000000-0000-4000-8000-0000000000aa:blue:1"
        );
    }

    /// Item 8: card numbers must be JSON integers in u8 range — a float
    /// number in a tuple is a decode-time format error.
    #[test]
    fn reader_rejects_non_integer_card_numbers() {
        let bad = "{\"kind\":\"transition\",\"game_id\":\"g\",\"seed\":1,\"round\":1,\
            \"step\":0,\"seat\":0,\"policy\":\"mid\",\
            \"observation_before\":{\"players\":[{\"seat\":0,\"post_piles\":[[[0,\"blue\",1.5]]],\
            \"blitz_top\":null,\"wood_top\":null}],\"scores\":[],\"dutch_piles\":{},\
            \"blitzer\":null,\"winners\":[]},\"candidates\":[],\
            \"chosen\":{\"type\":\"deal_wood\"},\"accepted\":true,\
            \"observation_after\":{\"state_version\":1}}\n";
        let text = format!("{HEADER}{bad}");
        let err = reader(&text)
            .next()
            .expect("one item")
            .expect_err("float card number must error");
        assert!(err.to_string().contains("unsigned integer"), "got: {err}");
    }
}
