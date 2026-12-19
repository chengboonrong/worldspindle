use super::*;
use serde::de::DeserializeOwned;
use std::{collections::BTreeSet, fs::File, io::Read, path::Path};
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
    let (actor, cashier) = world
        .actors
        .first_key_value()
        .ok_or_else(|| invalid("actors", "missing actor"))?;
    let links = &cashier.config;
    if world.resources.contains_key(&ResourceId(actor.0.clone())) {
        return Err(invalid("actors", "actor/resource ID collision"));
    }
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
    let payment = match world.resources.get(&links.payment_resource) {
        Some(Resource::TcpFaultProxy { upstream }) => world.resources.get(upstream),
        other => other,
    };
    if !payment.is_some_and(Resource::is_payment) {
        return Err(invalid(
            "actors.config.payment_resource",
            "expected a payment sandbox or a proxy to one",
        ));
    }
    if !world
        .resources
        .get(&links.printer_resource)
        .is_some_and(Resource::is_printer)
    {
        return Err(invalid(
            "actors.config.printer_resource",
            "expected synthetic-printer or escpos-tcp-printer",
        ));
    }
    for cap in &world.requirements {
        if !CAPABILITIES.contains(&cap.as_str()) {
            return Err(SpecError::Unsupported(cap.clone()));
        }
    }
    let mut scenarios = BTreeMap::new();
    for name in &world.scenarios {
        if name.split('/').any(|p| {
            p.is_empty()
                || p.starts_with('.')
                || !p
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        }) || !name.ends_with(".yaml")
        {
            return Err(invalid("scenarios", format!("unsafe path {name}")));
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
            .map_err(|e| SpecError::Io(name.clone(), e))?;
        if !file.starts_with(root) {
            return Err(invalid(name, "outside package"));
        }
        let raw = read(&file, &scenario_schema, &mut hashes, name)?;
        let case = parse_scenario(name, raw, &world)?;
        if scenarios.insert(case.id.clone(), case).is_some() {
            return Err(invalid(name, "duplicate scenario ID"));
        }
    }
    Ok(Package {
        world,
        scenarios,
        hashes,
    })
}

// Variable declarations are scalar. Follow whole-value aliases even in unused declarations.
fn resolve(v: &mut Value, vars: &BTreeMap<String, Value>, path: &str) -> Result<()> {
    match v {
        Value::Object(map) => {
            for (k, item) in map {
                resolve(item, vars, &format!("{path}.{k}"))?
            }
        }
        Value::Array(a) => {
            for (i, item) in a.iter_mut().enumerate() {
                resolve(item, vars, &format!("{path}[{i}]"))?
            }
        }
        _ => {
            let mut seen = BTreeSet::new();
            while let Some(key) = v.as_str().and_then(|s| s.strip_prefix('$')) {
                if !seen.insert(key.to_owned()) {
                    return Err(invalid(path, "variable cycle"));
                }
                *v = vars
                    .get(key)
                    .ok_or_else(|| invalid(path, format!("undefined variable ${key}")))?
                    .clone()
            }
        }
    }
    Ok(())
}

fn parse_scenario(name: &str, mut v: Value, w: &World) -> Result<Scenario> {
    let vars: BTreeMap<String, Value> = if v.get("variables").is_some() {
        typed(name, v["variables"].take())?
    } else {
        BTreeMap::new()
    };
    for (k, value) in &vars {
        resolve(&mut value.clone(), &vars, &format!("{name}.variables.{k}"))?
    }
    let mut ids = BTreeSet::new();
    let mut faults = BTreeSet::new();
    let mut active = None;
    let mut steps = Vec::new();
    for (i, mut item) in typed::<Vec<Value>>(name, v["steps"].take())?
        .into_iter()
        .enumerate()
    {
        let p = format!("{name}.steps[{i}]");
        let mut map = item
            .as_object_mut()
            .ok_or_else(|| invalid(&p, "step object required"))?
            .clone();
        let id: CommandId = typed(&p, map.remove("id").unwrap_or_default())?;
        if !ids.insert(id.clone()) {
            return Err(invalid(&p, "duplicate step id"));
        }
        let mut body = Value::Object(map);
        resolve(&mut body, &vars, &p)?;
        let primitive: Primitive = typed(&p, body)?;
        let check = |ok: bool, msg: &str| if ok { Ok(()) } else { Err(invalid(&p, msg)) };
        match &primitive {
            Primitive::InjectFault(f) => {
                check(
                    token(&f.id) && faults.insert(f.id.clone()) && active.is_none(),
                    "invalid, duplicate or overlapping fault",
                )?;
                let effect = match w.resources.get(&f.resource) {
                    Some(Resource::TcpFaultProxy { .. }) => "drop_response",
                    Some(r) if r.is_payment() => "capture_then_drop_response",
                    _ => "",
                };
                check(
                    !effect.is_empty() && f.effect == effect && (1..=256).contains(&f.params.count),
                    "invalid fault resource, effect or count",
                )?;
                active = Some(f.id.clone());
            }
            Primitive::Restore(r) => check(
                active.take().as_ref() == Some(&r.fault),
                "restore.fault is not active",
            )?,
            Primitive::Action(a) => {
                check(w.actors.contains_key(&a.actor), "action.actor is unknown")?;
                check(
                    (1..=60000).contains(&a.timeout_ms),
                    "action.timeout_ms must be 1..60000",
                )?;
                check(
                    !matches!(&a.expect_outcome,Expected::Many(list) if list.is_empty()),
                    "empty expect_outcome",
                )?;
                let args = &a.args;
                check(token(&args.order_id), "invalid args.order_id")?;
                check(
                    (1..=i64::MAX / 256).contains(&args.amount_minor),
                    "invalid args.amount_minor",
                )?;
                check(
                    w.resources
                        .values()
                        .any(|r| r.currency() == Some(args.currency.as_str())),
                    "args.currency differs from sandbox",
                )?;
                check(
                    match a.operation {
                        Operation::SubmitPayment => {
                            args.idempotency_key.as_deref().is_some_and(token)
                        }
                        Operation::PrintReceipt => args.idempotency_key.is_none(),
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
                let source = match a.source.strip_prefix("resource:") {
                    Some(key) => {
                        match (w.resources.get(&ResourceId(key.into())), a.query.as_deref()) {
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
        }
        steps.push(Step { id, primitive });
    }
    Ok(Scenario {
        id: typed(name, v["id"].take())?,
        steps,
    })
}
/// Bounded identifier alphabet shared by scenario arguments and protocol requests.
pub fn token(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(&c))
}
fn scalar(v: &Value) -> bool {
    v.is_i64() || v.is_boolean() || v.as_str().is_some_and(|s| s.len() <= 128)
}
fn valid_filter(f: &Filter) -> bool {
    f.len() <= 16 && f.iter().all(|(k, v)| token(k) && scalar(v))
}
