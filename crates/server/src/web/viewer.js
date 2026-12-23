(function () {
  "use strict";

  var path = location.pathname;
  var monitorMatch = path.match(/^\/monitor\/(.+)$/);
  var replayMatch = path.match(/^\/replay\/([^/]+)\/([^/]+)$/);

  var mode = monitorMatch ? "live" : "replay";
  var eventsUrl = "";
  if (monitorMatch) {
    eventsUrl = "/v1/games/" + monitorMatch[1] + "/events";
  } else if (replayMatch) {
    eventsUrl = "/v1/replays/" + replayMatch[1] + "/" + replayMatch[2] + "/events";
  }

  var statusEl = document.getElementById("status");
  var headerTitleEl = document.getElementById("header-title");
  var listEl = document.getElementById("activity-list");
  var showActionsEl = document.getElementById("show-actions");
  var controlsEl = document.getElementById("controls");
  var playPauseBtn = document.getElementById("play-pause");
  var restartBtn = document.getElementById("restart");

  var es = null;
  var lastId = 0;
  var seen = new Set();
  var speed = "1";
  var complete = false;
  var totalSteps = 0;
  var opened = false;
  var streamAfter = 0;
  var awaitingReconnect = false;

  var currentView = null;
  var roundHistory = {};

  var TITLE = "Dutch Blitz Game Monitor";

  function setStatus(text) {
    // Only the title span is ever updated — the header also holds the
    // Back link, which must survive. The connected state reads in the
    // title and clears the status line; every other status
    // (connecting/disconnected/replay complete) shows there as before.
    var isConnected = text === "connected";
    if (headerTitleEl) {
      headerTitleEl.textContent = isConnected ? TITLE + " (Connected)" : TITLE;
    }
    if (statusEl) statusEl.textContent = isConnected ? "" : text;
  }

  function eventKind(ev) {
    if (!ev) return "";
    return ev.type != null ? ev.type : (ev.kind != null ? ev.kind : "");
  }

  function genderGlyph(color) {
    if (color === "blue" || color === "red") return "♂";
    return "♀";
  }

  function actionsVisible() {
    return !showActionsEl || showActionsEl.checked;
  }

  function clearActivity() {
    if (listEl) listEl.textContent = "";
  }

  function syncActivityVisibility() {
    if (!listEl) return;
    var visible = actionsVisible();
    listEl.style.display = visible ? "" : "none";
    if (!visible) clearActivity();
  }

  function appendActivity(ev) {
    if (!listEl || !ev || !actionsVisible()) return;
    var item = document.createElement("li");
    var summary = document.createElement("span");
    summary.textContent = ev.summary != null ? ev.summary : "";
    item.appendChild(summary);
    listEl.appendChild(item);
    if (mode === "live") {
      listEl.scrollTop = listEl.scrollHeight;
    }
  }

  function findScore(view, playerId) {
    if (!view || !Array.isArray(view.scores)) return null;
    for (var i = 0; i < view.scores.length; i++) {
      if (view.scores[i] && view.scores[i].player_id === playerId) return view.scores[i];
    }
    return null;
  }

  function renderCard(card) {
    var el = document.createElement("div");
    var color = card && card.color != null ? String(card.color) : "";
    el.className = "card " + color;
    var glyph = document.createElement("span");
    glyph.className = "glyph";
    glyph.textContent = genderGlyph(color);
    el.appendChild(glyph);
    var num = document.createElement("span");
    num.className = "number";
    num.textContent = (card && card.number != null ? card.number : "");
    el.appendChild(num);
    return el;
  }

  function renderDutchPiles(view) {
    var container = document.getElementById("dutch-piles");
    if (!container) return;
    container.textContent = "";
    var title = document.createElement("div");
    title.className = "panel-title";
    title.textContent = "Shared Blitz Piles";
    container.appendChild(title);

    var colors = ["blue", "red", "yellow", "green"];
    colors.forEach(function (color) {
      var group = document.createElement("div");
      group.className = "dutch-color " + color;
      var piles = (view && view.dutch_piles && Array.isArray(view.dutch_piles[color]))
        ? view.dutch_piles[color]
        : [];
      piles.forEach(function (pile) {
        var card = document.createElement("div");
        var cls = "card " + color;
        if (pile && pile.complete) cls += " complete";
        card.className = cls;
        var glyph = document.createElement("span");
        glyph.className = "glyph";
        glyph.textContent = genderGlyph(color);
        card.appendChild(glyph);
        var num = document.createElement("span");
        num.className = "number";
        num.textContent = (pile && pile.top != null ? pile.top : "");
        card.appendChild(num);
        if (pile && pile.complete) {
          var mark = document.createElement("span");
          mark.className = "complete-mark";
          mark.textContent = "✓";
          card.appendChild(mark);
        }
        group.appendChild(card);
      });
      container.appendChild(group);
    });
  }

  function pileRule() {
    var hr = document.createElement("hr");
    hr.className = "pile-rule";
    return hr;
  }

  // Builds one panel from a PlayerView subset (name, post_piles, and the
  // blitz/wood/hand fields, plus player_id for the score lookup). The
  // waiting placeholder passes player_id: null, so the score lookup is
  // explicitly guarded and yields an empty total for it.
  function buildPlayerPanel(view, p) {
    var score = p && p.player_id != null ? findScore(view, p.player_id) : null;
    var panel = document.createElement("div");
    panel.className = "player-panel";

    var head = document.createElement("div");
    head.className = "player-head";
    var name = document.createElement("span");
    name.className = "player-name";
    name.textContent = p && p.name != null ? p.name : (p && p.player_id != null ? p.player_id : "");
    head.appendChild(name);
    var total = document.createElement("span");
    total.className = "player-total";
    total.textContent = score && score.score != null ? String(score.score) : "";
    head.appendChild(total);
    panel.appendChild(head);

    var postWrap = document.createElement("div");
    postWrap.className = "post-piles";
    postWrap.appendChild(pileRule());
    var postLabel = document.createElement("div");
    postLabel.className = "section-label";
    postLabel.textContent = "Post";
    postWrap.appendChild(postLabel);
    var piles = (p && Array.isArray(p.post_piles)) ? p.post_piles : [];
    piles.forEach(function (pile) {
      var pileEl = document.createElement("div");
      pileEl.className = "pile";
      var countEl = document.createElement("span");
      countEl.className = "count";
      countEl.textContent = String(Array.isArray(pile) ? pile.length : 0);
      pileEl.appendChild(countEl);
      if (Array.isArray(pile) && pile.length > 0) {
        pileEl.appendChild(renderCard(pile[pile.length - 1]));
      }
      postWrap.appendChild(pileEl);
    });
    panel.appendChild(postWrap);

    var blitzEl = document.createElement("div");
    blitzEl.className = "blitz";
    blitzEl.appendChild(pileRule());
    var blitzLabel = document.createElement("div");
    blitzLabel.className = "section-label";
    blitzLabel.textContent = "Blitz";
    blitzEl.appendChild(blitzLabel);
    var blitzCount = document.createElement("span");
    blitzCount.className = "count";
    blitzCount.textContent = String(p && p.blitz_count != null ? p.blitz_count : 0);
    blitzEl.appendChild(blitzCount);
    if (p && p.blitz_top) {
      blitzEl.appendChild(renderCard(p.blitz_top));
    }
    panel.appendChild(blitzEl);

    var woodHandEl = document.createElement("div");
    woodHandEl.className = "wood-hand";
    woodHandEl.appendChild(pileRule());
    var woodHandLabel = document.createElement("div");
    woodHandLabel.className = "section-label";
    woodHandLabel.textContent = "Wood + Hand";
    woodHandEl.appendChild(woodHandLabel);
    var wood_count = (p && p.wood_count != null) ? p.wood_count : 0;
    var hand_count = (p && p.hand_count != null) ? p.hand_count : 0;
    var woodHandCount = document.createElement("span");
    woodHandCount.className = "count";
    woodHandCount.textContent = wood_count + " of " + (wood_count + hand_count);
    woodHandEl.appendChild(woodHandCount);
    if (p && p.wood_top) {
      woodHandEl.appendChild(renderCard(p.wood_top));
    }
    panel.appendChild(woodHandEl);

    return panel;
  }

  function renderPlayerPanels(view) {
    var container = document.getElementById("player-panels");
    if (!container) return;
    container.textContent = "";
    if (!view || !Array.isArray(view.players)) return;

    view.players.forEach(function (p) {
      container.appendChild(buildPlayerPanel(view, p));
    });

    // Waiting phase only ("waiting" is the GamePhase serde name): pad
    // to four panels so the layout does not shift as players join. The
    // required-player count is not exposed in PublicGameView; four is
    // the standard Dutch Blitz seat count for this padding, and during
    // waiting the pad-to-4 phantom seats for <4-player games are an
    // accepted trade-off. The "ready" phase is deliberately not
    // padded: its roster is full at the configured count, so padding
    // there would show phantom seats for 2/3-player games that vanish
    // at in_progress. Once in progress, joined players only render, as
    // before. Placeholders reuse the real panel builder with a
    // joined-but-not-dealt synthetic player (empty post piles, zero
    // counts, no cards; the builder's explicit score guard yields an
    // empty total for the null placeholder id).
    if (view.phase === "waiting") {
      // Mirror the joined players' post-pile count: first joined
      // player with a non-empty post_piles array wins, else default 3
      // (the empty-lobby edge self-corrects on the first join).
      var pileCount = 3;
      for (var k = 0; k < view.players.length; k++) {
        var joined = view.players[k];
        if (joined && Array.isArray(joined.post_piles) && joined.post_piles.length > 0) {
          pileCount = joined.post_piles.length;
          break;
        }
      }
      for (var i = view.players.length; i < 4; i++) {
        var emptyPiles = [];
        for (var j = 0; j < pileCount; j++) emptyPiles.push([]);
        container.appendChild(buildPlayerPanel(view, {
          player_id: null,
          name: "Waiting…",
          post_piles: emptyPiles,
          blitz_count: 0,
          blitz_top: null,
          wood_count: 0,
          wood_top: null,
          hand_count: 0
        }));
      }
    }
  }

  function completedBlitzer(kind, view) {
    // Single source of truth: the frame's public view. The blitzer was
    // publicly announced at round end (null for a stall-ended round, which
    // never highlights). Event details are not consulted — the server
    // guarantees replay details mirror the view blitzer.
    if (kind === "round_stalled") return null;
    return view && view.blitzer != null ? view.blitzer : null;
  }

  function recordRound(view, round, blitzer) {
    if (!view || !Array.isArray(view.scores)) return;
    var r = (round != null ? round : (view.round != null ? view.round : 0));
    // The completed-round entry carries its scores and blitzer together,
    // so the two can never drift apart. (If seek/scrub ever lands,
    // truncate roundHistory entries past the seek round here.)
    roundHistory[r] = {
      scores: view.scores.map(function (s) {
        return { player_id: s.player_id, name: s.name, round_score: s.round_score };
      }),
      blitzer: blitzer != null ? blitzer : null
    };
  }

  function renderScorecard() {
    var container = document.getElementById("scorecard");
    if (!container) return;
    container.textContent = "";
    var title = document.createElement("div");
    title.className = "panel-title";
    title.textContent = "Scorecard";
    container.appendChild(title);

    var view = currentView;
    if (!view || !Array.isArray(view.scores)) return;

    var rounds = Object.keys(roundHistory).map(function (k) { return Number(k); }).sort(function (a, b) { return a - b; });

    var table = document.createElement("table");
    table.className = "scorecard-table";
    var thead = document.createElement("thead");
    var hrow = document.createElement("tr");
    var th0 = document.createElement("th");
    th0.textContent = "Round";
    hrow.appendChild(th0);
    view.scores.forEach(function (s) {
      var th = document.createElement("th");
      th.className = "scorecard-name";
      th.textContent = s && s.name != null ? s.name : (s && s.player_id != null ? s.player_id : "");
      hrow.appendChild(th);
    });
    thead.appendChild(hrow);
    table.appendChild(thead);

    var tbody = document.createElement("tbody");
    rounds.forEach(function (r) {
      var tr = document.createElement("tr");
      var tdRound = document.createElement("td");
      tdRound.textContent = "R" + r;
      tr.appendChild(tdRound);
      var entry = roundHistory[r];
      var entryScores = entry && Array.isArray(entry.scores) ? entry.scores : [];
      var blitzer = entry && entry.blitzer != null ? entry.blitzer : null;
      view.scores.forEach(function (s) {
        var rs = 0;
        for (var i = 0; i < entryScores.length; i++) {
          if (entryScores[i] && entryScores[i].player_id === s.player_id) {
            rs = entryScores[i].round_score != null ? entryScores[i].round_score : 0;
            break;
          }
        }
        var td = document.createElement("td");
        td.textContent = String(rs);
        if (blitzer != null && blitzer === s.player_id) {
          td.className = "scorecard-winner";
        }
        tr.appendChild(td);
      });
      tbody.appendChild(tr);
    });

    var totalRow = document.createElement("tr");
    var tdTotalLabel = document.createElement("td");
    tdTotalLabel.textContent = "Total";
    totalRow.appendChild(tdTotalLabel);
    view.scores.forEach(function (s) {
      var observedTotal = 0;
      rounds.forEach(function (r) {
        var entry = roundHistory[r];
        var entryScores = entry && Array.isArray(entry.scores) ? entry.scores : [];
        for (var i = 0; i < entryScores.length; i++) {
          if (entryScores[i] && entryScores[i].player_id === s.player_id) {
            observedTotal += (entryScores[i].round_score != null ? entryScores[i].round_score : 0);
            break;
          }
        }
      });
      var total = (s && s.score != null) ? s.score : observedTotal;
      var td = document.createElement("td");
      td.textContent = String(total);
      if (view.phase === "finished" && Array.isArray(view.winners) && view.winners.indexOf(s.player_id) !== -1) {
        td.className = "scorecard-winner";
      }
      totalRow.appendChild(td);
    });
    tbody.appendChild(totalRow);

    table.appendChild(tbody);
    container.appendChild(table);
  }

  function renderBoard(view) {
    renderDutchPiles(view);
    renderPlayerPanels(view);
  }

  function buildUrl(after) {
    var url = eventsUrl;
    var params = [];
    if (after && after > 0) params.push("after=" + encodeURIComponent(after));
    if (mode === "replay") params.push("speed=" + encodeURIComponent(speed));
    if (params.length) url += "?" + params.join("&");
    return url;
  }

  function openStream(after) {
    if (es) {
      es.close();
      es = null;
    }
    if (complete) return;
    opened = false;
    awaitingReconnect = false;
    streamAfter = after || 0;
    setStatus("connecting");
    es = new EventSource(buildUrl(streamAfter));
    es.onopen = function () {
      opened = true;
      awaitingReconnect = false;
      if (!complete) setStatus("connected");
    };
    es.addEventListener("snapshot", function (e) {
      try {
        var data = JSON.parse(e.data);
        currentView = data.view;
        if (data.view && (data.view.phase === "round_over" || data.view.phase === "finished")) {
          // Backfill the just-ended round (same same-round guard as the
          // activity path: the entry is recorded under the view's round)
          // so late joiners/reconnects get its row and highlight. Earlier
          // rounds are not in the snapshot and remain missing — fail-safe,
          // never wrong.
          recordRound(data.view, data.view.round, completedBlitzer(null, data.view));
        }
        renderBoard(data.view);
        renderScorecard();
      } catch (err) { /* ignore */ }
    });
    es.addEventListener("activity", function (e) {
      try {
        var data = JSON.parse(e.data);
        var seq = data && data.event && data.event.seq;
        currentView = data.view;
        var kind = data.event ? eventKind(data.event) : "";
        if (kind === "round_ended" || kind === "round_stalled" || kind === "game_ended") {
          if (data.event.round != null && data.view && data.view.round != null && data.event.round === data.view.round) {
            recordRound(data.view, data.event.round, completedBlitzer(kind, data.view));
          }
        }
        renderBoard(data.view);
        renderScorecard();
        if (seq != null && !seen.has(seq)) {
          seen.add(seq);
          appendActivity(data.event);
        }
        var id = e.lastEventId ? Number(e.lastEventId) : (seq != null ? seq : lastId);
        if (!isNaN(id) && id > lastId) lastId = id;
      } catch (err) { /* ignore */ }
    });
    es.addEventListener("end", function (e) {
      try {
        var data = JSON.parse(e.data);
        if (data && data.steps != null) totalSteps = data.steps;
      } catch (err) { /* ignore */ }
      complete = true;
      if (es) {
        es.close();
        es = null;
      }
      setStatus("replay complete");
    });
    es.onerror = function () {
      if (complete) return;
      var wasOpened = opened;
      var canComplete =
        mode === "replay" &&
        ((totalSteps > 0 && lastId >= totalSteps) ||
          (!opened && (streamAfter > 0 || awaitingReconnect)));
      if (canComplete) {
        complete = true;
        if (es) {
          es.close();
          es = null;
        }
        setStatus("replay complete");
        return;
      }
      if (wasOpened) {
        opened = false;
        awaitingReconnect = true;
      }
      setStatus("disconnected");
    };
  }

  if (showActionsEl) {
    showActionsEl.addEventListener("change", syncActivityVisibility);
  }
  syncActivityVisibility();

  if (mode === "live") {
    if (controlsEl) controlsEl.hidden = true;
  } else {
    if (controlsEl) controlsEl.hidden = false;
    if (playPauseBtn) {
      playPauseBtn.addEventListener("click", function () {
        if (es) {
          es.close();
          es = null;
          setStatus("disconnected");
        } else {
          openStream(lastId);
        }
      });
    }
    var speedMap = { "0.5": document.getElementById("speed-0.5"), "1": document.getElementById("speed-1"), "2": document.getElementById("speed-2") };
    Object.keys(speedMap).forEach(function (value) {
      var btn = speedMap[value];
      if (!btn) return;
      btn.addEventListener("click", function () {
        speed = value;
        if (es && !complete) {
          var cur = lastId;
          es.close();
          es = null;
          openStream(cur);
        }
      });
    });
    if (restartBtn) {
      restartBtn.addEventListener("click", function () {
        lastId = 0;
        seen.clear();
        complete = false;
        totalSteps = 0;
        if (listEl) listEl.textContent = "";
        roundHistory = {};
        currentView = null;
        var sc = document.getElementById("scorecard");
        if (sc) sc.textContent = "";
        var dp = document.getElementById("dutch-piles");
        if (dp) dp.textContent = "";
        var pp = document.getElementById("player-panels");
        if (pp) pp.textContent = "";
        openStream(0);
      });
    }
  }

  openStream(0);
})();