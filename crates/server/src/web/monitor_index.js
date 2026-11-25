(function () {
  "use strict";

  var listEl = document.getElementById("game-list");
  var emptyEl = document.getElementById("empty");

  async function load() {
    var res = await fetch("/v1/games");
    var games = await res.json();
    listEl.textContent = "";
    if (!games || games.length === 0) {
      emptyEl.textContent = "No active games";
      return;
    }
    emptyEl.textContent = "";
    games.forEach(function (game) {
      var li = document.createElement("li");
      var a = document.createElement("a");
      a.href = "/monitor/" + encodeURIComponent(game.game_id);
      a.textContent = game.game_id;
      li.appendChild(a);
      var meta = document.createElement("span");
      meta.textContent = " " + game.joined + " / " + game.required + " " + game.status;
      li.appendChild(meta);
      listEl.appendChild(li);
    });
  }

  load();
  setInterval(load, 15000);
})();
