// What htmx leaves to the page: where the focus goes, what a screen reader hears, what is said if
// hostmux does not answer, and that nobody else is taken for it. Without scripts everything works
// too, with whole pages.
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

  // The most bytes of a form that fit into a request once they are sealed.
  const LONGEST_FORM = 32716;

  // How long the status may take, in milliseconds. hostmux itself waits up to 40 seconds for a
  // coordinator that hangs, and then says so.
  const POLL_LIMIT = 45000;

  // Only here, and in no request: whoever has it can pass for hostmux.
  const meta = document.querySelector('meta[name="hostmux-key"]');
  const key = meta.content;
  meta.remove();
  let isOver = false;
  let screen = "";
  let again = 0;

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

  // Asks, and gives an answer only if it is hostmux's, and to this very question.
  const ask = async (address, request) => {
    if (isOver) throw new Stranger();
    if (!crypto.subtle) throw new Unable();
    const challenge = hex(random(32));
    const headers = { ...request.headers, "Hostmux-Challenge": challenge };
    const answer = await fetch(address, { ...request, headers });
    const body = new Uint8Array(await answer.arrayBuffer());
    const proof = await sign(bytes(`answer\n${challenge}\n${answer.status}\n`), body);
    if (answer.headers.get("Hostmux-Proof") !== hex(proof)) throw new Stranger();
    const text = new TextDecoder().decode(body);
    return { status: answer.status, headers: answer.headers, url: answer.url, text: async () => text };
  };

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
    const { pathname } = new URL(address, location.href);
    const isPoll = byId("poll")?.getAttribute("hx-get") === pathname;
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
    const keys = [...document.querySelectorAll("input[type=password]")].filter((it) => it.value);
    for (const field of keys) field.value = "";
    say("trouble", keys.length ? text + CLEARED : text);
    // What is shown of the machine is not called current any more.
    const asOf = byId("as-of");
    if (asOf) {
      asOf.textContent = `This is how it was at ${asOf.dataset.at}. It is not kept current now.`;
      byId("page").dataset.old = "";
    }
    const run = byId("poll");
    clearTimeout(again);
    if (isOver) run?.remove();
    // The machine goes on whether or not a page sees it, so the page looks again.
    else if (run) again = setTimeout(() => window.htmx.trigger(run, "again"), 3000);
  };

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

  document.addEventListener("htmx:error", (event) => lost(event.detail?.error));

  // For `guard.js`. Nothing of this script may come after it.
  document.documentElement.setAttribute("data-is-whole", "");
})();
