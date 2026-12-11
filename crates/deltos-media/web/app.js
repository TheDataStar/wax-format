// Video and music (docs/media-hub.md): the box's videos and music, played
// in the browser's own player. Nothing here builds HTML from data: every
// name goes in as text.
"use strict";
(() => {
  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  };
  let lib = { items: [], you: {}, folders_given: false };
  let kind = "video";
  let playing = null; // { item, media, lastSent }

  const fileUrl = (id) => "file/" + id.split("/").map(encodeURIComponent).join("/");
  const vttOf = (id) => id.replace(/\.[^./]+$/, "") + ".vtt";
  const time = (s) => {
    s = Math.floor(s);
    const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), x = String(s % 60).padStart(2, "0");
    return h ? `${h}:${String(m).padStart(2, "0")}:${x}` : `${m}:${x}`;
  };
  const size = (b) => b >= 1 << 30 ? (b / (1 << 30)).toFixed(1) + " GB" : b >= 1 << 20 ? Math.round(b / (1 << 20)) + " MB" : Math.max(1, Math.round(b / 1024)) + " KB";

  async function put(path, body) {
    try {
      await fetch(path, { method: "PUT", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    } catch (_) { /* the place is kept next time */ }
  }

  async function load() {
    const r = await fetch("api/library", { cache: "no-store" });
    if (!r.ok) throw new Error("library " + r.status);
    lib = await r.json();
    $("who").textContent = lib.you.name ? lib.you.name + (lib.you.curate ? " · curator" : "") : "";
    draw();
  }

  function row(item, withFolder) {
    const li = el("li");
    const b = el("button", "play");
    const icon = el("span", "kind", item.kind === "video" ? "▶" : "♪");
    icon.setAttribute("aria-hidden", "true");
    const txt = el("span");
    txt.append(el("span", "t", item.title));
    const bits = [];
    if (withFolder && item.folder) bits.push(item.folder);
    bits.push(size(item.bytes));
    if (item.captions) bits.push("captions");
    if (item.place) bits.push("stopped at " + time(item.place));
    if (!item.mime) bits.push("not playable in a browser: make it MP4 or WebM with the converter first");
    if (item.hidden) bits.push("hidden from everyone else");
    txt.append(el("span", "muted", bits.join(" · ")));
    b.append(icon, txt);
    if (item.mime) b.addEventListener("click", () => play(item));
    else { b.disabled = true; li.classList.add("off"); }
    li.append(b);
    if (lib.you.curate) {
      const h = el("button", "btn", item.hidden ? "Show" : "Hide");
      h.setAttribute("aria-label", (item.hidden ? "Show " : "Hide ") + item.title);
      h.addEventListener("click", async () => { await put("api/hidden", { id: item.id, hidden: !item.hidden }); load(); });
      li.append(h);
    }
    return li;
  }

  function draw() {
    for (const t of document.querySelectorAll(".tabs button")) t.setAttribute("aria-selected", String(t.dataset.kind === kind));
    const q = $("find").value.trim().toLowerCase();
    const mine = lib.items.filter((i) => i.kind === kind && (!q || (i.title + " " + i.folder).toLowerCase().includes(q)));
    const carry = mine.filter((i) => i.place && i.mime);
    $("carry").hidden = !carry.length || !!q;
    $("carry-list").replaceChildren(...carry.map((i) => row(i, true)));
    const note = $("note");
    note.hidden = mine.length > 0;
    note.textContent = !lib.folders_given
      ? "No folders yet. An admin gives this app folders from a drive in Box settings, Add-ons."
      : q ? "Nothing matches." : kind === "video" ? "No videos in the folders yet." : "No music in the folders yet.";
    const groups = new Map();
    for (const i of mine) {
      if (!groups.has(i.folder)) groups.set(i.folder, []);
      groups.get(i.folder).push(i);
    }
    const out = [];
    for (const [folder, items] of groups) {
      out.push(el("h2", null, folder || (kind === "video" ? "Videos" : "Music")));
      const ul = el("ul", "rows");
      ul.append(...items.map((i) => row(i, false)));
      out.push(ul);
    }
    $("list").replaceChildren(...out);
  }

  function savePlace(force, finished) {
    if (!playing) return;
    const m = playing.media, now = Date.now();
    if (!force && now - playing.lastSent < 10000) return;
    playing.lastSent = now;
    const done = finished || (m.duration && m.duration - m.currentTime < 10);
    playing.item.place = done ? null : m.currentTime;
    put("api/place", { id: playing.item.id, seconds: m.currentTime, finished: !!done });
  }

  function play(item) {
    stop();
    const m = document.createElement(item.kind === "video" ? "video" : "audio");
    m.controls = true;
    m.preload = "metadata";
    m.src = fileUrl(item.id);
    if (item.captions) {
      const t = document.createElement("track");
      t.kind = "captions";
      t.label = "Captions";
      t.src = fileUrl(vttOf(item.id));
      m.append(t);
    }
    if (item.place) m.addEventListener("loadedmetadata", () => { m.currentTime = item.place; }, { once: true });
    m.addEventListener("timeupdate", () => savePlace(false, false));
    m.addEventListener("pause", () => savePlace(true, false));
    m.addEventListener("ended", () => savePlace(true, true));
    m.addEventListener("error", () => {
      $("now-folder").textContent = "This file would not play here. It may need converting with the converter.";
    });
    playing = { item, media: m, lastSent: Date.now() };
    $("stage").replaceChildren(m);
    $("now-title").textContent = item.title;
    $("now-folder").textContent = item.folder;
    $("player").hidden = false;
    m.play().catch(() => {});
    $("player").scrollIntoView({ block: "start" });
  }

  function stop() {
    if (!playing) return;
    savePlace(true, false);
    playing.media.pause();
    playing.media.removeAttribute("src");
    playing = null;
    $("stage").replaceChildren();
    $("player").hidden = true;
    draw();
  }

  for (const t of document.querySelectorAll(".tabs button")) t.addEventListener("click", () => { kind = t.dataset.kind; draw(); });
  $("find").addEventListener("input", draw);
  $("close").addEventListener("click", stop);
  window.addEventListener("pagehide", () => savePlace(true, false));
  load().catch(() => {
    const n = $("note");
    n.hidden = false;
    n.textContent = "Could not reach the library. Try opening Video and music again from DeltOS.";
  });
})();
