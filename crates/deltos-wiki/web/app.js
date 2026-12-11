// Wiki (docs/wiki.md). Every name and text goes into the page as text; the
// one exception is a page's layout, which the box made from Markdown with
// anything typed as HTML turned into text (src/render.rs).
"use strict";
(() => {
  const $ = (id) => document.getElementById(id);
  const main = $("main");
  const el = (tag, attrs, ...kids) => {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (v == null || v === false) continue;
      if (k === "class") e.className = v;
      else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
      else e.setAttribute(k, v === true ? "" : v);
    }
    for (const k of kids.flat()) if (k != null && k !== false) e.append(k instanceof Node ? k : document.createTextNode(String(k)));
    return e;
  };
  const when = (s) => new Date(s * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
  const enc = encodeURIComponent;
  let me = { name: "", edit: false, manage: false };

  async function api(method, path, body) {
    const r = await fetch("api/" + path, {
      method,
      headers: body ? { "content-type": "application/json" } : {},
      body: body ? JSON.stringify(body) : undefined,
      cache: "no-store",
    });
    let v = null;
    try { v = await r.json(); } catch (_) { /* no body */ }
    if (!r.ok) {
      const e = new Error((v && v.error && v.error.detail) || "The wiki did not answer (" + r.status + ")");
      e.status = r.status;
      e.body = v;
      throw e;
    }
    return v;
  }

  function show(title, ...kids) {
    document.title = title ? title + " · Wiki" : "Wiki";
    main.replaceChildren(...kids.flat().filter(Boolean));
    main.focus({ preventScroll: true });
    window.scrollTo(0, 0);
  }
  const failed = (e) => show("", el("p", { class: "note warn", role: "alert" }, e.message));
  const titleFromName = (n) => { const s = n.replace(/-\d+$/, "").replace(/-/g, " "); return s.charAt(0).toUpperCase() + s.slice(1); };

  async function viewPage(name) {
    let p;
    try { p = await api("GET", "pages/" + enc(name)); } catch (e) {
      if (e.status !== 404) return failed(e);
      return show("Not written yet",
        el("div", { class: "head" }, el("h2", null, titleFromName(name))),
        el("p", { class: "note" }, "This page is not written yet."),
        me.edit ? el("a", { class: "btn primary", href: "#/new/" + enc(name) }, "Write it") : null);
    }
    const canEdit = me.edit && (!p.locked || me.manage) && !p.removed;
    const body = el("div", { class: "page" });
    body.innerHTML = p.html; // laid out on the box, nothing typed runs
    const acts = el("div", { class: "acts" },
      canEdit ? el("a", { class: "btn primary", href: "#/edit/" + enc(p.name) }, "Edit") : null,
      el("a", { class: "btn", href: "#/history/" + enc(p.name) }, "History"),
      me.manage && !p.removed ? el("button", { class: "btn", onclick: async () => { try { await api("PUT", "pages/" + enc(p.name) + "/lock", { locked: !p.locked }); route(); } catch (e) { failed(e); } } }, p.locked ? "Unlock" : "Lock") : null,
      me.manage && !p.removed && p.name !== "home" ? el("button", { class: "btn danger", onclick: async () => { if (!confirmRemove(p.title)) return; try { await api("DELETE", "pages/" + enc(p.name)); location.hash = "#/all"; } catch (e) { failed(e); } } }, "Remove") : null,
      me.manage && p.removed ? el("button", { class: "btn", onclick: async () => { try { await api("POST", "pages/" + enc(p.name) + "/bring-back", {}); route(); } catch (e) { failed(e); } } }, "Bring back") : null);
    show(p.title,
      el("div", { class: "head" }, el("h2", null, p.title), acts),
      p.removed ? el("p", { class: "note warn" }, "This page was removed. Only teachers see it, and can bring it back.") : null,
      p.locked ? el("p", { class: "note" }, me.manage ? "Locked: only teachers can change it." : "Locked by a teacher, so it cannot be changed for now.") : null,
      body,
      el("p", { class: "meta muted" }, `Version ${p.rev}, changed ${when(p.updated_at)} by ${p.updated_by}`));
  }

  // a native confirm would block the page; the button asks twice instead
  let armed = null;
  function confirmRemove(title) {
    if (armed === title) { armed = null; return true; }
    armed = title;
    const n = el("p", { class: "note warn", role: "alert" }, `Press Remove again to remove "${title}". It stays in history and a teacher can bring it back.`);
    main.prepend(n);
    return false;
  }

  function editor({ heading, title, text, onSave, base }) {
    const t = el("input", { id: "f-title", value: title, maxlength: "120", required: true, autocomplete: "off" });
    const area = el("textarea", { id: "f-body", spellcheck: "true" });
    area.value = text;
    const note = el("input", { id: "f-note", maxlength: "200", placeholder: "What you changed (optional)", autocomplete: "off" });
    const preview = el("div", { class: "preview page", hidden: true });
    const tabWrite = el("button", { class: "btn", type: "button", role: "tab", "aria-selected": "true" }, "Write");
    const tabSee = el("button", { class: "btn", type: "button", role: "tab", "aria-selected": "false" }, "See it");
    const msg = el("div");
    tabWrite.addEventListener("click", () => { tabWrite.setAttribute("aria-selected", "true"); tabSee.setAttribute("aria-selected", "false"); preview.hidden = true; area.hidden = false; area.focus(); });
    tabSee.addEventListener("click", async () => {
      tabSee.setAttribute("aria-selected", "true"); tabWrite.setAttribute("aria-selected", "false");
      try { preview.innerHTML = (await api("POST", "preview", { body: area.value })).html; } catch (e) { preview.textContent = e.message; }
      preview.hidden = false; area.hidden = true;
    });
    const state = { base };
    const save = el("button", { class: "btn primary", type: "submit" }, "Save");
    const form = el("form", { class: "form", onsubmit: async (ev) => {
      ev.preventDefault();
      save.disabled = true;
      try { await onSave({ title: t.value, body: area.value, note: note.value, base_rev: state.base }); }
      catch (e) {
        if (e.status === 409 && e.body && e.body.page) {
          const theirs = e.body.page;
          state.base = theirs.rev;
          const other = el("textarea", { readonly: true, "aria-label": "Their version" });
          other.value = theirs.body;
          msg.replaceChildren(el("div", { class: "note warn", role: "alert" },
            el("p", null, `${theirs.updated_by} saved this page while you were writing. Their version is below; yours is still in the box above. Copy what you need from theirs into yours, then Save again.`),
            other));
        } else {
          msg.replaceChildren(el("p", { class: "note warn", role: "alert" }, e.message));
        }
      } finally { save.disabled = false; }
    } },
      el("label", null, "Title", t),
      el("div", { class: "tabs", role: "tablist" }, tabWrite, tabSee),
      el("label", null, el("span", { class: "sr" }, "Text"), area), preview,
      el("label", null, "Note", note),
      msg,
      el("div", { class: "acts" }, save, el("a", { class: "btn", href: "#/p/home", onclick: (ev) => { ev.preventDefault(); history.back(); } }, "Cancel")),
      el("p", { class: "muted" }, "# heading, **bold**, *slanted*, - list, [[Another page]], [words](https://…)"));
    show(heading, el("div", { class: "head" }, el("h2", null, heading)), form);
    t.value ? area.focus() : t.focus();
  }

  async function editPage(name) {
    let p;
    try { p = await api("GET", "pages/" + enc(name)); } catch (e) { return failed(e); }
    editor({ heading: "Edit " + p.title, title: p.title, text: p.body, base: p.rev, onSave: async (f) => {
      await api("PUT", "pages/" + enc(name), f);
      location.hash = "#/p/" + enc(name);
    } });
  }

  function newPage(name) {
    if (!me.edit) return failed(new Error("You may read this wiki, not write in it."));
    editor({ heading: "New page", title: name ? titleFromName(name) : "", text: "", base: 0, onSave: async (f) => {
      const r = await api("POST", "pages", { title: f.title, body: f.body, note: f.note });
      location.hash = "#/p/" + enc(r.name);
    } });
  }

  async function allPages() {
    let l;
    try { l = (await api("GET", "pages")).pages; } catch (e) { return failed(e); }
    show("All pages", el("div", { class: "head" }, el("h2", null, "All pages"), me.edit ? el("a", { class: "btn primary", href: "#/new" }, "New page") : null),
      el("ul", { class: "rows" }, l.map((p) => el("li", null,
        el("a", { href: "#/p/" + enc(p.name) }, p.title),
        el("span", { class: "muted" }, [p.locked ? "Locked" : null, `changed ${when(p.updated_at)} by ${p.updated_by}`].filter(Boolean).join(" · "))))));
  }

  async function history(name) {
    let p, v;
    try { p = await api("GET", "pages/" + enc(name)); v = (await api("GET", "pages/" + enc(name) + "/history")).versions; } catch (e) { return failed(e); }
    show("History of " + p.title, el("div", { class: "head" }, el("h2", null, "History of " + p.title), el("a", { class: "btn", href: "#/p/" + enc(name) }, "Back to the page")),
      el("ul", { class: "rows" }, v.map((x) => el("li", null,
        el("a", { href: `#/v/${enc(name)}/${x.rev}` }, `Version ${x.rev}` + (x.rev === p.rev ? " (now)" : "")),
        el("span", { class: "muted" }, [when(x.at), x.by, x.note].filter(Boolean).join(" · "))))));
  }

  async function version(name, rev) {
    let p, v;
    try { p = await api("GET", "pages/" + enc(name)); v = await api("GET", `pages/${enc(name)}/versions/${enc(rev)}`); } catch (e) { return failed(e); }
    const body = el("div", { class: "page" });
    body.innerHTML = v.html;
    const canPut = me.edit && (!p.locked || me.manage) && Number(rev) !== p.rev && !p.removed;
    show(`${v.title}, version ${rev}`,
      el("div", { class: "head" }, el("h2", null, v.title), el("div", { class: "acts" },
        canPut ? el("button", { class: "btn primary", onclick: async () => { try { await api("POST", `pages/${enc(name)}/restore`, { rev: Number(rev), base_rev: p.rev }); location.hash = "#/p/" + enc(name); } catch (e) { failed(e); } } }, "Put this version back") : null,
        el("a", { class: "btn", href: "#/history/" + enc(name) }, "History"))),
      el("p", { class: "note" }, `An earlier version (${rev} of ${p.rev}).`), body);
  }

  async function search(q) {
    $("q").value = q;
    let h;
    try { h = (await api("GET", "search?q=" + enc(q))).hits; } catch (e) { return failed(e); }
    show("Find " + q, el("div", { class: "head" }, el("h2", null, `Pages with "${q}"`)),
      h.length ? el("ul", { class: "rows" }, h.map((x) => el("li", null, el("a", { href: "#/p/" + enc(x.name) }, x.title), el("span", { class: "muted" }, x.snippet))))
        : el("p", { class: "note" }, "No page has those words."),
      me.edit ? el("p", null, el("a", { href: "#/new/" + enc(q.toLowerCase().replace(/\s+/g, "-")) }, `Write a page called "${q}"`)) : null);
  }

  function route() {
    armed = null;
    const parts = location.hash.replace(/^#\/?/, "").split("/").map(decodeURIComponent);
    const [what, a, b] = parts;
    if (what === "p" && a) return viewPage(a);
    if (what === "edit" && a) return editPage(a);
    if (what === "new") return newPage(a || "");
    if (what === "all") return allPages();
    if (what === "history" && a) return history(a);
    if (what === "v" && a && b) return version(a, b);
    if (what === "find") return search(parts.slice(1).join("/"));
    return viewPage("home");
  }

  $("find").addEventListener("submit", (ev) => { ev.preventDefault(); const q = $("q").value.trim(); if (q) location.hash = "#/find/" + enc(q); });
  window.addEventListener("hashchange", route);
  api("GET", "me").then((m) => {
    me = m;
    $("who").textContent = m.name ? m.name + (m.manage ? " · teacher" : "") : "";
    $("new-link").hidden = !m.edit;
    route();
  }).catch(failed);
})();
