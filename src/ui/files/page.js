// What htmx leaves to the page: where the focus goes, what a screen reader hears, and what is
// said if hostmux does not answer. Everything works without it, with whole pages.
(() => {
  "use strict";

  const LOST =
    "hostmux does not answer. If it ended, start it again with `hostmux ui` and open its new link. " +
    "A setup that was running may have stopped: the new page says how far it came.";
  let screen = "";
  let again = 0;

  const byId = (id) => document.getElementById(id);
  const name = () => byId("page")?.dataset.screen ?? "";
  const say = (id, text) => {
    const region = byId(id);
    if (region && region.textContent !== text) region.textContent = text;
  };

  document.addEventListener("DOMContentLoaded", () => {
    screen = name();
    byId("problem")?.focus();
  });

  document.addEventListener("htmx:before:request", (event) => {
    if (event.target instanceof HTMLFormElement) {
      say("working", "Working. If a marketplace is asked, this can take a minute.");
    }
  });

  document.addEventListener("htmx:finally:request", () => say("working", ""));

  // The new screen begins at its headline, and a form with something wrong at what is wrong. A
  // page that only counts on leaves the focus where it is.
  document.addEventListener("htmx:after:swap", () => {
    say("trouble", "");
    const isNew = name() !== screen;
    screen = name();
    const target = byId("problem") ?? (isNew ? byId("headline") : null);
    if (target) {
      window.scrollTo(0, 0);
      target.focus({ preventScroll: true });
    }
  });

  const lost = () => {
    say("trouble", LOST);
    // A run goes on whether or not a page sees it, so the page looks again.
    const run = byId("poll");
    if (run) {
      clearTimeout(again);
      again = setTimeout(() => window.htmx.trigger(run, "again"), 3000);
    }
  };
  document.addEventListener("htmx:error", lost);
  document.addEventListener("htmx:response:error", (event) => {
    if ((event.detail?.ctx?.response?.status ?? 500) >= 500) lost();
  });
})();
