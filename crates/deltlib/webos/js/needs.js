// What needs the box's admin (docs/webos.md stage 31): one list, read the
// same way by Box settings' Overview ("Needs you") and by the mark in the
// top bar, so an admin working in any app learns of a stopped service, a
// damaged store, a wrong clock or a box never backed up.

// the box's clock is wrong: not kept by NTP, and either never set or more
// than a day from this device's (docs/shelld.md §3.4)
export const clockWrong = (c) => !c.ntp_synchronized && (!c.trusted || Math.abs(c.now_unix - Date.now() / 1000) > 86400);

// Each need is { key, args, section }: an `admin.needs.*` string, its
// values and the Box settings section that deals with it. `lastBackup` is
// the stamp's (box-backup §7a) or the action log's; `mayBackUp` whether
// the person holds backup.manage.
export function needsOf({ status = {}, services = {}, clock = null, lastBackup = null, mayBackUp = false }) {
  const out = [];
  const add = (key, section, args = {}) => out.push({ key, args, section });
  if (status.damaged_packs) add("admin.needs.damaged", "library", { n: status.damaged_packs });
  if (!lastBackup && mayBackUp) add("admin.needs.backup", "backups");
  if (clock && clockWrong(clock)) add("admin.needs.clock", "power");
  for (const d of [...(status.damaged_data || []), ...(services.damaged_data || [])]) add("admin.needs.data." + d, "backups");
  for (const sv of services.services || []) {
    if (sv.health === "failed") add("admin.needs.svcStopped", "services", { name: sv.title, why: "admin.svc.why." + (sv.stopped_because || "unknown") });
    else if (sv.health === "restarting" || sv.restarts) add("admin.needs.svcRestarts", "services", { name: sv.title, n: sv.restarts || 1 });
  }
  return out;
}
