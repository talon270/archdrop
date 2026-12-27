/* ANDROP · draws the screen that src-tauri/src/main.rs sends. All decisions are made there.
 * · draw      one screen, whole, each time it changes
 * · rows      the list, with one honest word for each item
 * · the keys  Ctrl+O, Ctrl+V, Esc */
"use strict";
(() => {
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;
  const $ = (id) => document.getElementById(id);

  // A trusted code starts the send at once. Only a phone that asks anyway keeps us waiting this long.
  const ASKS_AFTER = 1200;
  const CLOSES_AFTER = 5000;
  // A question or a link can appear under the pointer in the middle of a click on something else.
  const READ_FIRST = 500;

  let screen = {};
  let timer = 0;
  let entered = 0;

  const size = (n) =>
    n < 1e6 ? `${Math.ceil(n / 1000)} KB` : n < 1e9 ? `${(n / 1e6).toFixed(1)} MB` : `${(n / 1e9).toFixed(2)} GB`;

  const TITLES = {
    empty: (s) => (s.visible_as ? "Send or receive" : "Send to a phone"),
    asking: (s) => `${s.phone} wants to send`,
    receiving: (s) => `Receiving from ${s.phone}`,
    arrived: (s) => `From ${s.phone}`,
    code: (s) => {
      const total = s.items.reduce((sum, item) => sum + item.size, 0);
      return `${s.items.length === 1 ? "1 item" : `${s.items.length} files`}, ${size(total)}`;
    },
    sending: (s) => `Sending to ${s.phone}`,
    done: (s) => `Sent to ${s.phone}`,
    stopped: (s) => (s.received ? (s.received.length ? "Not complete" : "Nothing arrived") : s.expired ? "The code has run out" : s.unconfirmed ? "Not confirmed" : s.sent > 0 ? "Not complete" : "Not sent"),
  };

  function rows(s) {
    let before = 0;
    const items = s.items.map((item, i) => {
      // Files go in this order, so the total tells how far each one is.
      const part = item.size ? Math.min(1, Math.max(0, (s.sent - before) / item.size)) : 0;
      before += item.size;
      const words = {
        sending: part > 0 ? `${Math.floor(part * 100)}%` : "waiting",
        done: "sent",
        arrived: "received",
        // This PC handed it over, but the phone never confirmed the transfer.
        stopped: s.received ? (s.received.includes(i) ? "received" : "not received") : s.unconfirmed || part === 1 ? "not confirmed" : "not sent",
      };
      const bad = s.at === "stopped" && !s.expired && !s.received?.includes(i);
      // A link that a phone offers has no size yet.
      return { name: item.name, size: item.size || s.at !== "asking" ? size(item.size) : "", word: words[s.at] ?? "", part, bad };
    });
    const skipped = s.skipped.map((why) => ({ name: why, size: "", word: "left out", part: 0, bad: true }));
    return [...skipped, ...items];
  }

  function row(data, li) {
    if (!li) {
      li = document.createElement("li");
      for (const part of ["name", "size", "word", "bar"]) {
        li.append(Object.assign(document.createElement("span"), { className: part }));
      }
    }
    const [name, bytes, word, bar] = li.children;
    name.textContent = data.name;
    bytes.textContent = data.size;
    word.textContent = data.word;
    li.classList.toggle("bad", data.bad);
    bar.hidden = screen.at !== "sending";
    bar.style.setProperty("--done", data.part);
    return li;
  }

  function draw(next) {
    const isNew = next.at !== screen.at || next.svg !== screen.svg || next.why !== screen.why;
    screen = next;
    const s = next;
    $("app").dataset.at = s.at;
    $("app").classList.toggle("incoming", !!s.received);
    if ($("title").textContent !== TITLES[s.at](s)) $("title").textContent = TITLES[s.at](s);
    $("problem").hidden = !s.problem;
    $("problem").textContent = s.problem ?? "";
    $("visible").hidden = s.at !== "empty" || !s.visible_as;
    $("pc").textContent = s.visible_as ?? "";

    const list = $("list");
    const data = rows(s);
    while (list.children.length > data.length) list.lastChild.remove();
    data.forEach((d, i) => {
      const li = row(d, list.children[i]);
      if (!li.parentNode) list.append(li);
    });

    $("bluetooth").hidden = !s.bluetooth;
    $("again").hidden = s.at !== "stopped" || s.bluetooth || !!s.received;
    $("more").hidden = s.at !== "done" && s.at !== "arrived" && !s.received;
    $("accept").hidden = $("decline").hidden = $("pin").hidden = s.at !== "asking";
    $("open").hidden = s.at !== "arrived" || (s.text && !s.link);
    $("open").textContent = s.link ? "Open link" : "Open folder";
    $("copy").hidden = s.at !== "arrived" || !s.text;
    $("copy").textContent = s.more ? "Copy all text" : "Copy";
    $("close").hidden = busy(s) || s.at === "asking";
    $("cancel").hidden = !busy(s);
    list.hidden = s.at === "arrived" && !!s.link;
    if (isNew) enter(s);
    if (s.at === "receiving") {
      const percent = s.total ? Math.floor((s.sent / s.total) * 100) : 0;
      $("text").textContent = s.total ? `${percent}%, ${size(s.sent)} of ${size(s.total)}` : "Connected.";
    }
    if (s.at === "sending" && !s.pin) {
      const percent = s.total ? Math.floor((s.sent / s.total) * 100) : 0;
      $("text").textContent = `${percent}%, ${size(s.sent)} of ${size(s.total)}`;
    }
  }

  const busy = (s) => s.at === "sending" || s.at === "receiving";

  /** What happens once, when a stage begins. */
  function enter(s) {
    entered = performance.now();
    clearInterval(timer);
    clearTimeout(timer);
    if (s.at === "code") {
      $("qr").src = `data:image/svg+xml,${encodeURIComponent(s.svg)}`;
      const end = performance.now() + s.seconds * 1000;
      const tick = () => {
        const left = Math.max(0, Math.round((end - performance.now()) / 1000));
        $("left").textContent = `${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`;
      };
      tick();
      timer = setInterval(tick, 1000);
    } else if (s.at === "sending") {
      $("text").textContent = "Connected.";
      timer = setTimeout(() => {
        if (screen.pin) $("text").textContent = `The phone asks first. Compare the PIN ${screen.pin}, then tap Accept.`;
      }, ASKS_AFTER);
    } else if (s.at === "done") {
      // Something that was left out is worth reading, so the window stays then.
      const stays = s.skipped.length > 0;
      $("text").textContent = stays ? "The phone has everything except the marked rows." : "The phone has everything. This window closes by itself.";
      if (!stays) timer = setTimeout(() => invoke("quit"), CLOSES_AFTER);
      $("more").focus();
    } else if (s.at === "asking") {
      $("pin").textContent = s.pin;
      $("text").textContent = "Accept only if the phone shows the same PIN.";
      // Enter and Space must not answer for a button that had the focus before.
      document.activeElement?.blur();
    } else if (s.at === "arrived") {
      $("text").textContent = s.link ?? (s.text ? "Copy it to use it." : "Everything is in Downloads.");
    } else if (s.at === "stopped") {
      $("text").textContent = s.why;
      $(s.bluetooth ? "bluetooth" : s.received ? "more" : "again").focus();
    }
  }

  const does = {
    change: () => invoke("pick"),
    more: () => invoke("clear"),
    cancel: () => invoke("clear"),
    close: () => invoke("quit"),
    choose: () => invoke("pick"),
    paste: () => invoke("paste"),
    again: () => invoke("again", { bluetooth: false }),
    accept: () => performance.now() - entered > READ_FIRST && invoke("answer", { yes: true }),
    decline: () => invoke("answer", { yes: false }),
    open: () => performance.now() - entered > READ_FIRST && invoke("open"),
    copy: () => invoke("copy"),
    bluetooth: () => invoke("again", { bluetooth: true }),
  };
  for (const [id, action] of Object.entries(does)) $(id).addEventListener("click", action);

  addEventListener("keydown", (e) => {
    if (e.key === "Escape" && screen.at === "asking") does.decline();
    else if (e.key === "Escape" && !busy(screen)) invoke("quit");
    if (!e.ctrlKey) return;
    const action = { v: does.paste, o: does.choose }[e.key.toLowerCase()];
    if (action) {
      e.preventDefault();
      action();
    }
  });

  listen("drag", (e) => document.body.classList.toggle("dragging", e.payload && !busy(screen) && screen.at !== "asking"));
  // Listen first, then ask: a screen that changes in between must not get lost.
  listen("screen", (e) => draw(e.payload)).then(() => invoke("screen")).then(draw);
})();
