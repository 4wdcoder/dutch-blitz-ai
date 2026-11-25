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
  var headerEl = document.getElementById("header");
  var listEl = document.getElementById("activity-list");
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

  function setStatus(text) {
    if (statusEl) statusEl.textContent = text;
  }

  function updateHeader(view) {
    if (!headerEl || !view) return;
    headerEl.textContent = "";
    var id = document.createElement("span");
    id.textContent = view.game_id != null ? String(view.game_id) : "";
    headerEl.appendChild(id);

    var round = document.createElement("span");
    round.textContent = " Round " + (view.round != null ? view.round : "");
    headerEl.appendChild(round);

    var phase = document.createElement("span");
    phase.textContent = " " + (view.phase != null ? view.phase : "");
    headerEl.appendChild(phase);

    if (Array.isArray(view.scores)) {
      view.scores.forEach(function (score) {
        var p = document.createElement("span");
        var name = score && score.name != null ? score.name : (score && score.player_id);
        var sc = score && score.score != null ? score.score : "";
        p.textContent = " " + name + ": " + sc;
        headerEl.appendChild(p);
      });
    }
  }

  function appendActivity(ev) {
    if (!listEl || !ev) return;
    var item = document.createElement("li");
    var summary = document.createElement("span");
    summary.textContent = ev.summary != null ? ev.summary : "";
    item.appendChild(summary);
    listEl.appendChild(item);
    if (mode === "live") {
      listEl.scrollTop = listEl.scrollHeight;
    }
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
        updateHeader(data.view);
      } catch (err) { /* ignore */ }
    });
    es.addEventListener("activity", function (e) {
      try {
        var data = JSON.parse(e.data);
        var seq = data && data.event && data.event.seq;
        updateHeader(data.view);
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
      // Completion is decided before mutating the per-stream flags below.
      // A 204 from the server has no status code visible to EventSource, so
      // we infer it from the cursor/total-steps state. Caveat: two consecutive
      // network failures before any successful open can be misclassified as
      // complete, because EventSource exposes no HTTP status.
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
        openStream(0);
      });
    }
  }

  openStream(0);
})();