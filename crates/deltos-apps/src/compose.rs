//! The Compose file a box accepts, and the systemd units it becomes
//! (`docs/addon-platform.md` §3, §4).
//!
//! An add-on bundle carries a `compose.yaml` (Track G §2: one authoring
//! format). A box reads it here, refuses everything outside a short list by
//! name, and writes one systemd unit per service that runs it with `podman
//! run`, sealed: its own user range, no capabilities, a read-only root,
//! files only in the add-on's own folder, a port on loopback only, and a
//! health check that gets a frozen container killed and started again.
//!
//! Nothing here touches the box: [`check`] reads text, [`unit`] writes text.

use std::collections::BTreeMap;

use serde_yaml::Value;

/// What a box makes of one service of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    /// The image's name in the bundle: `images/<image>.oci.tar`.
    pub image: String,
    pub entrypoint: Option<Vec<String>>,
    pub command: Option<Vec<String>>,
    pub working_dir: Option<String>,
    pub user: Option<String>,
    pub environment: BTreeMap<String, String>,
    /// The one container port published to the box's loopback, if any.
    pub port: Option<u16>,
    /// `(volume, path in the container, read only)`.
    pub volumes: Vec<(String, String, bool)>,
    pub tmpfs: Vec<String>,
    pub health: Health,
    pub depends_on: Vec<String>,
    pub mem_limit: Option<u64>,
    pub pids_limit: Option<u32>,
}

/// A service's health check, in seconds. The defaults are Compose's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Health {
    /// `CMD` with its arguments, or `CMD-SHELL` with one string.
    pub test: Vec<String>,
    pub interval: u64,
    pub timeout: u64,
    pub retries: u32,
    pub start_period: u64,
}

/// The whole file, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub services: Vec<Service>,
}

/// Keys of a service the box takes.
const ACCEPTED: &[&str] = &[
    "image",
    "command",
    "entrypoint",
    "working_dir",
    "user",
    "environment",
    "ports",
    "volumes",
    "tmpfs",
    "healthcheck",
    "depends_on",
    "mem_limit",
    "pids_limit",
];

/// Keys of a service refused with a reason a person can act on.
const REFUSED: &[(&str, &str)] = &[
    ("build", "a box builds nothing; put the built image in the bundle"),
    ("privileged", "an add-on never gets the box's full powers"),
    ("cap_add", "add-ons get no Linux capabilities"),
    ("devices", "devices are declared in the manifest, not the Compose file"),
    ("network_mode", "each add-on has its own network, chosen by the box"),
    ("networks", "each add-on has its own network, chosen by the box"),
    ("pid", "an add-on never shares the box's processes"),
    ("ipc", "an add-on never shares the box's memory"),
    ("userns_mode", "the box chooses the user range"),
    ("security_opt", "the box chooses the security settings"),
    ("sysctls", "an add-on does not change the kernel's settings"),
    ("extra_hosts", "names are the box's to give"),
    ("dns", "names are the box's to give"),
    ("secrets", "an add-on reads no file of the box's"),
    ("configs", "an add-on reads no file of the box's"),
    ("restart", "the box's supervisor restarts services"),
    ("container_name", "the box names containers"),
    ("hostname", "the box names containers"),
    ("expose", "only the published port is reachable, and only through the box"),
];

fn name_ok(s: &str, max: usize) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= max
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// The one volume the box fills itself: the drive folders the admin gave the
/// add-on, read-only, appearing and going as drives come and go
/// (`docs/media-hub.md` §4). Only an add-on whose manifest asks for
/// `removable_storage` may name it.
pub const DRIVES_VOLUME: &str = "drives";

impl Plan {
    /// Whether any service mounts the drive folders.
    pub fn uses_drives(&self) -> bool {
        self.services.iter().any(|s| s.volumes.iter().any(|(v, _, _)| v == DRIVES_VOLUME))
    }
}

fn volume_name_ok(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty() && b.len() <= 64 && b[0].is_ascii_alphanumeric() && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'_')
}

fn text(v: &Value, what: &str) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        _ => Err(format!("{what} must be text")),
    }
}

fn list(v: &Value, what: &str) -> Result<Vec<String>, String> {
    match v {
        Value::Sequence(xs) => xs.iter().map(|x| text(x, what)).collect(),
        Value::String(_) => Err(format!("{what} must be written as a list, so the box runs exactly what it says")),
        _ => Err(format!("{what} must be a list")),
    }
}

/// Compose's durations: `30s`, `1m30s`, `2m`, `1h`, `500ms` (rounded up).
pub fn duration(s: &str) -> Result<u64, String> {
    let bad = || format!("{s:?} is not a duration like 30s or 1m30s");
    let (mut total_ms, mut num) = (0u64, String::new());
    let mut chars = s.trim().chars().peekable();
    if chars.peek().is_none() {
        return Err(bad());
    }
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let n: u64 = num.parse().map_err(|_| bad())?;
        num.clear();
        let unit_ms = match c {
            'h' => 3_600_000,
            'm' if chars.peek() == Some(&'s') => {
                chars.next();
                1
            }
            'm' => 60_000,
            's' => 1000,
            _ => return Err(bad()),
        };
        total_ms = total_ms.checked_add(n.checked_mul(unit_ms).ok_or_else(bad)?).ok_or_else(bad)?;
    }
    if !num.is_empty() {
        return Err(bad());
    }
    Ok(total_ms.div_ceil(1000))
}

/// `256m`, `1g`, `512k`, `1048576`, `1.5g`: bytes.
pub fn size(s: &str) -> Result<u64, String> {
    let t = s.trim().to_ascii_lowercase();
    let t = t.strip_suffix('b').unwrap_or(&t);
    let (num, mult) = match t.chars().last() {
        Some('k') => (&t[..t.len() - 1], 1u64 << 10),
        Some('m') => (&t[..t.len() - 1], 1 << 20),
        Some('g') => (&t[..t.len() - 1], 1 << 30),
        _ => (t, 1),
    };
    let v: f64 = num.parse().map_err(|_| format!("{s:?} is not a size like 256m"))?;
    if !(v.is_finite() && v > 0.0) {
        return Err(format!("{s:?} is not a size like 256m"));
    }
    Ok((v * mult as f64).ceil() as u64)
}

/// Read and check a Compose file. `images` are the image names the bundle
/// carries (`images/<name>.oci.tar`).
pub fn check(yaml: &str, images: &[String]) -> Result<Plan, String> {
    let doc: Value = serde_yaml::from_str(yaml).map_err(|e| format!("the Compose file cannot be read: {e}"))?;
    let Value::Mapping(top) = doc else { return Err("the Compose file must be a mapping".into()) };
    let mut services_v = None;
    let mut declared_volumes: Vec<String> = Vec::new();
    for (k, v) in &top {
        let k = text(k, "a key")?;
        match k.as_str() {
            "services" => services_v = Some(v),
            "name" | "version" => {}
            "volumes" => {
                let Value::Mapping(m) = v else { return Err("volumes must be a mapping of names".into()) };
                for (n, body) in m {
                    let n = text(n, "a volume's name")?;
                    if !matches!(body, Value::Null) && !matches!(body, Value::Mapping(b) if b.is_empty()) {
                        return Err(format!("volume {n} must be declared with nothing in it: the box decides where it lives"));
                    }
                    declared_volumes.push(n);
                }
            }
            "networks" | "secrets" | "configs" => {
                return Err(format!("{k} is not something a box accepts: each add-on has its own network and reads no file of the box's"))
            }
            other => return Err(format!("{other} is not something a box accepts in a Compose file")),
        }
    }
    let Some(Value::Mapping(services_m)) = services_v else { return Err("the Compose file has no services".into()) };
    if services_m.is_empty() {
        return Err("the Compose file has no services".into());
    }
    let mut services = Vec::new();
    for (name, body) in services_m {
        let name = text(name, "a service's name")?;
        if !name_ok(&name, 24) {
            return Err(format!("service {name:?}: a name is lowercase letters, digits and -, starting with a letter, at most 24"));
        }
        services.push(service(&name, body, images, &declared_volumes).map_err(|e| format!("service {name}: {e}"))?);
    }
    let names: Vec<_> = services.iter().map(|s| s.name.clone()).collect();
    for s in &services {
        for d in &s.depends_on {
            if !names.contains(d) {
                return Err(format!("service {}: depends on {d}, which the file does not have", s.name));
            }
        }
    }
    // no service may wait on itself, however far round
    for s in &services {
        let mut seen = vec![s.name.clone()];
        let mut todo = s.depends_on.clone();
        while let Some(d) = todo.pop() {
            if d == s.name {
                return Err(format!("service {}: depends on itself", s.name));
            }
            if !seen.contains(&d) {
                seen.push(d.clone());
                todo.extend(services.iter().find(|x| x.name == d).map(|x| x.depends_on.clone()).unwrap_or_default());
            }
        }
    }
    Ok(Plan { services })
}

fn service(name: &str, body: &Value, images: &[String], declared: &[String]) -> Result<Service, String> {
    let Value::Mapping(m) = body else { return Err("must be a mapping".into()) };
    let mut get: BTreeMap<String, &Value> = BTreeMap::new();
    for (k, v) in m {
        let k = text(k, "a key")?;
        if let Some((_, why)) = REFUSED.iter().find(|(r, _)| *r == k) {
            return Err(format!("{k} is refused: {why}"));
        }
        if !ACCEPTED.contains(&k.as_str()) {
            return Err(format!("{k} is not something a box accepts"));
        }
        get.insert(k, v);
    }
    let image = text(get.get("image").ok_or("has no image")?, "image")?;
    if !images.contains(&image) {
        return Err(format!("image {image} is not in the bundle (images/{image}.oci.tar); a box never downloads one"));
    }
    let environment = match get.get("environment") {
        None => BTreeMap::new(),
        Some(Value::Mapping(e)) => e
            .iter()
            .map(|(k, v)| Ok((text(k, "a variable's name")?, if matches!(v, Value::Null) { String::new() } else { text(v, "a variable's value")? })))
            .collect::<Result<_, String>>()?,
        Some(v @ Value::Sequence(_)) => list(v, "environment")?
            .into_iter()
            .map(|kv| kv.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())).ok_or(format!("{kv:?} is not NAME=value")))
            .collect::<Result<_, String>>()?,
        Some(_) => return Err("environment must be a mapping or a list".into()),
    };
    for k in environment.keys() {
        if k.is_empty() || !k.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') || k.starts_with("DELTOS_") {
            return Err(format!("{k:?} is not a variable an add-on may set"));
        }
    }
    let port = match get.get("ports") {
        None => None,
        Some(v) => {
            let Value::Sequence(ps) = v else { return Err("ports must be a list".into()) };
            if ps.len() > 1 {
                return Err("publishes more than one port; the box reaches each service at one".into());
            }
            match ps.first() {
                None => None,
                Some(Value::Mapping(pm)) => {
                    for (k, _) in pm {
                        let k = text(k, "a key")?;
                        if k != "target" {
                            return Err(format!("ports: {k} is the box's to choose; give the container's port as target"));
                        }
                    }
                    Some(port_number(&text(pm.get("target").ok_or("ports: no target")?, "target")?)?)
                }
                Some(p) => {
                    let t = text(p, "a port")?;
                    if t.contains(':') {
                        return Err(format!("ports: {t:?} names a host side; give the container's port only, the box chooses the rest"));
                    }
                    Some(port_number(t.trim_end_matches("/tcp"))?)
                }
            }
        }
    };
    let mut volumes = Vec::new();
    if let Some(v) = get.get("volumes") {
        for spec in list(v, "volumes")? {
            let parts: Vec<&str> = spec.split(':').collect();
            let (src, dst, ro) = match parts.as_slice() {
                [s, d] => (*s, *d, false),
                [s, d, "ro"] => (*s, *d, true),
                [s, d, "rw"] => (*s, *d, false),
                _ => return Err(format!("volumes: {spec:?} is not volume:/path[:ro]")),
            };
            if src.starts_with('/') || src.starts_with('.') || src.starts_with('~') {
                return Err(format!("volumes: {src} is a folder on the box; an add-on keeps files only in its own named volumes"));
            }
            if !volume_name_ok(src) || !declared.iter().any(|d| d == src) {
                return Err(format!("volumes: {src} is not a volume the file declares"));
            }
            if !dst.starts_with('/') || dst.contains("..") || dst.contains(',') {
                return Err(format!("volumes: {dst} is not a path in the container"));
            }
            volumes.push((src.to_string(), dst.to_string(), ro));
        }
    }
    let tmpfs = match get.get("tmpfs") {
        None => Vec::new(),
        Some(Value::String(s)) => vec![s.clone()],
        Some(v) => list(v, "tmpfs")?,
    };
    for t in &tmpfs {
        if !t.starts_with('/') || t.contains("..") || t.contains(',') || t.contains(':') {
            return Err(format!("tmpfs: {t} is not a plain path in the container"));
        }
    }
    let health = health(get.get("healthcheck").ok_or("has no healthcheck; nothing runs on a box unwatched")?)?;
    let depends_on = match get.get("depends_on") {
        None => Vec::new(),
        Some(Value::Mapping(dm)) => dm.keys().map(|k| text(k, "a service")).collect::<Result<_, _>>()?,
        Some(v) => list(v, "depends_on")?,
    };
    let mem_limit = get.get("mem_limit").map(|v| text(v, "mem_limit").and_then(|t| size(&t))).transpose()?;
    let pids_limit = match get.get("pids_limit") {
        None => None,
        Some(Value::Number(n)) => Some(n.as_u64().filter(|n| *n > 0 && *n <= u32::MAX as u64).ok_or("pids_limit must be a positive number")? as u32),
        Some(_) => return Err("pids_limit must be a number".into()),
    };
    Ok(Service {
        name: name.into(),
        image,
        entrypoint: get.get("entrypoint").map(|v| list(v, "entrypoint")).transpose()?,
        command: get.get("command").map(|v| list(v, "command")).transpose()?,
        working_dir: get.get("working_dir").map(|v| text(v, "working_dir")).transpose()?,
        user: get.get("user").map(|v| text(v, "user")).transpose()?,
        environment,
        port,
        volumes,
        tmpfs,
        health,
        depends_on,
        mem_limit,
        pids_limit,
    })
}

fn port_number(t: &str) -> Result<u16, String> {
    t.parse::<u16>().ok().filter(|p| *p > 0).ok_or(format!("{t:?} is not a port"))
}

fn health(v: &Value) -> Result<Health, String> {
    let Value::Mapping(m) = v else { return Err("healthcheck must be a mapping".into()) };
    let mut h = Health { test: Vec::new(), interval: 30, timeout: 30, retries: 3, start_period: 0 };
    for (k, val) in m {
        let k = text(k, "a key")?;
        match k.as_str() {
            "test" => {
                h.test = match val {
                    Value::String(s) => vec!["CMD-SHELL".into(), s.clone()],
                    v => list(v, "healthcheck test")?,
                };
                match h.test.first().map(String::as_str) {
                    Some("CMD") if h.test.len() > 1 => {}
                    Some("CMD-SHELL") if h.test.len() == 2 => {}
                    _ => return Err("healthcheck test must be [\"CMD\", ...] or [\"CMD-SHELL\", \"...\"]".into()),
                }
            }
            "interval" => h.interval = duration(&text(val, "interval")?)?.max(1),
            "timeout" => h.timeout = duration(&text(val, "timeout")?)?.max(1),
            "start_period" => h.start_period = duration(&text(val, "start_period")?)?,
            "retries" => h.retries = val.as_u64().filter(|r| *r >= 1 && *r <= 100).ok_or("retries must be 1 to 100")? as u32,
            "disable" => return Err("healthcheck cannot be disabled: nothing runs on a box unwatched".into()),
            other => return Err(format!("healthcheck: {other} is not something a box accepts")),
        }
    }
    if h.test.is_empty() {
        return Err("healthcheck has no test".into());
    }
    Ok(h)
}

/// What the box decides for one service's unit.
#[derive(Debug, Clone)]
pub struct UnitContext<'a> {
    pub id: &'a str,
    pub version: &'a str,
    /// `/usr/bin/podman`.
    pub podman: &'a str,
    /// The add-on's own folder: `/var/lib/deltos/apps/<id>`.
    pub data_dir: &'a str,
    /// The loopback port this service's published port is reached at.
    pub host_port: Option<u16>,
    /// The box's memory guard for the add-on (§7), if it can say one.
    pub memory_bytes: Option<u64>,
    /// The add-on's address, given to it as `DELTOS_HOST`.
    pub host: Option<&'a str>,
}

/// Most processes in one container unless the file asks for fewer (§7).
pub const PIDS_LIMIT: u32 = 256;

/// The unit's name for a service.
pub fn unit_name(id: &str, service: &str) -> String {
    format!("deltos-addon-{id}-{service}.service")
}
/// The container's name.
pub fn container_name(id: &str, service: &str) -> String {
    format!("deltos-{id}-{service}")
}
/// The add-on's network.
pub fn network_name(id: &str) -> String {
    format!("deltos-{id}")
}
/// The image's tag on the box.
pub fn image_tag(id: &str, image: &str, version: &str) -> String {
    format!("localhost/deltos/{id}/{image}:{version}")
}

/// One argument quoted for a systemd `ExecStart=` line.
fn q(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '%' => o.push_str("%%"),
            '$' => o.push_str("$$"),
            '\n' => o.push_str("\\n"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// The systemd unit that runs one service (`docs/addon-platform.md` §3).
pub fn unit(s: &Service, cx: &UnitContext) -> String {
    let name = container_name(cx.id, &s.name);
    let mut a: Vec<String> = vec![
        cx.podman.into(),
        "run".into(),
        "--cidfile=%t/%n.ctr-id".into(),
        "--cgroups=no-conmon".into(),
        "--rm".into(),
        "-d".into(),
        "--replace".into(),
        // a small init as process 1 (catatonit, Podman's own): it passes
        // SIGTERM on and reaps, so a server that ignores signals as process
        // 1 still stops at once rather than after the 10 s kill
        "--init".into(),
        "--sdnotify=healthy".into(),
        format!("--name={name}"),
        "--userns=auto".into(),
        "--cap-drop=all".into(),
        "--security-opt=no-new-privileges".into(),
        "--read-only".into(),
        "--read-only-tmpfs".into(),
        format!("--network={}", network_name(cx.id)),
        format!("--network-alias={}", s.name),
        "--pull=never".into(),
        "--log-driver=journald".into(),
        format!("--pids-limit={}", s.pids_limit.map_or(PIDS_LIMIT, |p| p.min(PIDS_LIMIT))),
    ];
    let mem = match (s.mem_limit, cx.memory_bytes) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    if let Some(m) = mem {
        a.push(format!("--memory={m}"));
    }
    if let (Some(hp), Some(cp)) = (cx.host_port, s.port) {
        a.push(format!("--publish=127.0.0.1:{hp}:{cp}/tcp"));
    }
    for (vol, path, ro) in &s.volumes {
        if vol == DRIVES_VOLUME {
            // read-only whatever the file says, never chowned (they are the
            // admin's files), and rslave so a folder bound in after the
            // container started appears in it, and goes when ejected
            a.push(format!("--volume={}/{DRIVES_VOLUME}:{path}:ro,rslave", cx.data_dir));
            continue;
        }
        // U: owned by the container's own user range, which --userns=auto
        // picks, so the add-on can write its own files and nobody else's
        a.push(format!("--volume={}/data/{vol}:{path}:{}U", cx.data_dir, if *ro { "ro," } else { "" }));
    }
    for t in &s.tmpfs {
        a.push(format!("--tmpfs={t}"));
    }
    if let Some(h) = cx.host {
        a.push(format!("--env=DELTOS_HOST={h}"));
    }
    for (k, v) in &s.environment {
        a.push(format!("--env={k}={v}"));
    }
    if let Some(w) = &s.working_dir {
        a.push(format!("--workdir={w}"));
    }
    if let Some(u) = &s.user {
        a.push(format!("--user={u}"));
    }
    let test = match s.health.test[0].as_str() {
        "CMD-SHELL" => s.health.test[1].clone(),
        // podman takes a JSON array for an exec-form check
        _ => serde_json::to_string(&s.health.test[1..]).unwrap_or_default(),
    };
    a.push(format!("--health-cmd={test}"));
    a.push(format!("--health-interval={}s", s.health.interval));
    a.push(format!("--health-timeout={}s", s.health.timeout));
    a.push(format!("--health-retries={}", s.health.retries));
    a.push(format!("--health-start-period={}s", s.health.start_period));
    a.push("--health-on-failure=kill".into());
    if let Some(ep) = &s.entrypoint {
        a.push(format!("--entrypoint={}", serde_json::to_string(ep).unwrap_or_default()));
    }
    a.push(image_tag(cx.id, &s.image, cx.version));
    a.extend(s.command.clone().unwrap_or_default());

    // waiting for the first healthy check: its start period, every retry,
    // and two minutes for an emulated or slow board to start the container
    let start_timeout = s.health.start_period + (s.health.interval + s.health.timeout) * (s.health.retries as u64 + 1) + 120;
    let deps: Vec<String> = s.depends_on.iter().map(|d| unit_name(cx.id, d)).collect();
    let after = std::iter::once("network-online.target".to_string())
        .chain(std::iter::once("deltos-addons-firewall.service".to_string()))
        .chain(deps.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    let requires = std::iter::once("deltos-addons-firewall.service".to_string()).chain(deps).collect::<Vec<_>>().join(" ");
    let exec = a.iter().map(|x| if x.starts_with("--cidfile=") { x.clone() } else { q(x) }).collect::<Vec<_>>().join(" ");
    format!(
        "# Written by deltos-shelld for add-on {id} {version} (docs/addon-platform.md). Do not edit:\n\
         # it is written again whenever the add-on is installed, updated or rolled back.\n\
         [Unit]\n\
         Description=DeltOS add-on {id}: {svc}\n\
         Wants=network-online.target\n\
         After={after}\n\
         Requires={requires}\n\
         ConditionPathExists=/var/lib/deltos/identity/identity.sqlite\n\
         StartLimitIntervalSec=10min\n\
         StartLimitBurst=10\n\
         \n\
         [Service]\n\
         Type=notify\n\
         NotifyAccess=all\n\
         Environment=PODMAN_SYSTEMD_UNIT=%n\n\
         ExecStart={exec}\n\
         ExecStop={podman} stop --ignore -t 10 --cidfile=%t/%n.ctr-id\n\
         ExecStopPost={podman} rm -f --ignore -t 10 --cidfile=%t/%n.ctr-id\n\
         Restart=on-failure\n\
         RestartSec=2s\n\
         RestartSteps=5\n\
         RestartMaxDelaySec=60s\n\
         RestartPreventExitStatus=65\n\
         SuccessExitStatus=143\n\
         TimeoutStartSec={start_timeout}\n\
         TimeoutStopSec=70\n\
         \n\
         [Install]\n\
         WantedBy=deltos-box.target\n",
        id = cx.id,
        version = cx.version,
        svc = s.name,
        podman = cx.podman,
    )
}

/// The add-on firewall (`docs/addon-platform.md` §6): every add-on network
/// not allowed the internet is kept off it. `nets` are `(interface, allowed)`.
pub fn firewall(nets: &[(String, bool)]) -> String {
    let mut o = String::from(
        "# Written by deltos-shelld (docs/addon-platform.md §6). Do not edit.\n\
         table inet deltos_addons\n\
         delete table inet deltos_addons\n\
         table inet deltos_addons {\n\
         \tchain forward {\n\
         \t\ttype filter hook forward priority filter - 1; policy accept;\n",
    );
    for (iface, allowed) in nets {
        if !allowed {
            o.push_str(&format!("\t\tiifname \"{iface}\" drop\n"));
        }
    }
    o.push_str("\t}\n}\n");
    o
}

/// The bridge interface name of an add-on's network: at most 15 bytes, so
/// a short stable digest of the id rather than the id itself.
pub fn interface_name(id: &str) -> String {
    // FNV-1a, 32 bits: stable across builds and versions
    let mut h: u32 = 0x811c9dc5;
    for b in id.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    format!("dla{h:08x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
name: notes
volumes:
  notes-data:
services:
  web:
    image: notes-web
    command: ["/bin/busybox", "httpd", "-f", "-p", "8080", "-h", "/www"]
    ports: ["8080"]
    environment:
      LANG: C.UTF-8
    volumes: ["notes-data:/www"]
    healthcheck:
      test: ["CMD", "/bin/busybox", "wget", "-q", "-O", "/dev/null", "http://127.0.0.1:8080/"]
      interval: 10s
      timeout: 5s
      retries: 2
      start_period: 1m30s
  worker:
    image: notes-web
    command: ["/bin/busybox", "sleep", "infinity"]
    depends_on: [web]
    healthcheck:
      test: "true"
"#;

    fn imgs() -> Vec<String> {
        vec!["notes-web".into()]
    }

    #[test]
    fn a_good_file_becomes_a_plan() {
        let p = check(GOOD, &imgs()).unwrap();
        assert_eq!(p.services.len(), 2);
        let w = &p.services[0];
        assert_eq!((w.name.as_str(), w.port, w.health.start_period, w.health.interval), ("web", Some(8080), 90, 10));
        assert_eq!(w.volumes, vec![("notes-data".into(), "/www".into(), false)]);
        assert_eq!(p.services[1].health.test, vec!["CMD-SHELL".to_string(), "true".into()]);
        assert_eq!((p.services[1].health.interval, p.services[1].health.retries), (30, 3), "Compose's own defaults");
    }

    #[test]
    fn what_would_give_an_add_on_power_is_refused_by_name() {
        let with = |extra: &str| GOOD.replacen("    image: notes-web\n    command: [\"/bin/busybox\", \"httpd\"", &format!("    image: notes-web\n    {extra}\n    command: [\"/bin/busybox\", \"httpd\""), 1);
        for (extra, word) in [
            ("privileged: true", "privileged is refused"),
            ("cap_add: [NET_ADMIN]", "cap_add is refused"),
            ("network_mode: host", "network_mode is refused"),
            ("pid: host", "pid is refused"),
            ("build: .", "build is refused"),
            ("devices: [\"/dev/mem\"]", "devices is refused"),
            ("restart: always", "restart is refused"),
            ("something_new: 1", "not something a box accepts"),
        ] {
            let e = check(&with(extra), &imgs()).unwrap_err();
            assert!(e.contains(word), "{extra}: {e}");
        }
        let e = check(&GOOD.replace("notes-data:/www", "/etc:/www"), &imgs()).unwrap_err();
        assert!(e.contains("a folder on the box"), "{e}");
        let e = check(&GOOD.replace("ports: [\"8080\"]", "ports: [\"0.0.0.0:80:8080\"]"), &imgs()).unwrap_err();
        assert!(e.contains("host side"), "{e}");
        let e = check(GOOD, &["other".into()]).unwrap_err();
        assert!(e.contains("never downloads"), "{e}");
        let e = check(&GOOD.replace("    healthcheck:\n      test: \"true\"\n", ""), &imgs()).unwrap_err();
        assert!(e.contains("unwatched"), "{e}");
        let e = check(&GOOD.replace("command: [\"/bin/busybox\", \"sleep\", \"infinity\"]", "command: /bin/busybox sleep infinity"), &imgs()).unwrap_err();
        assert!(e.contains("as a list"), "{e}");
        let e = check(&GOOD.replace("depends_on: [web]", "depends_on: [worker]"), &imgs()).unwrap_err();
        assert!(e.contains("itself"), "{e}");
        let e = check(&format!("{GOOD}networks:\n  x: {{}}\n"), &imgs()).unwrap_err();
        assert!(e.contains("not something a box accepts"), "{e}");
        let e = check(&GOOD.replace("LANG: C.UTF-8", "DELTOS_HOST: evil"), &imgs()).unwrap_err();
        assert!(e.contains("not a variable"), "{e}");
    }

    #[test]
    fn the_unit_runs_it_sealed_watched_and_on_loopback() {
        let p = check(GOOD, &imgs()).unwrap();
        let cx = UnitContext {
            id: "notes",
            version: "0.1.0",
            podman: "/usr/bin/podman",
            data_dir: "/var/lib/deltos/apps/notes",
            host_port: Some(30000),
            memory_bytes: Some(64 << 20),
            host: Some("notes.deltos.lan"),
        };
        let u = unit(&p.services[0], &cx);
        for want in [
            "\"--userns=auto\"",
            "\"--init\"",
            "\"--cap-drop=all\"",
            "\"--read-only\"",
            "\"--security-opt=no-new-privileges\"",
            "\"--publish=127.0.0.1:30000:8080/tcp\"",
            "\"--volume=/var/lib/deltos/apps/notes/data/notes-data:/www:U\"",
            "\"--health-on-failure=kill\"",
            "\"--sdnotify=healthy\"",
            "\"--pull=never\"",
            "\"--memory=67108864\"",
            "\"--env=DELTOS_HOST=notes.deltos.lan\"",
            "\"localhost/deltos/notes/notes-web:0.1.0\"",
            "Type=notify",
            "RestartPreventExitStatus=65",
            "ConditionPathExists=/var/lib/deltos/identity/identity.sqlite",
            "WantedBy=deltos-box.target",
        ] {
            assert!(u.contains(want), "{want} missing:\n{u}");
        }
        assert!(u.contains(r#""--health-cmd=[\"/bin/busybox\",\"wget\""#), "{u}");
        let w = unit(&p.services[1], &cx);
        assert!(w.contains("After=network-online.target deltos-addons-firewall.service deltos-addon-notes-web.service"), "{w}");
        assert!(!w.contains("--publish"), "{w}");
        assert!(w.contains("\"--health-cmd=true\""), "{w}");
    }

    #[test]
    fn the_drive_folders_are_read_only_never_chowned_and_follow_mounts() {
        let y = GOOD.replace("volumes:\n", "volumes:\n  drives:\n");
        let y = y.replacen("notes-data:/www", "notes-data:/www\", \"drives:/media", 1);
        let p = check(&y, &imgs()).unwrap();
        assert!(p.uses_drives());
        assert!(!check(GOOD, &imgs()).unwrap().uses_drives());
        let cx = UnitContext {
            id: "notes",
            version: "0.1.0",
            podman: "/usr/bin/podman",
            data_dir: "/var/lib/deltos/apps/notes",
            host_port: None,
            memory_bytes: None,
            host: None,
        };
        let u = unit(&p.services[0], &cx);
        assert!(u.contains("\"--volume=/var/lib/deltos/apps/notes/drives:/media:ro,rslave\""), "{u}");
    }

    #[test]
    fn a_value_cannot_break_out_of_its_argument() {
        assert_eq!(q("a\"b$c%d\\e"), r#""a\"b$$c%%d\\e""#);
    }

    #[test]
    fn durations_and_sizes() {
        assert_eq!(duration("1m30s"), Ok(90));
        assert_eq!(duration("500ms"), Ok(1));
        assert_eq!(duration("2h"), Ok(7200));
        assert!(duration("ten").is_err() && duration("5").is_err());
        assert_eq!(size("256m"), Ok(256 << 20));
        assert_eq!(size("1g"), Ok(1 << 30));
        assert!(size("lots").is_err());
    }

    #[test]
    fn the_firewall_keeps_add_ons_off_the_internet_unless_allowed() {
        let f = firewall(&[(interface_name("notes"), false), (interface_name("mail"), true)]);
        assert!(f.contains(&format!("iifname \"{}\" drop", interface_name("notes"))), "{f}");
        assert!(!f.contains(&interface_name("mail")), "{f}");
        assert!(interface_name("a-very-long-add-on-name-of-32-ch").len() <= 15);
    }
}
