use super::*;
use serde::de::DeserializeOwned;
use std::{
    collections::BTreeSet,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SpecError {
    #[error("{0}: {1}")]
    Io(String, #[source] std::io::Error),
    #[error("{0}: {1}")]
    Invalid(String, String),
    #[error("requirements: unsupported capability {0}")]
    Unsupported(String),
}
type Result<T> = std::result::Result<T, SpecError>;
fn invalid(path: &str, msg: impl ToString) -> SpecError {
    SpecError::Invalid(path.into(), msg.to_string())
}

fn schema(raw: &str) -> Result<jsonschema::Validator> {
    let value: Value = serde_json::from_str(raw).map_err(|e| invalid("schema", e))?;
    jsonschema::draft202012::new(&value).map_err(|e| invalid("schema", e))
}
fn read(
    path: &Path,
    validator: &jsonschema::Validator,
    hashes: &mut BTreeMap<String, String>,
    name: &str,
) -> Result<Value> {
    const LIMIT: u64 = 131072;
    let io = |e| SpecError::Io(path.display().to_string(), e);
    if !path.is_file() {
        return Err(invalid(name, "expected a regular file"));
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(io)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() > LIMIT as usize {
        return Err(invalid(name, "file larger than 128 KiB"));
    }
    hashes.insert(name.into(), crate::sha256(&bytes));
    let options = serde_saphyr::options! {
        strict_booleans:true,leading_zero_numbers_as_strings:true,no_schema:true,
        merge_keys:serde_saphyr::MergeKeyPolicy::Error,reject_unsupported_tags:true,
        budget:serde_saphyr::budget!{max_documents:1,max_depth:24,max_aliases:0,max_anchors:0,max_nodes:16000,max_events:32000},
    };
    let v: Value = serde_saphyr::from_str_with_options(
        std::str::from_utf8(&bytes).map_err(|e| invalid(name, e))?,
        options,
    )
    .map_err(|e| invalid(name, e))?;
    if let Err(e) = validator.validate(&v) {
        return Err(invalid(&format!("{name}{}", e.instance_path()), e));
    }
    Ok(v)
}
fn typed<T: DeserializeOwned>(path: &str, v: Value) -> Result<T> {
    serde_path_to_error::deserialize(v).map_err(|e| invalid(path, e))
}

fn payment<'a>(world: &'a World, links: &Links) -> Option<&'a Resource> {
    match world.resources.get(&links.payment_resource) {
        Some(Resource::TcpFaultProxy { upstream }) => world.resources.get(upstream),
        other => other,
    }
}

pub fn load(path: impl AsRef<Path>) -> Result<Package> {
    let path = path
        .as_ref()
        .canonicalize()
        .map_err(|e| SpecError::Io(path.as_ref().display().to_string(), e))?;
    let root = path
        .parent()
        .ok_or_else(|| invalid("world", "missing parent"))?;
    let mut hashes = BTreeMap::new();
    let world_schema = schema(include_str!("../../../schemas/world.schema.json"))?;
    let scenario_schema = schema(include_str!("../../../schemas/scenario.schema.json"))?;
    let world: World = typed("world", read(&path, &world_schema, &mut hashes, "world")?)?;
    // A proxy forwards to one HTTP sandbox, so the graph stays acyclic with depth two.
    for (id, resource) in &world.resources {
        if let Resource::TcpFaultProxy { upstream } = resource
            && !matches!(
                world.resources.get(upstream),
                Some(Resource::HttpPaymentSandbox { .. })
            )
        {
            return Err(invalid(
                &format!("resources.{id}.config.upstream"),
                "expected http-payment-sandbox",
            ));
        }
    }
    ports(&world)?;
    for (actor, kind) in &world.actors {
        if world.resources.contains_key(&ResourceId(actor.0.clone())) {
            return Err(invalid("actors", "actor/resource ID collision"));
        }
        let p = format!("actors.{actor}.config");
        let links = match kind {
            Actor::SyntheticCashier(links) => links,
            Actor::AndroidApp(a) => {
                let plain = |s: &str| token(s) && !s.starts_with('-');
                if !(plain(&a.avd) && plain(&a.package) && boot(a.boot_timeout_ms)) {
                    return Err(invalid(&p, "invalid avd, package or boot_timeout_ms"));
                }
                hashes.insert(
                    a.apk.clone(),
                    app_hash(&package_file(root, &a.apk, ".apk")?)?,
                );
                continue;
            }
            Actor::IosApp(a) => {
                if !(token(&a.device_type)
                    && a.runtime.as_deref().is_none_or(token)
                    && token(&a.bundle_id)
                    && !a.bundle_id.starts_with('-')
                    && !a.device_type.starts_with('-')
                    && boot(a.boot_timeout_ms))
                {
                    return Err(invalid(
                        &p,
                        "invalid device_type, runtime, bundle_id or boot_timeout_ms",
                    ));
                }
                hashes.insert(
                    a.app.clone(),
                    app_hash(&package_file(root, &a.app, ".app")?)?,
                );
                continue;
            }
        };
        if !payment(&world, links).is_some_and(Resource::is_payment) {
            return Err(invalid(
                &format!("actors.{actor}.config.payment_resource"),
                "expected a payment sandbox or a proxy to one",
            ));
        }
        if !world
            .resources
            .get(&links.printer_resource)
            .is_some_and(Resource::is_printer)
        {
            return Err(invalid(
                &format!("actors.{actor}.config.printer_resource"),
                "expected synthetic-printer or escpos-tcp-printer",
            ));
        }
    }
    for cap in &world.requirements {
        if !CAPABILITIES.contains(&cap.as_str()) {
            return Err(SpecError::Unsupported(cap.clone()));
        }
    }
    let (headers, header_secrets) = headers(&world, |k| std::env::var(k).ok())?;
    let mut scenarios = BTreeMap::new();
    for name in &world.scenarios {
        let file = package_file(root, name, ".yaml")?;
        let raw = read(&file, &scenario_schema, &mut hashes, name)?;
        let mut case = parse_scenario(name, raw, &world)?;
        case.secrets.extend(header_secrets.iter().cloned());
        longest_first(&mut case.secrets);
        if scenarios.insert(case.id.clone(), case).is_some() {
            return Err(invalid(name, "duplicate scenario ID"));
        }
    }
    Ok(Package {
        world,
        scenarios,
        hashes,
        headers,
        root: root.to_owned(),
    })
}
/// The app reaches the backend through a proxy, and assertions read it directly.
/// Proxies never chain, so they cannot loop.
fn ports(world: &World) -> Result<()> {
    let mut listening = BTreeSet::new();
    for (id, resource) in &world.resources {
        if let Resource::HttpFaultProxy { listen, .. } = resource
            && !listening.insert(*listen)
        {
            return Err(invalid(
                &format!("resources.{id}.config.listen"),
                "another proxy listens on this port",
            ));
        }
    }
    for (id, resource) in &world.resources {
        let (key, port) = match resource {
            Resource::HttpFaultProxy { upstream_port, .. } => ("upstream_port", upstream_port),
            Resource::HttpJson(backend) => ("port", &backend.port),
            _ => continue,
        };
        if listening.contains(port) {
            return Err(invalid(
                &format!("resources.{id}.config.{key}"),
                "this is a proxy's port; use the backend's own",
            ));
        }
    }
    Ok(())
}
fn boot(ms: u64) -> bool {
    (10_000..=600_000).contains(&ms)
}
/// A request to match: an HTTP method and a path without its query.
fn target(method: &str, path: &str) -> bool {
    ["GET", "POST", "PUT", "PATCH", "DELETE"].contains(&method)
        && path.starts_with('/')
        && path.len() <= 1024
        && path
            .bytes()
            .all(|c| c.is_ascii_graphic() && !b"?#".contains(&c))
}
/// A relative path inside the package, with no hidden or symlinked component.
fn package_file(root: &Path, name: &str, ext: &str) -> Result<PathBuf> {
    if name.split('/').any(|p| {
        p.is_empty()
            || p.starts_with('.')
            || !p
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    }) || !name.ends_with(ext)
    {
        return Err(invalid(name, format!("unsafe path {name}")));
    }
    let mut file = root.to_owned();
    for component in name.split('/') {
        file.push(component);
        if file.is_symlink() {
            return Err(invalid(name, "symlinks are disabled"));
        }
    }
    let file = file
        .canonicalize()
        .map_err(|e| SpecError::Io(name.into(), e))?;
    if !file.starts_with(root) {
        return Err(invalid(name, "outside package"));
    }
    Ok(file)
}
/// SHA-256 of an APK, or of a bundle's sorted `path NUL digest` lines.
/// Bundles may hold only directories and regular files.
fn app_hash(path: &Path) -> Result<String> {
    let io = |e| SpecError::Io(path.display().to_string(), e);
    if path.is_file() {
        return Ok(crate::sha256(&std::fs::read(path).map_err(io)?));
    }
    if !path.is_dir() {
        return Err(invalid(&path.display().to_string(), "app not found"));
    }
    let mut lines = Vec::new();
    let mut dirs = vec![path.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).map_err(io)? {
            let entry = entry.map_err(io)?;
            let kind = entry.file_type().map_err(io)?;
            let file = entry.path();
            if kind.is_dir() {
                dirs.push(file);
            } else if kind.is_file() {
                let rel = file.strip_prefix(path).expect("inside bundle");
                let digest = crate::sha256(&std::fs::read(&file).map_err(io)?);
                lines.push(format!("{}\0{digest}\n", rel.display()));
            } else {
                return Err(invalid(
                    &file.display().to_string(),
                    "bundles may not hold links",
                ));
            }
        }
    }
    lines.sort();
    Ok(crate::sha256(lines.concat().as_bytes()))
}

// Variable declarations are scalar. Follow whole-value aliases even in unused declarations.
// A secret's value is never read as a reference, even when it starts with `$`.
fn resolve(
    v: &mut Value,
    vars: &BTreeMap<String, Value>,
    secret: &BTreeSet<String>,
    path: &str,
) -> Result<()> {
    match v {
        Value::Object(map) => {
            for (k, item) in map {
                resolve(item, vars, secret, &format!("{path}.{k}"))?
            }
        }
        Value::Array(a) => {
            for (i, item) in a.iter_mut().enumerate() {
                resolve(item, vars, secret, &format!("{path}[{i}]"))?
            }
        }
        _ => {
            let mut seen = BTreeSet::new();
            while let Some(key) = v.as_str().and_then(|s| s.strip_prefix('$')) {
                let key = key.to_owned();
                if !seen.insert(key.clone()) {
                    return Err(invalid(path, "variable cycle"));
                }
                *v = vars
                    .get(&key)
                    .ok_or_else(|| invalid(path, format!("undefined variable ${key}")))?
                    .clone();
                if secret.contains(&key) {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Shorter secrets would mask ordinary text all over the evidence.
const MIN_SECRET: usize = 4;

/// Replaces each `{secret_env: NAME}` variable with that environment
/// variable's value and returns the values. The schema has checked the shape.
fn secrets(
    name: &str,
    vars: &mut BTreeMap<String, Value>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for (k, value) in vars.iter_mut() {
        let Some(var) = value.get("secret_env").and_then(Value::as_str) else {
            continue;
        };
        let path = format!("{name}.variables.{k}");
        let secret = secret(&path, var, &env)?;
        *value = Value::String(secret.clone());
        found.push(secret);
    }
    longest_first(&mut found);
    Ok(found)
}

fn longest_first(secrets: &mut Vec<String>) {
    secrets.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
    secrets.dedup();
}

/// The environment's value for a secret, if it is one the evidence can mask.
fn secret(path: &str, var: &str, env: impl Fn(&str) -> Option<String>) -> Result<String> {
    let secret =
        env(var).ok_or_else(|| invalid(path, format!("environment variable {var} is not set")))?;
    if secret.chars().any(char::is_control) {
        // A pasted trailing newline would be typed as Return and never masked.
        return Err(invalid(path, format!("{var} holds a control character")));
    }
    if secret.chars().count() < MIN_SECRET {
        return Err(invalid(
            path,
            format!("{var} is shorter than {MIN_SECRET} characters"),
        ));
    }
    Ok(secret)
}

type Headers = BTreeMap<ResourceId, Vec<(String, String)>>;
/// Each backend's request headers, and the secrets among them. The schema has
/// checked names, plain values and prefixes.
fn headers(world: &World, env: impl Fn(&str) -> Option<String>) -> Result<(Headers, Vec<String>)> {
    let (mut all, mut secrets) = (Headers::new(), vec![]);
    for (id, resource) in &world.resources {
        let Resource::HttpJson(backend) = resource else {
            continue;
        };
        let mut sent = vec![];
        for (name, header) in &backend.headers {
            let path = format!("resources.{id}.config.headers.{name}");
            // The client sets these; a second one could change what is asked.
            if ["host", "connection", "content-length", "transfer-encoding"]
                .contains(&name.to_ascii_lowercase().as_str())
            {
                return Err(invalid(&path, "this header is set by the client"));
            }
            let value = match header {
                Header::Plain(v) => v.clone(),
                Header::Secret { secret_env, prefix } => {
                    let value = secret(&path, secret_env, &env)?;
                    if !value.is_ascii() {
                        return Err(invalid(&path, format!("{secret_env} is not ASCII")));
                    }
                    secrets.push(value.clone());
                    format!("{prefix}{value}")
                }
            };
            sent.push((name.clone(), value));
        }
        all.insert(id.clone(), sent);
    }
    Ok((all, secrets))
}

fn parse_scenario(name: &str, mut v: Value, w: &World) -> Result<Scenario> {
    let mut vars: BTreeMap<String, Value> = if v.get("variables").is_some() {
        typed(name, v["variables"].take())?
    } else {
        BTreeMap::new()
    };
    let secret: BTreeSet<String> = (vars.iter())
        .filter(|(_, v)| v.get("secret_env").is_some())
        .map(|(k, _)| k.clone())
        .collect();
    let secrets = secrets(name, &mut vars, |k| std::env::var(k).ok())?;
    // An error may quote a value, so no secret reaches the CLI through one.
    let hide = |e: SpecError| match e {
        SpecError::Invalid(path, msg) => SpecError::Invalid(
            path,
            (secrets.iter()).fold(msg, |m, s| m.replace(s.as_str(), "[secret]")),
        ),
        e => e,
    };
    for (k, value) in vars.iter().filter(|(k, _)| !secret.contains(*k)) {
        resolve(
            &mut value.clone(),
            &vars,
            &secret,
            &format!("{name}.variables.{k}"),
        )
        .map_err(hide)?
    }
    let mut parser = Parser {
        vars,
        secret,
        w,
        ids: BTreeSet::new(),
        faults: BTreeSet::new(),
        active: None,
    };
    let steps = (parser.steps(&format!("{name}.steps"), v["steps"].take(), false)).map_err(hide)?;
    Ok(Scenario {
        id: typed(name, v["id"].take())?,
        steps,
        secrets,
    })
}

struct Parser<'a> {
    vars: BTreeMap<String, Value>,
    secret: BTreeSet<String>,
    w: &'a World,
    ids: BTreeSet<CommandId>,
    faults: BTreeSet<String>,
    active: Option<String>,
}

impl Parser<'_> {
    fn steps(&mut self, path: &str, v: Value, in_branch: bool) -> Result<Vec<Step>> {
        let mut steps = Vec::new();
        for (i, item) in typed::<Vec<Value>>(path, v)?.into_iter().enumerate() {
            let p = format!("{path}[{i}]");
            let Value::Object(mut map) = item else {
                return Err(invalid(&p, "step object required"));
            };
            let id: CommandId = typed(&p, map.remove("id").unwrap_or_default())?;
            if !self.ids.insert(id.clone()) {
                return Err(invalid(&p, "duplicate step id"));
            }
            if self.ids.len() > 256 {
                return Err(invalid(&p, "more than 256 steps"));
            }
            let primitive = match map.remove("parallel") {
                Some(_) if in_branch => return Err(invalid(&p, "parallel blocks cannot nest")),
                Some(block) => Primitive::Parallel(self.parallel(&format!("{p}.parallel"), block)?),
                None => {
                    let mut body = Value::Object(map);
                    resolve(&mut body, &self.vars, &self.secret, &p)?;
                    let primitive: Primitive = typed(&p, body)?;
                    self.check(&p, &primitive, in_branch)?;
                    primitive
                }
            };
            steps.push(Step { id, primitive });
        }
        Ok(steps)
    }

    // Branches parse in order and share the fault state, which is exact
    // because only one branch may touch faults.
    fn parallel(&mut self, p: &str, mut v: Value) -> Result<Parallel> {
        let on_failure = typed(p, v["on_failure"].take())?;
        let mut branches: Vec<Branch> = Vec::new();
        for (i, mut b) in typed::<Vec<Value>>(p, v["branches"].take())?
            .into_iter()
            .enumerate()
        {
            let bp = format!("{p}.branches[{i}]");
            let id: String = typed(&bp, b["id"].take())?;
            if branches.iter().any(|x| x.id == id) {
                return Err(invalid(&bp, "duplicate branch id"));
            }
            let steps = self.steps(&format!("{bp}.steps"), b["steps"].take(), true)?;
            branches.push(Branch { id, steps });
        }
        let faulted = branches.iter().filter(|b| {
            b.steps.iter().any(|s| {
                matches!(
                    s.primitive,
                    Primitive::InjectFault(_) | Primitive::Restore(_)
                )
            })
        });
        if faulted.count() > 1 {
            return Err(invalid(p, "only one branch may inject or restore faults"));
        }
        // A barrier waits for every branch that names it, and each of those
        // branches must first pass its earlier barriers. A cycle never releases,
        // and a branch that reaches a barrier twice waits on itself.
        let mut parties: BTreeMap<&str, usize> = BTreeMap::new();
        let mut before = BTreeSet::new();
        for b in &branches {
            let names: Vec<&str> = (b.steps.iter())
                .filter_map(|s| match &s.primitive {
                    Primitive::Barrier(x) => Some(x.name.as_str()),
                    _ => None,
                })
                .collect();
            for n in &names {
                *parties.entry(n).or_default() += 1;
            }
            before.extend(names.windows(2).map(|w| (w[0], w[1])));
        }
        if let Some(n) = parties.iter().find_map(|(n, c)| (*c < 2).then_some(n)) {
            return Err(invalid(
                p,
                format!("barrier {n} needs at least two branches"),
            ));
        }
        let mut waiting: BTreeSet<&str> = parties.into_keys().collect();
        while let Some(n) = waiting
            .iter()
            .copied()
            .find(|n| !before.iter().any(|(a, b)| b == n && waiting.contains(a)))
        {
            waiting.remove(n);
        }
        if !waiting.is_empty() {
            return Err(invalid(
                p,
                format!("barriers {waiting:?} wait on each other"),
            ));
        }
        Ok(Parallel {
            on_failure,
            branches,
        })
    }

    fn check(&mut self, p: &str, primitive: &Primitive, in_branch: bool) -> Result<()> {
        let w = self.w;
        let check = |ok: bool, msg: &str| if ok { Ok(()) } else { Err(invalid(p, msg)) };
        match primitive {
            Primitive::InjectFault(f) => {
                check(
                    token(&f.id) && self.faults.insert(f.id.clone()) && self.active.is_none(),
                    "invalid, duplicate or overlapping fault",
                )?;
                let effect = match w.resources.get(&f.resource) {
                    Some(Resource::TcpFaultProxy { .. } | Resource::HttpFaultProxy { .. }) => {
                        "drop_response"
                    }
                    Some(r) if r.is_payment() => "capture_then_drop_response",
                    _ => "",
                };
                check(
                    !effect.is_empty() && f.effect == effect && (1..=256).contains(&f.params.count),
                    "invalid fault resource, effect or count",
                )?;
                let http = matches!(
                    w.resources.get(&f.resource),
                    Some(Resource::HttpFaultProxy { .. })
                );
                check(
                    match (&f.params.method, &f.params.path) {
                        (Some(method), Some(path)) => http && target(method, path),
                        (None, None) => !http,
                        _ => false,
                    },
                    "http-fault-proxy needs params.method and params.path (no query); other faults take neither",
                )?;
                self.active = Some(f.id.clone());
            }
            Primitive::Restore(r) => check(
                self.active.take().as_ref() == Some(&r.fault),
                "restore.fault is not active",
            )?,
            Primitive::Action(a) => {
                let actor = w.actors.get(&a.actor);
                check(actor.is_some(), "action.actor is unknown")?;
                check(
                    (1..=60000).contains(&a.timeout_ms),
                    "action.timeout_ms must be 1..60000",
                )?;
                check(
                    !matches!(&a.expect_outcome,Expected::Many(list) if list.is_empty()),
                    "empty expect_outcome",
                )?;
                check(
                    actor.is_some_and(Actor::is_device) == a.operation.is_ui(),
                    "UI operations need an app actor and payment operations a cashier",
                )?;
                check(
                    a.operation != Operation::PressBack
                        || matches!(actor, Some(Actor::AndroidApp(_))),
                    "press_back needs an android-app actor; iOS has no system back button",
                )?;
                check(
                    // The schema already rejects an empty map.
                    a.permissions.as_ref().is_none_or(|p| {
                        a.operation == Operation::LaunchApp
                            && (!matches!(actor, Some(Actor::IosApp(_)))
                                || p.keys().all(|k| k.on_ios()))
                    }),
                    "permissions are for launch_app, and iOS cannot set camera or notifications",
                )?;
                check(
                    !a.expect_change || a.operation == Operation::Tap,
                    "expect_change is only for tap",
                )?;
                // Two 2 s change windows plus the reads around them.
                check(
                    !a.expect_change || a.timeout_ms >= 5000,
                    "expect_change needs timeout_ms of at least 5000",
                )?;
                if a.operation.is_ui() {
                    check(a.args.is_none(), "UI operations do not take args")?;
                    if matches!(a.operation, Operation::Swipe | Operation::ScrollTo) {
                        check(a.direction.is_some(), "action.direction is required")?;
                    } else {
                        check(
                            a.direction.is_none(),
                            "direction is only for swipe and scroll_to",
                        )?;
                    }
                    let selector = a.selector.as_ref().is_none_or(|s| {
                        match (s.id.as_deref(), s.text.as_deref()) {
                            (Some(id), None) => token(id),
                            (None, Some(text)) => selector_text(text),
                            _ => false,
                        }
                    });
                    let presence = match a.operation {
                        Operation::LaunchApp | Operation::PressBack => a.selector.is_none(),
                        Operation::Swipe => true,
                        _ => a.selector.is_some(),
                    };
                    check(
                        presence && selector,
                        "invalid selector for this UI operation",
                    )?;
                    check(
                        a.text.is_some() == (a.operation == Operation::TypeText)
                            && a.text.as_deref().is_none_or(ui_text),
                        "invalid text for this UI operation",
                    )?;
                    return Ok(());
                }
                check(
                    a.selector.is_none() && a.text.is_none() && a.direction.is_none(),
                    "selector, text and direction are for UI operations",
                )?;
                let Some(args) = &a.args else {
                    return Err(invalid(p, "action.args is required"));
                };
                check(token(&args.order_id), "invalid args.order_id")?;
                check(
                    (1..=i64::MAX / 256).contains(&args.amount_minor),
                    "invalid args.amount_minor",
                )?;
                check(
                    matches!(actor, Some(Actor::SyntheticCashier(links))
                        if payment(w, links).and_then(Resource::currency) == Some(&args.currency)),
                    "args.currency differs from sandbox",
                )?;
                check(
                    match a.operation {
                        Operation::SubmitPayment => {
                            args.idempotency_key.as_deref().is_some_and(token)
                        }
                        _ => args.idempotency_key.is_none(),
                    },
                    "invalid args.idempotency_key",
                )?;
            }
            Primitive::WaitFor(a) => {
                check(
                    token(&a.event)
                        && (1..=60000).contains(&a.timeout_ms)
                        && valid_filter(&a.filter),
                    "invalid wait_for event, timeout_ms or filter",
                )?;
            }
            Primitive::Assert(a) => {
                let ui = a.source.strip_prefix("ui:").map(|key| {
                    w.actors
                        .get(&ActorId(key.into()))
                        .is_some_and(Actor::is_device)
                        && a.query.as_deref() == Some("elements")
                });
                let source = match a.source.strip_prefix("resource:") {
                    _ if ui.is_some() => ui == Some(true),
                    Some(key) => {
                        match (w.resources.get(&ResourceId(key.into())), a.query.as_deref()) {
                            (Some(Resource::HttpJson(b)), Some(q)) => b.queries.contains_key(q),
                            (Some(r), Some("captures")) => r.is_payment(),
                            (Some(r), Some("receipts")) => r.is_printer(),
                            _ => false,
                        }
                    }
                    None => a.source == "journal" && a.query.is_none(),
                };
                check(
                    source && valid_filter(&a.filter),
                    "invalid assertion source, query or filter",
                )?;
                let backend = (a.source.strip_prefix("resource:"))
                    .and_then(|key| w.resources.get(&ResourceId(key.into())))
                    .is_some_and(|r| matches!(r, Resource::HttpJson(_)));
                check(
                    (a.timeout_ms).is_none_or(|ms| backend && (1..=60000).contains(&ms)),
                    "assert.timeout_ms is for http-json resources, 1..60000",
                )?;
                let field = a.field.as_deref().is_some_and(token);
                check(
                    match a.operator {
                        Operator::Equals => field && scalar(&a.expected),
                        Operator::CountEquals => a.field.is_none() && a.expected.is_u64(),
                        Operator::SumEquals => field && a.expected.is_i64(),
                    },
                    "invalid assertion field or expected value",
                )?;
            }
            Primitive::Barrier(b) => check(
                in_branch && token(&b.name) && (1..=60000).contains(&b.timeout_ms),
                "barrier needs a parallel branch, a token name and timeout_ms 1..60000",
            )?,
            Primitive::Parallel(_) => unreachable!("built by the loader, never deserialized"),
        }
        Ok(())
    }
}
/// Bounded identifier alphabet shared by scenario arguments and protocol requests.
pub fn token(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(&c))
}
/// Selector text is only compared with the UI tree, never passed to a tool,
/// so it may hold what system dialogs show, such as `Don’t Allow`.
fn selector_text(s: &str) -> bool {
    (1..=128).contains(&s.len()) && !s.chars().any(char::is_control)
}
/// Text a scenario may type.
/// Printable ASCII and `\n`, which types Return. The Android driver quotes
/// each line for the device shell. Android sends lines on their own, so no
/// line may start with a dash, which `input` or `idb` would read as an
/// option. `input text` reads `%s` as a space, so that pair is refused.
pub fn ui_text(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && !s.split('\n').any(|line| line.starts_with('-'))
        && !s.contains("%s")
        && s.bytes().all(|c| c == b'\n' || (b' '..=b'~').contains(&c))
}
fn scalar(v: &Value) -> bool {
    v.is_i64() || v.is_boolean() || v.as_str().is_some_and(|s| s.len() <= 128)
}
fn valid_filter(f: &Filter) -> bool {
    f.len() <= 16 && f.iter().all(|(k, v)| token(k) && scalar(v))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn secret_variables_take_their_environment_value() {
        let env = |k: &str| match k {
            "PW" => Some("hunter22".to_owned()),
            "TOKEN" => Some("tok-1234567".to_owned()),
            "SHORT" => Some("abc".to_owned()),
            _ => None,
        };
        let mut vars: BTreeMap<String, serde_json::Value> = [
            ("pw".to_owned(), json!({"secret_env": "PW"})),
            ("token".to_owned(), json!({"secret_env": "TOKEN"})),
            ("again".to_owned(), json!({"secret_env": "PW"})),
            ("plain".to_owned(), json!("Ada")),
        ]
        .into();
        let found = super::secrets("s", &mut vars, env).unwrap();
        // Longest first, so a secret inside another is masked after it.
        assert_eq!(found, ["tok-1234567", "hunter22"]);
        assert_eq!(vars["pw"], "hunter22");
        assert_eq!(vars["again"], "hunter22");
        assert_eq!(vars["plain"], "Ada");

        let mut missing = [("pw".to_owned(), json!({"secret_env": "NOPE"}))].into();
        let err = super::secrets("s", &mut missing, env)
            .unwrap_err()
            .to_string();
        assert!(err.contains("NOPE is not set"), "{err}");
        let mut short = [("pw".to_owned(), json!({"secret_env": "SHORT"}))].into();
        let err = super::secrets("s", &mut short, env)
            .unwrap_err()
            .to_string();
        assert!(err.contains("shorter than 4"), "{err}");
        let env = |_: &str| Some("hunter22\n".to_owned());
        let mut newline = [("pw".to_owned(), json!({"secret_env": "PW"}))].into();
        let err = super::secrets("s", &mut newline, env)
            .unwrap_err()
            .to_string();
        assert!(err.contains("control character"), "{err}");
    }

    #[test]
    fn a_secret_starting_with_a_dollar_is_a_value_not_a_reference() {
        let vars: BTreeMap<String, serde_json::Value> = [
            ("pw".to_owned(), json!("$plain")),
            ("plain".to_owned(), json!("Ada")),
            ("alias".to_owned(), json!("$pw")),
        ]
        .into();
        let secret = ["pw".to_owned()].into();
        for start in ["$pw", "$alias"] {
            let mut v = json!(start);
            super::resolve(&mut v, &vars, &secret, "s").unwrap();
            assert_eq!(v, "$plain", "{start}");
        }
        // A plain variable is still followed.
        let mut v = json!("$pw");
        super::resolve(&mut v, &vars, &Default::default(), "s").unwrap();
        assert_eq!(v, "Ada");
    }

    #[test]
    fn ui_text_allows_printable_ascii_and_newlines_but_no_dash_at_any_line_start() {
        let symbols = r#"Pa$$w0rd!#&'"\`;|<>(){}[]*?~^=+%"#;
        for ok in [
            "Ada",
            "first line\nsecond line",
            "a\n\nb",
            "a-b\nc-d",
            symbols,
        ] {
            assert!(super::ui_text(ok), "{ok:?}");
        }
        for bad in [
            "-a",
            "a\n-b",
            "a\tb",
            "a\rb",
            "a%sb",
            "café",
            "a\u{7f}",
            "",
            &"a".repeat(129),
        ] {
            assert!(!super::ui_text(bad), "{bad:?}");
        }
    }
}
