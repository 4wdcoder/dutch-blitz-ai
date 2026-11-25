(function () {
  "use strict";

  var path = location.pathname;

  function el(tag) { return document.createElement(tag); }

  async function loadRuns() {
    var res = await fetch("/v1/replays");
    var runs = await res.json();
    var list = document.getElementById("run-list");
    if (!list) return;
    runs.forEach(function (run) {
      var li = el("li");
      var a = el("a");
      a.href = "/replay/" + encodeURIComponent(run.name);
      a.textContent = run.name;
      li.appendChild(a);
      var meta = el("span");
      meta.textContent = " seed=" + run.seed + " games=" + run.games;
      li.appendChild(meta);
      list.appendChild(li);
    });
  }

  async function loadGames(run) {
    var res = await fetch("/v1/replays/" + encodeURIComponent(run));
    var games = await res.json();
    var list = document.getElementById("game-list");
    if (!list) return;
    games.forEach(function (game) {
      var li = el("li");
      var a = el("a");
      a.href = "/replay/" + encodeURIComponent(run) + "/" + encodeURIComponent(game.index);
      a.textContent = "Game " + game.index;
      li.appendChild(a);
      var meta = el("span");
      var steps = game.steps != null ? game.steps : "";
      var winner = game.winner != null ? game.winner : "";
      meta.textContent = " size=" + game.size + " steps=" + steps + " winner=" + winner;
      li.appendChild(meta);
      list.appendChild(li);
    });
  }

  if (path === "/replay") {
    loadRuns();
  } else {
    var m = path.match(/^\/replay\/(.+)$/);
    if (m) loadGames(decodeURIComponent(m[1]));
  }
})();