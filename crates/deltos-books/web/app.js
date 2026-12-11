// Books (docs/books.md): the box's e-books and audiobooks, read and heard
// in the browser. Nothing here builds HTML from data: every name goes in as
// text. A book's own pages are shown in a frame where nothing of the book
// runs (the frame has no allow-scripts, and the box sends them with a
// policy that has no script source).
"use strict";
(() => {
  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  };
  const enc = encodeURIComponent;
  let lib = { items: [], you: {}, folders_given: false };
  let show = "all";
  let open = null; // { item, parts, part, kind }
  const prefs = (() => { try { return JSON.parse(localStorage.getItem("books.prefs")) || {}; } catch (_) { return {}; } })();
  prefs.size = prefs.size || 100;
  const savePrefs = () => { try { localStorage.setItem("books.prefs", JSON.stringify(prefs)); } catch (_) { /* private mode */ } };

  const size = (b) => b >= 1 << 30 ? (b / (1 << 30)).toFixed(1) + " GB" : b >= 1 << 20 ? Math.round(b / (1 << 20)) + " MB" : Math.max(1, Math.round(b / 1024)) + " KB";
  const time = (s) => {
    s = Math.floor(s);
    const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), x = String(s % 60).padStart(2, "0");
    return h ? `${h}:${String(m).padStart(2, "0")}:${x}` : `${m}:${x}`;
  };
  const readUrl = (id, entry) => "read/" + enc(id) + "/" + entry.split("/").map(enc).join("/");
  const fileUrl = (id, track) => "file/" + enc(id) + (track ? "/" + enc(track) : "");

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
  }

  function placeText(i) {
    if (!i.place) return null;
    if (i.kind === "audio") return `track ${i.place.part + 1} of ${i.parts}, ${time(i.place.at)}`;
    return `part ${i.place.part + 1} of ${i.parts}`;
  }

  function row(i, withFolder) {
    const li = el("li");
    const b = el("button", "open");
    let cover;
    if (i.cover) {
      cover = el("img", "cover");
      cover.alt = "";
      cover.loading = "lazy";
      cover.src = readUrl(i.id, i.cover);
    } else {
      cover = el("span", "cover", i.kind === "audio" ? "♪" : i.kind === "pdf" ? "▤" : "❘❘");
      cover.setAttribute("aria-hidden", "true");
    }
    const txt = el("span");
    txt.style.minWidth = "0";
    txt.append(el("span", "t", i.title));
    const bits = [];
    if (i.author) bits.push(i.author);
    if (withFolder && i.folder) bits.push(i.folder);
    bits.push(i.kind === "audio" ? `audiobook, ${i.parts} track${i.parts === 1 ? "" : "s"}` : i.kind === "pdf" ? "PDF" : i.kind === "epub" ? "EPUB" : "");
    bits.push(size(i.bytes));
    const at = placeText(i);
    if (at) bits.push(at);
    if (i.problem) bits.push(i.problem);
    if (i.hidden) bits.push("hidden from everyone else");
    txt.append(el("span", "muted", bits.filter(Boolean).join(" · ")));
    b.append(cover, txt);
    if (i.problem || i.kind === "other") { b.disabled = true; li.classList.add("off"); }
    else if (i.kind === "pdf") b.addEventListener("click", () => window.open(fileUrl(i.id), "_blank", "noopener"));
    else b.addEventListener("click", () => { location.hash = (i.kind === "audio" ? "#/listen/" : "#/read/") + enc(i.id); });
    li.append(b);
    if (i.kind === "epub" && !i.problem) {
      const d = el("a", "btn", "Download");
      d.href = fileUrl(i.id);
      d.setAttribute("download", "");
      d.setAttribute("aria-label", "Download " + i.title + " for an e-reader");
      li.append(d);
    }
    if (lib.you.curate) {
      const h = el("button", "btn", i.hidden ? "Show" : "Hide");
      h.setAttribute("aria-label", (i.hidden ? "Show " : "Hide ") + i.title);
      h.addEventListener("click", async () => { await put("api/hidden", { id: i.id, hidden: !i.hidden }); await load(); drawShelf(); });
      li.append(h);
    }
    return li;
  }

  function drawShelf() {
    for (const t of document.querySelectorAll(".tabs button")) t.setAttribute("aria-selected", String(t.dataset.show === show));
    const q = $("find").value.trim().toLowerCase();
    const mine = lib.items.filter((i) => (show === "all" || (show === "audio") === (i.kind === "audio"))
      && (!q || [i.title, i.author, i.folder].filter(Boolean).join(" ").toLowerCase().includes(q)));
    const carry = mine.filter((i) => i.place);
    $("carry").hidden = !carry.length || !!q;
    $("carry-list").replaceChildren(...carry.map((i) => row(i, true)));
    const note = $("note");
    note.hidden = mine.length > 0;
    note.textContent = !lib.folders_given
      ? "No folders yet. An admin gives this app folders from a drive in Box settings, Add-ons."
      : q ? "Nothing matches." : show === "audio" ? "No audiobooks in the folders yet. An audiobook is a folder of sound files." : "No books in the folders yet.";
    const groups = new Map();
    for (const i of mine) {
      if (!groups.has(i.folder)) groups.set(i.folder, []);
      groups.get(i.folder).push(i);
    }
    const out = [];
    for (const [folder, items] of groups) {
      out.push(el("h2", null, folder || "Books"));
      const ul = el("ul", "rows");
      ul.append(...items.map((i) => row(i, false)));
      out.push(ul);
    }
    $("list").replaceChildren(...out);
  }

  function screen(which) {
    $("shelf-bar").hidden = which !== "shelf";
    $("shelf").hidden = which !== "shelf";
    $("reader").hidden = which !== "reader";
    $("listener").hidden = which !== "listener";
  }

  async function detail(id) {
    const r = await fetch("api/books/" + enc(id), { cache: "no-store" });
    if (!r.ok) throw new Error("book " + r.status);
    return r.json();
  }

  // ---- reading an EPUB, one part at a time --------------------------------

  let lastSent = 0, scrollTimer = 0;
  function frameDoc() {
    try { return $("r-frame").contentDocument; } catch (_) { return null; }
  }
  function fraction() {
    const d = frameDoc();
    const s = d && (d.scrollingElement || d.documentElement);
    if (!s) return 0;
    const room = s.scrollHeight - s.clientHeight;
    return room > 0 ? Math.min(1, Math.max(0, s.scrollTop / room)) : 0;
  }
  function savePlace(force) {
    if (!open || open.kind !== "epub") return;
    const now = Date.now();
    if (!force && now - lastSent < 3000) return;
    lastSent = now;
    const at = fraction();
    const finished = open.part === open.parts.length - 1 && at > 0.98;
    open.item.place = finished ? null : { part: open.part, at };
    put("api/place", { id: open.item.id, part: open.part, at, finished });
  }
  function styleFrame() {
    const d = frameDoc();
    if (!d || !d.documentElement) return;
    d.documentElement.style.fontSize = prefs.size + "%";
    let s = d.getElementById("deltos-books-theme");
    if (prefs.dark) {
      if (!s) {
        s = d.createElement("style");
        s.id = "deltos-books-theme";
        s.textContent = "html,body{background:#1C1B19!important;color:#EDE8DF!important}a{color:#F2A673!important}";
        (d.head || d.documentElement).append(s);
      }
    } else if (s) s.remove();
    $("r-theme").setAttribute("aria-pressed", String(!!prefs.dark));
  }
  function showPart(n, at) {
    if (!open) return;
    savePlace(true);
    open.part = Math.max(0, Math.min(open.parts.length - 1, n));
    open.restore = at || 0;
    $("r-frame").src = readUrl(open.item.id, open.parts[open.part].href);
    $("r-part").value = String(open.part);
    $("r-where").textContent = `Part ${open.part + 1} of ${open.parts.length}`;
    $("r-prev").disabled = open.part === 0;
    $("r-next").disabled = open.part === open.parts.length - 1;
  }
  $("r-frame").addEventListener("load", () => {
    if (!open) return;
    const d = frameDoc();
    // a link inside the book went to another of its parts
    if (d && d.location && d.location.pathname) {
      const path = decodeURIComponent(d.location.pathname);
      const at = open.parts.findIndex((p) => path.endsWith("/" + p.href));
      if (at >= 0 && at !== open.part) {
        open.part = at;
        $("r-part").value = String(at);
        $("r-where").textContent = `Part ${at + 1} of ${open.parts.length}`;
        $("r-prev").disabled = at === 0;
        $("r-next").disabled = at === open.parts.length - 1;
      }
    }
    styleFrame();
    const s = d && (d.scrollingElement || d.documentElement);
    const r = open.restore;
    if (s && r) {
      requestAnimationFrame(() => { s.scrollTop = r * (s.scrollHeight - s.clientHeight); });
    }
    open.restore = 0;
    if (d) d.addEventListener("scroll", () => { clearTimeout(scrollTimer); scrollTimer = setTimeout(() => savePlace(false), 800); });
    if (d) d.addEventListener("keydown", keys);
    lastSent = Date.now();
    put("api/place", { id: open.item.id, part: open.part, at: r, finished: false });
  });

  async function openEpub(id) {
    const d = await detail(id);
    open = { item: d.book, parts: d.parts, part: 0, kind: "epub", restore: 0 };
    $("r-title").textContent = d.book.title;
    document.title = d.book.title + " · Books";
    $("r-part").replaceChildren(...d.parts.map((p, n) => {
      const o = el("option", null, p.title || `Part ${n + 1}`);
      o.value = String(n);
      return o;
    }));
    screen("reader");
    const pl = d.place;
    showPart(pl ? pl.part : 0, pl ? pl.at : 0);
  }

  // ---- listening to an audiobook ------------------------------------------

  let audioSent = 0;
  function saveTrack(force, finished) {
    if (!open || open.kind !== "audio") return;
    const a = $("l-audio"), now = Date.now();
    if (!force && now - audioSent < 10000) return;
    audioSent = now;
    open.item.place = finished ? null : { part: open.part, at: a.currentTime };
    put("api/place", { id: open.item.id, part: open.part, at: a.currentTime || 0, finished: !!finished });
  }
  function playTrack(n, at, go) {
    if (!open) return;
    open.part = Math.max(0, Math.min(open.parts.length - 1, n));
    const a = $("l-audio");
    a.src = fileUrl(open.item.id, open.parts[open.part].file);
    if (at) a.addEventListener("loadedmetadata", () => { a.currentTime = at; }, { once: true });
    $("l-where").textContent = `Track ${open.part + 1} of ${open.parts.length}: ${open.parts[open.part].title}`;
    $("l-prev").disabled = open.part === 0;
    $("l-next").disabled = open.part === open.parts.length - 1;
    for (const [k, li] of [...$("l-tracks").children].entries()) li.classList.toggle("now", k === open.part);
    if (go) a.play().catch(() => {});
  }
  async function openAudio(id) {
    const d = await detail(id);
    open = { item: d.book, parts: d.parts, part: 0, kind: "audio" };
    $("l-title").textContent = d.book.title;
    document.title = d.book.title + " · Books";
    $("l-tracks").replaceChildren(...d.parts.map((p, n) => {
      const li = el("li");
      const b = el("button", "open");
      b.append(el("span", "t", p.title), el("span", "muted", size(p.bytes)));
      b.addEventListener("click", () => { saveTrack(true); playTrack(n, 0, true); });
      li.append(b);
      return li;
    }));
    screen("listener");
    const pl = d.place;
    playTrack(pl ? pl.part : 0, pl ? pl.at : 0, false);
  }
  const au = $("l-audio");
  au.addEventListener("timeupdate", () => saveTrack(false));
  au.addEventListener("pause", () => saveTrack(true));
  au.addEventListener("ended", () => {
    if (open && open.part < open.parts.length - 1) { playTrack(open.part + 1, 0, true); saveTrack(true); }
    else saveTrack(true, true);
  });
  au.addEventListener("error", () => { $("l-where").textContent = "This track would not play here."; });

  // ---- moving about -------------------------------------------------------

  function keys(e) {
    if (!open || open.kind !== "epub" || e.target.closest && e.target.closest("input,select")) return;
    if (e.key === "ArrowRight" && e.altKey) showPart(open.part + 1);
    if (e.key === "ArrowLeft" && e.altKey) showPart(open.part - 1);
  }
  async function route() {
    if (open) { savePlace(true); saveTrack(true); }
    au.pause();
    open = null;
    $("r-frame").removeAttribute("src");
    const h = location.hash;
    try {
      if (h.startsWith("#/read/")) return await openEpub(decodeURIComponent(h.slice(7)));
      if (h.startsWith("#/listen/")) return await openAudio(decodeURIComponent(h.slice(9)));
    } catch (_) {
      location.hash = "";
      return;
    }
    document.title = "Books";
    screen("shelf");
    await load().catch(() => {});
    drawShelf();
  }

  // ---- an e-reader app's key (docs/books.md §9): the box makes and keeps
  // keys itself, at /.deltos/keys on this host; this page only asks ----------

  const when = (ms) => ms ? new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" }) : "never";
  async function drawKeys() {
    const r = await fetch("/.deltos/keys", { cache: "no-store" });
    if (!r.ok) { $("ereader").hidden = true; $("keys").hidden = true; return; }
    const v = await r.json();
    $("feed").textContent = (v.paths && v.paths[0]) || "";
    $("keylist").replaceChildren(...v.keys.map((k) => {
      const li = el("li");
      const t = el("span", "grow");
      t.append(el("span", "t", k.label), el("span", "muted", `made ${when(k.created_at)} · last used ${when(k.last_used)}`));
      const end = el("button", "btn", "End");
      end.setAttribute("aria-label", "End the key " + k.label);
      end.addEventListener("click", async () => {
        await fetch("/.deltos/keys/" + encodeURIComponent(k.id), { method: "DELETE", headers: { "content-type": "application/json" } });
        $("newkey").hidden = true;
        drawKeys();
      });
      li.append(t, end);
      return li;
    }));
  }
  $("ereader").addEventListener("click", () => {
    const open = $("keys").hidden;
    $("keys").hidden = !open;
    $("ereader").setAttribute("aria-expanded", String(open));
    if (open) drawKeys().catch(() => {});
  });
  $("keyform").addEventListener("submit", async (e) => {
    e.preventDefault();
    const r = await fetch("/.deltos/keys", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ label: $("keylabel").value }) });
    const v = await r.json().catch(() => ({}));
    if (r.ok) {
      $("keytext").textContent = v.key;
      $("newkey").hidden = false;
      $("keylabel").value = "";
    } else {
      $("keytext").textContent = (v.error && v.error.detail) || "The key could not be made.";
      $("newkey").hidden = false;
    }
    drawKeys();
  });

  for (const t of document.querySelectorAll(".tabs button")) t.addEventListener("click", () => { show = t.dataset.show; drawShelf(); });
  $("find").addEventListener("input", drawShelf);
  $("r-back").addEventListener("click", () => { location.hash = ""; });
  $("l-back").addEventListener("click", () => { location.hash = ""; });
  $("r-prev").addEventListener("click", () => showPart(open.part - 1));
  $("r-next").addEventListener("click", () => showPart(open.part + 1));
  $("r-part").addEventListener("change", () => showPart(Number($("r-part").value)));
  $("r-smaller").addEventListener("click", () => { prefs.size = Math.max(70, prefs.size - 10); savePrefs(); styleFrame(); });
  $("r-bigger").addEventListener("click", () => { prefs.size = Math.min(200, prefs.size + 10); savePrefs(); styleFrame(); });
  $("r-theme").addEventListener("click", () => { prefs.dark = !prefs.dark; savePrefs(); styleFrame(); });
  $("l-prev").addEventListener("click", () => { saveTrack(true); playTrack(open.part - 1, 0, true); });
  $("l-next").addEventListener("click", () => { saveTrack(true); playTrack(open.part + 1, 0, true); });
  document.addEventListener("keydown", keys);
  window.addEventListener("hashchange", route);
  window.addEventListener("pagehide", () => { savePlace(true); saveTrack(true); });
  load().then(route).catch(() => {
    const n = $("note");
    n.hidden = false;
    n.textContent = "Could not reach the library. Try opening Books again from DeltOS.";
  });
})();
