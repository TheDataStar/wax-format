// Messages: a first page that lists your conversations (docs/messages.md).
// The full page (writing, groups, reports) is stage 51.
"use strict";
(async () => {
  const status = document.getElementById("status");
  const list = document.getElementById("list");
  try {
    const me = await (await fetch("api/me")).json();
    const all = (await (await fetch("api/conversations")).json()).conversations || [];
    status.textContent = all.length
      ? `${me.name}: ${me.unread} unread in ${all.length} conversation${all.length === 1 ? "" : "s"}.`
      : `${me.name}: no conversations yet.`;
    for (const c of all) {
      const li = document.createElement("li");
      const name = document.createElement("span");
      name.textContent = c.name;
      li.append(name);
      if (c.unread) {
        const n = document.createElement("span");
        n.className = "count";
        n.textContent = String(c.unread);
        li.append(n);
      }
      list.append(li);
    }
  } catch {
    status.textContent = "Messages could not be reached. Open it again from DeltOS.";
  }
})();
