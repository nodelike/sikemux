// Puts the chosen look on the page before it is drawn. A shared chat or page stays dark.
(function () {
  var light = matchMedia("(prefers-color-scheme: light)");
  var root = document.documentElement;
  function wear() {
    var look = "system";
    try {
      look = localStorage.getItem("sikemux.appearance") || look;
    } catch {
      /* storage is shut off here, so the system decides */
    }
    var shared = /^\/[sp]\//.test(location.pathname);
    var theme =
      !shared && (look === "light" || (look !== "dark" && light.matches))
        ? "light"
        : "dark";
    root.dataset.theme = theme;
    var bar = document.querySelector("meta[name=theme-color]");
    if (bar) bar.content = theme === "light" ? "#f3f3f4" : "#060607";
  }
  wear();
  light.addEventListener("change", wear);
  addEventListener("storage", wear);
  addEventListener("sikemux:appearance", wear);
})();
