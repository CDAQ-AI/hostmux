// The keys and the hints of the page on usage. Without it, each tab is a link and each mark has
// the hint that the browser itself shows, and all figures are in tables. `page.js` has what goes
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
