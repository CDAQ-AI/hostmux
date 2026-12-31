// The keys, the hints, the count and the motion of the page on usage. Without it, each tab is a
// link and each mark has the hint that the browser itself shows, all figures are in tables, and the
// card says how long each GPU had been as it was when the page was loaded. `page.js` has what goes
// out and what is believed. Nothing here asks for anything or makes a piece of a page.
(() => {
  "use strict";

  const tabs = (of) => [...of.closest("[role=tablist]").querySelectorAll("[role=tab]")];
  const marks = (chart) => [...chart.querySelectorAll(".spot")];

  // One tab is reached with Tab, and the others from there with the arrows.
  const settle = () => {
    for (const tab of document.querySelectorAll("[role=tab]")) {
      tab.tabIndex = tab.getAttribute("aria-selected") === "true" ? 0 : -1;
    }
  };

  // The words of a mark are in its title. Once this shows them, the browser does not do so too.
  const words = (mark) => {
    const title = mark.querySelector("title");
    if (title) {
      mark.dataset.says = title.textContent;
      title.remove();
    }
    return mark.dataset.says ?? "";
  };

  const hide = (chart) => {
    chart.querySelector(".tip").textContent = "";
    chart.querySelector(".spot.on")?.classList.remove("on");
  };

  const show = (chart, mark) => {
    const tip = chart.querySelector(".tip");
    chart.querySelector(".spot.on")?.classList.remove("on");
    mark.classList.add("on");
    const says = words(mark);
    if (tip.textContent !== says) tip.textContent = says;
    // Beside the mark or under it, and never out of the chart.
    const [room, at] = [chart.getBoundingClientRect(), mark.getBoundingClientRect()];
    const isStrip = chart.classList.contains("strips");
    const most = room.width - tip.offsetWidth;
    let left = at.left + at.width / 2 - room.left - tip.offsetWidth / 2;
    if (!isStrip) left = at.right - room.left + 8;
    if (!isStrip && left > most) left = at.left - room.left - 8 - tip.offsetWidth;
    tip.style.left = `${Math.max(0, Math.min(left, most))}px`;
    tip.style.top = isStrip ? `${at.bottom - room.top + 6}px` : "0";
  };

  const onKey = (event) => {
    const tab = event.target.closest("[role=tab]");
    const chart = event.target.closest(".chart");
    const all = tab ? tabs(tab) : chart ? marks(chart) : [];
    if (!all.length || event.ctrlKey || event.metaKey || event.altKey) return;
    if (tab && event.key === " ") {
      event.preventDefault();
      return void tab.click();
    }
    if (chart && event.key === "Escape") return void hide(chart);
    const now = tab ? all.indexOf(tab) : all.findIndex((it) => it.classList.contains("on"));
    const last = all.length - 1;
    // From the end of the tabs it goes on at their start. Time has two ends.
    const to = {
      ArrowLeft: now > 0 ? now - 1 : tab ? last : 0,
      ArrowRight: now < last ? now + 1 : tab ? 0 : last,
      Home: 0,
      End: last,
    }[event.key];
    if (to === undefined) return;
    event.preventDefault();
    if (chart) return void show(chart, all[to]);
    for (const it of all) it.tabIndex = it === all[to] ? 0 : -1;
    all[to].focus();
  };

  document.addEventListener("keydown", onKey);

  document.addEventListener("focusin", (event) => {
    const chart = event.target;
    if (!chart.matches?.(".chart:focus-visible")) return;
    const all = marks(chart);
    if (all.length) show(chart, all[all.length - 1]);
  });

  document.addEventListener("focusout", (event) => {
    if (event.target.matches?.(".chart")) hide(event.target);
  });

  document.addEventListener("pointerover", (event) => {
    const mark = event.target.closest?.(".chart .spot");
    if (mark) show(mark.closest(".chart"), mark);
  });

  document.addEventListener("pointerout", (event) => {
    const chart = event.target.closest?.(".chart");
    if (chart && !chart.contains(event.relatedTarget)) hide(chart);
  });

  // How long each GPU has been as it is. hostmux says it with each event, and between two of them
  // the page counts on. The clock of the day has no part in it, because it can be set.

  let told = null;
  let heard = 0;
  const two = (count) => String(count).padStart(2, "0");
  // As `counted` in `src/ui/usage.rs` writes it.
  const counted = (all) => {
    const [days, hours] = [Math.floor(all / 86400), Math.floor(all / 3600) % 24];
    const time = [hours, Math.floor(all / 60) % 60, all % 60].map(two).join(":");
    return days ? `${days} d ${time}` : time;
  };
  const count = (gone) => {
    // An event about other holds than those on the page is not of its rows.
    if (!told || document.getElementById("page").dataset.seen !== told.seen) return;
    document.querySelectorAll(".live .lasts").forEach((it, i) => {
      const from = told.lasts[i] ?? null;
      if (from !== null) it.textContent = counted(from + gone);
    });
  };
  const countOn = () => count(Math.floor((performance.now() - heard) / 1000));

  document.addEventListener("hostmux:told", (event) => {
    // What is not current any more goes back to what it was at the time that stands above it.
    if (!event.detail) count(0);
    told = event.detail;
    // It can be of a while ago, if the page was drawn since.
    heard = told ? told.heard[0] : 0;
    countOn();
  });
  setInterval(countOn, 1000);

  // Motion, once for each switch. The styles say what moves, and that nothing does for whoever
  // wants none. A switch before the last one has ended puts its own page there, and moves that.

  const root = document.documentElement;
  const choice = (query) => ["view", "measure", "period"].map((name) => query.get(name));
  const chosen = () => choice(new URLSearchParams(poll()?.getAttribute("hx-get").split("?")[1]));
  const poll = () => document.getElementById("poll");
  const isRedrawn = (event) => event.detail.ctx.sourceElement?.id === "poll";
  let moves = 0;

  document.addEventListener("htmx:before:swap", (event) => {
    if (isRedrawn(event) || !document.getElementById("view")) return;
    const from = chosen();
    const to = choice(new URL(event.detail.ctx.request.action, location.href).searchParams);
    moves += 1;
    delete root.dataset.moves;
    if (from.join() === to.join() || !to[0]) return;
    root.dataset.moves = from[0] === to[0] ? "measure" : "view";
    // The mark under the tabs goes from the one to the other.
    const [one, other] = [from[0], to[0]].map((name) =>
      document.getElementById(`tab-${name}`).getBoundingClientRect(),
    );
    root.style.setProperty("--from-x", `${one.left - other.left}px`);
    root.style.setProperty("--from-y", `${one.bottom - other.bottom}px`);
    root.style.setProperty("--from-size", one.width / other.width);
  });

  document.addEventListener("htmx:after:swap", async () => {
    const own = moves;
    const all = document.getAnimations().map((it) => it.finished);
    await Promise.allSettled(all);
    if (own === moves) delete root.dataset.moves;
  });

  // A hint that is open stays open while the page keeps itself current.
  let hint = null;
  const charts = () => [...document.querySelectorAll(".chart")];
  document.addEventListener("htmx:before:swap", (event) => {
    const mark = isRedrawn(event) && document.querySelector(".spot.on");
    const chart = mark && mark.closest(".chart");
    hint = chart ? [charts().indexOf(chart), marks(chart).indexOf(mark)] : null;
    if (!hint) return;
    // The new page has the words of the hint from the start. A screen reader hears them only if they
    // are other ones than before.
    const drawn = event.detail.tasks.find((it) => it.type === "main")?.fragment;
    const next = drawn?.querySelectorAll(".chart")[hint[0]];
    const same = next && marks(next)[hint[1]];
    if (same) next.querySelector(".tip").textContent = words(same);
  });
  document.addEventListener("htmx:after:swap", () => {
    const chart = hint && charts()[hint[0]];
    const mark = chart && marks(chart)[hint[1]];
    if (mark) show(chart, mark);
    countOn();
  });

  // htmx leaves the focus on what has the same id in the new page. If nothing has, such as the way
  // to the month after the last one, it goes to the view, and not to the start of the page.
  let last = "";
  document.addEventListener("htmx:before:swap", () => {
    last = document.activeElement?.id ?? "";
  });

  document.addEventListener("DOMContentLoaded", settle);
  document.addEventListener("htmx:after:swap", () => {
    settle();
    const isLost = last && !document.getElementById(last);
    if (isLost) document.getElementById("view")?.focus();
    last = "";
  });
})();
