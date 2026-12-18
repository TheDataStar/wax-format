// Email (docs/mail.md): a first page only, your Inbox; the full page is
// stage 53. Every word anyone wrote is put on the page as text.
"use strict";

const main = document.getElementById("main");

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

async function get(path) {
  const r = await fetch(path, { credentials: "same-origin" });
  const body = await r.json().catch(() => null);
  if (!r.ok) throw Object.assign(new Error((body && body.error && body.error.detail) || ("Email said " + r.status)), { status: r.status });
  return body;
}

(async () => {
  try {
    const me = await get("api/me");
    document.getElementById("who").textContent = me.name;
    const inbox = (await get("api/mail?folder=inbox")).letters;
    main.replaceChildren();
    main.append(el("h2", "", me.unread ? `Inbox, ${me.unread} unread` : "Inbox"));
    if (!inbox.length) { main.append(el("p", "muted", "No letters yet.")); return; }
    const ul = el("ul", "rows");
    for (const l of inbox) {
      const li = el("li", l.read ? "" : "unread");
      li.append(el("b", "", l.from_name), el("span", "grow", (l.subject || "(no subject)") + (l.snippet ? " — " + l.snippet : "")),
        el("small", "muted", new Date(l.at * 1000).toLocaleString()));
      ul.append(li);
    }
    main.append(ul);
  } catch (e) {
    main.replaceChildren(el("p", "note", e.status === 403 ? "You may not use Email. Ask your teacher or the hub's admin." : e.message));
  }
})();
