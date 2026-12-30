// The first thing that runs in a page, before there is a form or a link in it. From here on the
// browser itself sends no form of this page and follows none of its links. Only htmx does, with
// what `page.js` gives it, and only if both came whole. If the page was cut off, a file did not
// come or a script failed, nothing goes out.
//
// Written so that an old browser can read it: a script that cannot be read holds nothing.
(function () {
  "use strict";

  var BROKEN =
    "Some of this page did not arrive, so it sends nothing. See that “hostmux ui” still runs, " +
    "then load this page again.";

  // `page.js` says so with its last line.
  var isWhole = function () {
    return document.documentElement.hasAttribute("data-is-whole") && !!window.htmx;
  };

  var refuse = function (event) {
    event.preventDefault();
    event.stopImmediatePropagation();
    var region = document.getElementById("trouble");
    if (region) region.textContent = BROKEN;
  };

  window.addEventListener(
    "submit",
    function (event) {
      event.preventDefault();
      if (!isWhole() || !event.target.hasAttribute("data-htmx-powered")) refuse(event);
    },
    true,
  );

  window.addEventListener(
    "click",
    function (event) {
      var link = event.target.closest && event.target.closest("a[href]");
      // To open one in a new tab is the person's own doing.
      if (!link || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
      if (link.origin !== location.origin || link.getAttribute("href").charAt(0) === "#") return;
      event.preventDefault();
      if (!isWhole()) refuse(event);
    },
    true,
  );

  window.addEventListener(
    "htmx:before:request",
    function (event) {
      if (!isWhole()) refuse(event);
    },
    true,
  );
})();
