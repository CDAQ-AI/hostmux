// What htmx leaves to the page: where the focus goes, what a screen reader hears, what is said if
// hostmux does not answer, and that nobody else is taken for it. Without scripts everything works
// too, with whole pages. And what keeps a page current.
//
// Once `hostmux ui` has ended, anybody on the machine can listen on its port. So each request asks
// for a proof that only the server that made this page can give, and nothing of an answer is used
// before that. A form is sealed with the same key. `src/ui/proof.rs` is the other side of it.
//
// This script is in the page itself and not loaded, because whoever could leave it out or replace
// it would have the forms. `guard.js` runs before it and holds everything until its last line.
(() => {
  "use strict";

  const CLEARED = " What was typed as a key was cleared from this page.";
  const LOST =
    "hostmux does not answer. If it ended, close this page, start “hostmux ui” again and open its " +
    "new link. A setup that was running may have stopped: the new page says how far it came.";
  const STRANGER =
    "What answers here now is not the hostmux that made this page, so nothing from it is shown. " +
    "Close this page. Stop “hostmux ui” if it still runs, start it again and open its new link.";
  const NO_FILE = "hostmux has no such file now. Load this page again: it says why.";
  const TOO_LONG =
    "What was typed is longer than hostmux takes, so it was not sent. Look for a field with " +
    "something in it that does not belong there.";
  const UNABLE =
    "This browser cannot check that it is hostmux that answers, so this page sends nothing. Open " +
    "a new link of “hostmux ui” in another browser, or run “hostmux setup”.";

  class Stranger extends Error {}
  class Unable extends Error {}
  class TooLong extends Error {}
  class Crowded extends Error {}
  class Late extends Error {}

  // The most bytes of a form that fit into a request once they are sealed.
  const LONGEST_FORM = 32716;

  // How long the status may take, in milliseconds. hostmux itself waits up to 40 seconds for a
  // coordinator that hangs, and then says so. After as long without a word, what the page listens
  // to is given up.
  const POLL_LIMIT = 45000;
  // hostmux looks every 3 seconds. After this long without a word, nothing is called current.
  const QUIET = 10000;
  // How long the page waits before it listens again. It doubles each time, up to the last.
  const FIRST_WAIT = 1000;
  const LAST_WAIT = 30000;
  // No event is near as long.
  const LONGEST_EVENT = 65536;
  const NOT_CURRENT = "It is not kept current now.";
  const CROWDED =
    "Too many pages of hostmux are open to keep each of them current, and this is one too many. " +
    "Close another one. This page tries again by itself.";

  // Only here, and in no request: whoever has it can pass for hostmux.
  const meta = document.querySelector('meta[name="hostmux-key"]');
  const key = meta.content;
  meta.remove();
  let isOver = false;
  let screen = "";
  let again = 0;
  let isLost = false;

  const byId = (id) => document.getElementById(id);
  const name = () => byId("page")?.dataset.screen ?? "";
  const say = (id, text) => {
    const region = byId(id);
    if (region && region.textContent !== text) region.textContent = text;
  };

  // Who answers

  const bytes = (text) => new TextEncoder().encode(text);
  const joined = (parts) => {
    const all = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
    let at = 0;
    for (const part of parts) {
      all.set(part, at);
      at += part.length;
    }
    return all;
  };
  const hex = (some) => Array.from(some, (byte) => byte.toString(16).padStart(2, "0")).join("");
  const random = (count) => crypto.getRandomValues(new Uint8Array(count));

  let signer;
  const sign = async (...parts) => {
    if (!crypto.subtle) throw new Unable();
    const kind = { name: "HMAC", hash: "SHA-256" };
    signer ??= crypto.subtle.importKey("raw", bytes(key), kind, false, ["sign"]);
    return new Uint8Array(await crypto.subtle.sign("HMAC", await signer, joined(parts)));
  };

  // Sends something that only hostmux can answer.
  const challenged = async (address, request) => {
    if (isOver) throw new Stranger();
    if (!crypto.subtle) throw new Unable();
    const challenge = hex(random(32));
    const headers = { ...request.headers, "Hostmux-Challenge": challenge };
    return { challenge, answer: await fetch(address, { ...request, headers }) };
  };

  // Gives an answer only if it is hostmux's, and to this very question.
  const believed = async ({ challenge, answer }) => {
    const body = new Uint8Array(await answer.arrayBuffer());
    const proof = await sign(bytes(`answer\n${challenge}\n${answer.status}\n`), body);
    if (answer.headers.get("Hostmux-Proof") !== hex(proof)) throw new Stranger();
    const text = new TextDecoder().decode(body);
    return { status: answer.status, headers: answer.headers, url: answer.url, text: async () => text };
  };
  const ask = async (address, request) => believed(await challenged(address, request));

  const sealed = async (path, form) => {
    const once = random(16);
    const text = bytes(form);
    for (let at = 0; at * 32 < text.length; at += 1) {
      const stream = await sign(bytes("stream\n"), once, bytes(String(at)));
      const block = text.subarray(at * 32, at * 32 + 32);
      block.forEach((byte, i) => {
        block[i] = byte ^ stream[i];
      });
    }
    const tag = await sign(bytes(`form\n${path}\n`), once, text);
    return hex(joined([once, text, tag]));
  };

  // A page that keeps itself current asks often, so it does not wait for ever. An answer that
  // comes after the page went on to another screen has no place left to be shown.
  const look = (address, request) => {
    const { pathname, search } = new URL(address, location.href);
    const isPoll = byId("poll")?.getAttribute("hx-get") === pathname + search;
    return ask(address, isPoll ? { ...request, signal: AbortSignal.timeout(POLL_LIMIT) } : request);
  };

  // What htmx sends with. A form goes out only after hostmux has shown that it is there. If it
  // ends in between, whoever gets the form cannot read it.
  const send = async (address, request) => {
    if (request.method === "GET") return look(address, request);
    const form = request.body.toString();
    // hostmux would refuse it without reading who asks, and so without a proof.
    if (bytes(form).length > LONGEST_FORM) throw new TooLong();
    await ask("/alive", { method: "GET", signal: AbortSignal.timeout(10000) });
    const path = new URL(address, location.href).pathname;
    const body = new URLSearchParams({ sealed: await sealed(path, form) });
    return ask(address, { ...request, body });
  };

  const lost = (error) => {
    if (error instanceof TooLong) return void say("trouble", TOO_LONG);
    isOver ||= error instanceof Stranger;
    let text = LOST;
    if (isOver) text = STRANGER;
    else if (error instanceof Unable) text = UNABLE;
    else if (error instanceof Crowded) text = CROWDED;
    const keys = [...document.querySelectorAll("input[type=password]")].filter((it) => it.value);
    for (const field of keys) field.value = "";
    say("trouble", keys.length ? text + CLEARED : text);
    isLost = true;
    isOld(NOT_CURRENT);
    const run = byId("poll");
    clearTimeout(again);
    if (isOver) {
      run?.remove();
      listen("");
    }
    // The machine goes on whether or not a page sees it, so the page looks again. One that is told
    // of changes does so once it is told of one.
    else if (run && !isTold()) again = setTimeout(() => window.htmx.trigger(run, "again"), 3000);
  };

  // What the page is told
  //
  // A page on how the machine stands or was used listens to hostmux. Each event is signed for this
  // page and for its place in the stream. It says when the machine was looked at, and what the page
  // would be drawn from now. Only if that is something else is the page asked for again.

  const isTold = () => byId("page")?.dataset.seen !== undefined;

  // Neither clock is enough: one can stand still while the computer sleeps, and the other one can
  // be put back.
  const clocks = () => [performance.now(), Date.now()];
  const age = (then) => Math.max(...clocks().map((now, i) => now - then[i]));

  // Another script of the page can count on from an event, and stops once there is nothing.
  const pass = (event) => document.dispatchEvent(new CustomEvent("hostmux:told", { detail: event }));

  // What is shown of the machine is not called current any more.
  const isOld = (why) => {
    const asOf = byId("as-of");
    if (!asOf) return;
    const says = `This is how it was at ${asOf.dataset.at}. ${why}`;
    if (asOf.textContent !== says) asOf.textContent = says;
    byId("page").dataset.old = "";
    pass(null);
  };

  // The stream that the page listens to now, or tries to.
  let ear = null;

  const hears = (event) => {
    const page = byId("page");
    const wasOld = isLost || page.dataset.old !== undefined;
    if (isLost) say("trouble", "");
    isLost = false;
    if (event.seen === null) {
      ear.last = null;
      return void isOld(event.says);
    }
    ear.last = { ...event, heard: clocks() };
    // Until it is drawn again the page shows what was so before. It has a while for that.
    ear.due = event.seen === page.dataset.seen ? null : (ear.due ?? clocks());
    if (wasOld || event.seen !== page.dataset.seen) {
      return void window.htmx.trigger(byId("poll"), "again");
    }
    isCurrent(ear.last);
  };

  const isCurrent = (event) => {
    const asOf = byId("as-of");
    if (asOf) {
      asOf.dataset.at = event.at;
      asOf.textContent = event.says;
    }
    pass(event);
  };

  // A page that has just been drawn goes on from the last event, if that is of the same.
  const goesOn = () => {
    if (!ear) return;
    ear.due = null;
    const { last } = ear;
    if (!last || isLost || age(last.heard) > QUIET) return;
    if (last.seen === byId("page").dataset.seen) isCurrent(last);
  };

  // Listens until the stream ends, and gives whether hostmux wants to be asked for the next one.
  const hear = async (own) => {
    own.heard = clocks();
    own.last = null;
    own.stop = new AbortController();
    const asked = await challenged(`/live?of=${own.of}`, { signal: own.stop.signal });
    if (asked.answer.status !== 200) {
      const { status } = await believed(asked);
      throw status === 503 ? new Crowded() : new Error("no stream");
    }
    const reader = asked.answer.body.getReader();
    let rest = new Uint8Array();
    for (let number = 0; ; ) {
      const { value, done } = await reader.read();
      // Whoever has proven nothing yet is somebody else. After that it is a line that was cut off,
      // and the rest of it is not used.
      if (done && rest.length && !number) throw new Stranger();
      if (done) return false;
      rest = joined([rest, value]);
      for (let end = rest.indexOf(10); end >= 0; end = rest.indexOf(10)) {
        const [proof, event] = [rest.subarray(0, 64), rest.subarray(65, end)];
        rest = rest.subarray(end + 1);
        const ours = await sign(bytes(`event\n${asked.challenge}\n${number}\n`), event);
        const text = (some) => new TextDecoder().decode(some);
        if (text(proof) !== hex(ours)) throw new Stranger();
        number += 1;
        if (own !== ear) return false;
        // What waited while the computer slept is of then.
        if (age(own.heard) > POLL_LIMIT) throw new Late();
        own.heard = clocks();
        own.wait = FIRST_WAIT;
        const told = JSON.parse(text(event));
        hears(told);
        if (told.again) return true;
      }
      if (rest.length > LONGEST_EVENT) throw new Stranger();
    }
  };

  const goOn = async (own) => {
    try {
      while (own === ear) {
        if (!(await hear(own))) throw new Error("it ended");
      }
    } catch (error) {
      if (own !== ear) return;
      own.stop?.abort();
      if (error instanceof Late) {
        isOld(NOT_CURRENT);
        own.again = setTimeout(() => goOn(own), 0);
        return;
      }
      lost(error);
      if (isOver || error instanceof Unable) return;
      own.again = setTimeout(() => goOn(own), own.wait);
      own.wait = Math.min(own.wait * 2, LAST_WAIT);
    }
  };

  const listen = (of) => {
    if ((ear?.of ?? "") === of) return;
    clearTimeout(ear?.again);
    const before = ear;
    ear = of ? { of, wait: FIRST_WAIT, heard: clocks() } : null;
    before?.stop?.abort();
    if (ear) goOn(ear);
  };
  const listens = () => listen(isTold() && !isOver && window.htmx ? name() : "");

  // The page looks at the time each second. If it did not for this long, it slept itself. Then nothing
  // is wrong with hostmux, and the page only listens anew.
  const SLEPT = 20000;
  let beat = clocks();
  setInterval(() => {
    const hasSlept = age(beat) > SLEPT;
    beat = clocks();
    if (!ear) return;
    const isLate = age(ear.heard) > QUIET || (ear.due && age(ear.due) > QUIET);
    if (isLate && byId("page").dataset.old === undefined) isOld(NOT_CURRENT);
    if (age(ear.heard) > POLL_LIMIT) ear.stop?.abort(hasSlept ? new Late() : undefined);
  }, 1000);

  // What a redrawing changed is marked for a moment. A row is known by its table and its name, so
  // that a new one marks none of the others.
  const MARKED = 2500;
  const isRedrawn = (event) => isTold() && event.detail.ctx.sourceElement?.id === "poll";
  const figures = () => {
    const all = new Map();
    const add = (key, element) => {
      while (all.has(key)) key += "+";
      all.set(key, element);
    };
    for (const it of document.querySelectorAll("#page [data-figure]")) add(it.dataset.figure, it);
    for (const row of document.querySelectorAll("#page .grid tbody tr")) {
      const table = row.closest("table").caption?.textContent;
      const of = row.querySelector("th")?.firstChild?.textContent;
      for (const it of row.querySelectorAll("td")) add(`${table}|${of}|${it.cellIndex}`, it);
    }
    return all;
  };
  const figure = (it) => (it.querySelector(".word") ?? it).textContent;
  let before = null;
  document.addEventListener("htmx:before:swap", (event) => {
    if (!isRedrawn(event)) return void (before = null);
    before = new Map([...figures()].map(([key, it]) => [key, figure(it)]));
  });
  document.addEventListener("htmx:after:swap", () => {
    if (!before) return;
    for (const [key, it] of figures()) {
      if (before.get(key) === figure(it)) continue;
      it.classList.add("changed");
      setTimeout(() => it.classList.remove("changed"), MARKED);
    }
    before = null;
  });

  document.addEventListener("htmx:before:request", (event) => {
    event.detail.ctx.fetch = send;
  });

  // A file goes to the person's downloads only once it is known to be hostmux's. The browser would
  // fetch it without that.
  const keep = async (address) => {
    try {
      const answer = await ask(address, { method: "GET" });
      const kind = answer.headers.get("Content-Type");
      const named = /filename="([\w.-]+)"/.exec(answer.headers.get("Content-Disposition") ?? "");
      if (answer.status !== 200 || !named) return void say("trouble", NO_FILE);
      const link = document.createElement("a");
      link.href = URL.createObjectURL(new Blob([await answer.text()], { type: kind }));
      link.download = named[1];
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 60000);
    } catch (error) {
      lost(error);
    }
  };

  // Links go through htmx, and so through the check above. `guard.js` has the browser follow none.
  document.addEventListener("click", (event) => {
    const link = event.target.closest?.("a[href]");
    if (!link || !event.defaultPrevented) return;
    const address = link.pathname + link.search;
    if (link.hasAttribute("download")) return void keep(address);
    window.htmx.ajax("GET", address, { target: "#page", swap: "outerHTML" });
  });

  // What is seen and heard

  document.addEventListener("DOMContentLoaded", () => {
    screen = name();
    byId("problem")?.focus();
    listens();
  });

  document.addEventListener("htmx:before:request", (event) => {
    if (event.target instanceof HTMLFormElement) {
      say("working", "Working. If a marketplace is asked, this can take a minute.");
    }
  });

  document.addEventListener("htmx:finally:request", () => say("working", ""));

  // The new screen begins at its headline, and a form with something wrong at what is wrong. A
  // page that only counts on leaves the focus where it is.
  document.addEventListener("htmx:after:swap", (event) => {
    // What is said of something that the person did stays while the page keeps itself current.
    if (!isRedrawn(event)) say("trouble", "");
    const isNew = name() !== screen;
    screen = name();
    const target = byId("problem") ?? (isNew ? byId("headline") : null);
    if (target) {
      window.scrollTo(0, 0);
      target.focus({ preventScroll: true });
    }
    listens();
    goesOn();
  });

  // The browser ends the stream of a page that is left, and that is no trouble.
  window.addEventListener("pagehide", () => listen(""));
  window.addEventListener("pageshow", (event) => event.persisted && listens());

  document.addEventListener("htmx:error", (event) => lost(event.detail?.error));

  // For `guard.js`. Nothing of this script may come after it.
  document.documentElement.setAttribute("data-is-whole", "");
})();
