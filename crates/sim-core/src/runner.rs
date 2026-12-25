use crate::{
    Error, Report, Result, Status,
    adapters::*,
    backend::Backend,
    device::{Device, DeviceError, Element, FOREGROUND_PENDING, Frame},
    journal::{self, Cause, Journal},
    protocol,
};
use serde_json::{Value, json};
use sim_spec::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    convert::Infallible,
    fs,
    future::poll_fn,
    path::{Path, PathBuf},
    pin::Pin,
    rc::Rc,
    sync::Arc,
    task::Poll,
    time::Duration,
};
use tokio::{
    sync::{Mutex, Notify, watch},
    time::{Instant, sleep_until},
};

/// How long a backend assertion keeps reading by default, and how often.
const BACKEND_MS: u64 = 2000;
const BACKEND_POLL: Duration = Duration::from_millis(250);
/// The most a single read may outlast the assertion's own time.
const BACKEND_READ_MS: u64 = 5000;

struct Runner {
    registry: Registry,
    journal: Journal,
    report: Report,
    active: Option<(String, ResourceId)>,
    cancel: watch::Receiver<bool>,
    queues: BTreeMap<ActorId, Mutex<()>>,
    /// Actor order for recording concurrent boots after resource provisioning.
    apps: Vec<(ActorId, Actor)>,
    root: PathBuf,
}
type Devices = Vec<(ActorId, Rc<Device>)>;

pub async fn run(
    package: &Package,
    case: &str,
    out: &Path,
    cancel: watch::Receiver<bool>,
) -> Result<Report> {
    let scenario = package
        .scenarios
        .get(case)
        .ok_or_else(|| Error::Scenario(case.into()))?;
    let runner = Runner::new(package, scenario, out, cancel)?;
    runner.drive(scenario).await
}
impl Runner {
    fn new(
        package: &Package,
        scenario: &Scenario,
        out: &Path,
        cancel: watch::Receiver<bool>,
    ) -> Result<Self> {
        let world = &package.world;
        let registry = Registry::new(package);
        let run_id = RunId(format!("run-{}-{}", journal::wall_ns(), std::process::id()));
        let dir = out.join(&run_id.0);
        fs::create_dir_all(out)?;
        fs::create_dir(&dir)?;
        let world_id = world.metadata.id.clone();
        // A sole actor names every event, as in single-actor runs.
        let actor = (world.actors.keys().next()).filter(|_| world.actors.len() == 1);
        let mut journal = Journal::new(
            &dir.join("events.sqlite"),
            run_id.clone(),
            world_id.clone(),
            actor.cloned(),
        )?;
        journal.secrets = crate::redact::Secrets::new(scenario.secrets.clone());
        let mut adapters: BTreeMap<_, _> = registry
            .devices
            .iter()
            .map(|(id, adapter)| {
                let info = json!({
                    "name": adapter.describe(),
                    "version": env!("CARGO_PKG_VERSION"),
                    "capabilities": adapter.probe_capabilities(),
                    "fidelity": adapter.fidelity()
                });
                (id.clone(), info)
            })
            .collect();
        let apps: Vec<_> = (world.actors.iter())
            .filter(|(_, a)| a.is_device())
            .map(|(id, a)| (id.clone(), a.clone()))
            .collect();
        for (id, actor) in &apps {
            let name = match actor {
                Actor::IosApp(_) => "ios-app",
                _ => "android-app",
            };
            let mut capabilities = vec![
                "launch_app",
                "tap",
                "type_text",
                "clear_text",
                "wait_for_element",
                "swipe",
                "scroll_to",
                "elements",
            ];
            if matches!(actor, Actor::AndroidApp(_)) {
                capabilities.push("press_back");
            }
            let info = json!({
                "name": name,
                "version": env!("CARGO_PKG_VERSION"),
                "capabilities": capabilities,
                "fidelity": "real-runtime"
            });
            adapters.insert(id.0.clone(), info);
        }
        // One label when every part shares it, else "mixed".
        let kinds: std::collections::BTreeSet<_> = adapters
            .values()
            .map(|a| a["fidelity"].to_string())
            .collect();
        let fidelity = match kinds.len() {
            1 => adapters.values().next().expect("one part")["fidelity"].clone(),
            _ => json!("mixed"),
        };
        let manifest = json!({"sws_version":"0.1.0","engine":env!("CARGO_PKG_VERSION"),
            "runtime":{"name":"in-process","version":env!("CARGO_PKG_VERSION"),"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"sqlite":rusqlite::version()},
            "adapters":adapters,"world":world,"inputs_sha256":package.hashes,
            "fidelity":fidelity,"timestamp_unit":"unix_ns"});
        let report = Report {
            run_id,
            world_id,
            scenario_id: scenario.id.clone(),
            status: Status::Inconclusive,
            manifest,
            duration_ms: 0,
            journal: "events.sqlite",
            directory: dir,
            steps: vec![],
            assertions: vec![],
            faults: vec![],
            observations: BTreeMap::new(),
            cleanup: vec![],
            errors: vec![],
            artifacts: BTreeMap::new(),
        };
        Ok(Self {
            registry,
            journal,
            report,
            active: None,
            cancel,
            queues: (world.actors.keys())
                .map(|a| (a.clone(), Mutex::new(())))
                .collect(),
            apps,
            root: package.root.clone(),
        })
    }

    async fn drive(self, scenario: &Scenario) -> Result<Report> {
        // Devices retain their boot receiver for actions and final evidence.
        let (device_cancel, _) = watch::channel(false);
        let mut cancel = self.cancel.clone();
        let run = self.run_and_cleanup(scenario, &device_cancel);
        tokio::pin!(run);
        tokio::select! {
            biased;
            Ok(()) = cancelled(&mut cancel) => {
                device_cancel.send_replace(true);
                run.await
            }
            result = &mut run => result,
        }
    }

    async fn run_and_cleanup(
        mut self,
        scenario: &Scenario,
        device_cancel: &watch::Sender<bool>,
    ) -> Result<Report> {
        let queues = std::mem::take(&mut self.queues);
        let run = RefCell::new(self);
        let (result, devices) = {
            let news = run.borrow().journal.news.clone();
            let ctx = Ctx {
                run: &run,
                device_cancel,
                news,
                queues,
                devices: RefCell::default(),
            };
            let result = ctx.schedule(scenario).await;
            (result, ctx.devices.into_inner())
        };
        run.into_inner().finish(result, devices).await
    }
    async fn finish(mut self, result: Result<Status>, devices: Devices) -> Result<Report> {
        match result {
            Ok(s) => self.report.status = s,
            Err(e) => self.error(e),
        }
        // Apps depend on the servers, so their devices stop first.
        self.release_devices(devices).await;
        // Stop every server, dependents first, before draining and taking evidence, so
        // no job or event lands after the snapshot. A server that already failed is kept
        // for its cleanup record.
        let mut failed = BTreeMap::new();
        for id in self.registry.leases.iter().rev() {
            let device = self.registry.devices.get_mut(id).expect("owned adapter");
            let Some(task) = device.take_task() else {
                continue;
            };
            task.abort();
            let error = match task.await {
                Ok(Err(e)) => format!("server: {e}"),
                Err(e) if e.is_panic() => "server panicked".into(),
                _ => continue,
            };
            failed.insert(id.clone(), AdapterError::Unavailable(error));
        }
        if let Err(e) = self.drain() {
            self.error(e)
        }
        if let Some((handle, _)) = self.active.clone()
            && let Err(e) = self.restore(Cause::default(), &handle, true)
        {
            self.error(e)
        }
        if let Err(e) = self.collect_evidence() {
            self.error(e)
        }
        // Cleanup cannot be cancelled. A storage error must not skip a lease.
        while let Some(id) = self.registry.leases.pop() {
            let device = self.registry.devices.get_mut(&id).expect("owned adapter");
            let stopped = failed.remove(&id).map_or(Ok(()), Err);
            let result = device.teardown().and(stopped);
            let record = json!({"id":id,"ok":result.is_ok(),"quarantined":result.is_err(),"error":result.as_ref().err().map(ToString::to_string)});
            if let Err(e) = result {
                self.error(e)
            }
            self.report.cleanup.push(record.clone());
            if let Err(e) =
                (self.journal).append(Cause::default(), "cleanup.completed", "engine", record)
            {
                self.error(e)
            }
        }
        self.report.duration_ms = self.journal.start.elapsed().as_millis() as u64;
        let summary = json!({"status":self.report.status,"errors":self.report.errors});
        if let Err(e) = (self.journal).append(Cause::default(), "run.finished", "engine", summary) {
            self.error(e)
        }
        self.redact_report();
        let dir = &self.report.directory;
        self.journal.export(&dir.join("events.jsonl"))?;
        for name in ["events.sqlite", "events.jsonl"] {
            self.report
                .artifacts
                .insert(name.into(), sha256(&fs::read(dir.join(name))?));
        }
        let lock = json!({"manifest":self.report.manifest,"artifacts":self.report.artifacts});
        let bytes = serde_json::to_vec_pretty(&lock)?;
        fs::write(dir.join("run.lock.json"), &bytes)?;
        self.report
            .artifacts
            .insert("run.lock.json".into(), sha256(&bytes));
        fs::write(
            dir.join("report.json"),
            serde_json::to_vec_pretty(&self.report)?,
        )?;
        Ok(self.report)
    }
    /// Keeps each device's final screen, UI tree and log unless the run was
    /// cancelled, then shuts devices down in reverse actor order.
    async fn release_devices(&mut self, devices: Devices) {
        for (id, device) in devices.iter().rev() {
            if !*self.cancel.borrow() {
                let evidence = async {
                    let rows = elements(device).await?;
                    let png = device.screenshot(&self.report.directory).await?;
                    Ok::<_, DeviceError>((rows, png))
                };
                match evidence.await {
                    Ok((rows, png)) => {
                        let ui = serde_json::to_vec_pretty(&rows).expect("JSON rows");
                        for (name, bytes) in [
                            (format!("{id}-screen.png"), png),
                            (format!("{id}-ui.json"), ui),
                        ] {
                            if let Err(e) = self.write_device_artifact(name, &bytes) {
                                self.error(e);
                            }
                        }
                        self.report
                            .observations
                            .insert(id.0.clone(), json!({"elements":rows}));
                    }
                    Err(e) => self.error(format!("{id} evidence: {e}")),
                }
                let logs = device.logs().await.map_err(std::io::Error::other);
                if let Err(e) = logs.and_then(|bytes| {
                    self.write_device_artifact(format!("{id}-device.log"), &bytes)
                }) {
                    self.error(format!("{id} logs: {e}"));
                }
            }
            let result = device.shutdown().await;
            let mut record = json!({"id":id,"ok":result.is_ok(),"quarantined":result.is_err(),
                "error":result.as_ref().err().map(ToString::to_string)});
            let retries = device.read_retries();
            if !retries.is_empty() {
                record["screen_read_retries"] = json!(retries);
            }
            if let Ok(detail) = result {
                record["device"] = detail;
            } else if let Some(e) = record["error"].as_str() {
                self.error(format!("{id} cleanup: {e}"));
            }
            self.report.cleanup.push(record.clone());
            if let Err(e) =
                (self.journal).append(Cause::default(), "cleanup.completed", "engine", record)
            {
                self.error(e)
            }
        }
    }
    /// Text artifacts are written with secrets masked; a screenshot as taken.
    fn write_device_artifact(&mut self, name: String, bytes: &[u8]) -> std::io::Result<()> {
        let masked;
        let bytes = if name.ends_with(".png") {
            bytes
        } else {
            masked = self.journal.secrets.bytes(bytes);
            &masked
        };
        fs::write(self.report.directory.join(&name), bytes)?;
        self.report.artifacts.insert(name, sha256(bytes));
        Ok(())
    }
    /// Masks secrets in the report before it is written or returned.
    fn redact_report(&mut self) {
        let (secrets, r) = (&self.journal.secrets, &mut self.report);
        for rows in [
            &mut r.steps,
            &mut r.assertions,
            &mut r.faults,
            &mut r.cleanup,
        ] {
            rows.iter_mut().for_each(|row| secrets.value(row));
        }
        r.observations.values_mut().for_each(|v| secrets.value(v));
        secrets.value(&mut r.manifest);
        r.errors = r.errors.iter().map(|e| secrets.text(e)).collect();
    }
    fn error(&mut self, e: impl ToString) {
        self.report.status = Status::Error;
        self.report.errors.push(e.to_string())
    }

    /// Moves protocol events into the journal. Only the runner writes the journal.
    fn drain(&mut self) -> Result<()> {
        while let Ok(event) = self.registry.events.try_recv() {
            self.journal.record(event)?;
        }
        Ok(())
    }

    fn collect_evidence(&mut self) -> Result<()> {
        let mut printed = 0;
        for key in &self.registry.leases {
            let Some(snap) = self.registry.devices[key].observe() else {
                continue;
            };
            for raw in &snap.raw {
                printed += 1;
                let name = format!("receipt-{printed}.bin");
                let raw = self.journal.secrets.bytes(raw);
                fs::write(self.report.directory.join(&name), &raw)?;
                self.report.artifacts.insert(name, sha256(&raw));
            }
            self.report.observations.insert(key.clone(), snap.view);
        }
        Ok(())
    }

    /// Journals the start and leases every device in dependency order.
    fn provision(&mut self, scenario: &Scenario) -> Result<Status> {
        self.journal.append(
            Cause::default(),
            "run.started",
            "engine",
            json!({"scenario":scenario.id}),
        )?;
        for id in &self.registry.order {
            if *self.cancel.borrow() {
                return Ok(Status::Cancelled);
            }
            let adapter = self
                .registry
                .devices
                .get_mut(id)
                .expect("registered adapter");
            if let Err(e) = adapter.provision() {
                self.journal.append(
                    Cause::default(),
                    "provision.failed",
                    "engine",
                    json!({"id":id,"error":e.to_string()}),
                )?;
                return Err(e.into());
            }
            self.registry.leases.push(id.clone());
            let mut record = json!({"id":id});
            if let Some(addr) = adapter.endpoint() {
                record["endpoint"] = json!(addr);
            }
            (self.journal).append(Cause::default(), "provision.completed", "engine", record)?;
        }
        Ok(Status::Pass)
    }
    fn restore(&mut self, cause: Cause<'_>, handle: &str, automatic: bool) -> Result<Status> {
        let (_, resource) = self.active.as_ref().ok_or(AdapterError::Fault)?;
        self.registry
            .execute(&resource.0, Request::Restore(handle))?;
        let verified = self.registry.devices[&resource.0]
            .observe()
            .is_some_and(|s| s.active.is_none());
        let record = json!({"id":handle,"resource":resource,"state":"restored","verified":verified,"automatic":automatic});
        self.report.faults.push(record.clone());
        self.journal
            .append(cause, "fault.restored", &resource.0, record)?;
        if !verified {
            return Err(AdapterError::Fault.into());
        }
        self.active = None;
        Ok(Status::Pass)
    }
    /// `read` holds the rows of a `ui:` or `http-json` source, read before the call.
    fn assertion(
        &mut self,
        cause: Cause<'_>,
        id: &CommandId,
        a: &Assertion,
        read: Option<Vec<Value>>,
    ) -> Result<Status> {
        // Journal rows are stored masked, so compare them with masked values.
        let journal = read.is_none() && !a.source.starts_with("resource:");
        let backend = read.is_some() && a.source.starts_with("resource:");
        let (mut filter, mut expected) = (a.filter.clone(), a.expected.clone());
        let mut field = a.field.clone().unwrap_or_default();
        if journal {
            filter = self.journal.secrets.filter(&filter);
            self.journal.secrets.value(&mut expected);
            field = self.journal.secrets.text(&field);
        }
        let mut rows = if let Some(rows) = read {
            rows
        } else if let Some(key) = a.source.strip_prefix("resource:") {
            let snap = self
                .registry
                .devices
                .get(key)
                .and_then(|d| d.observe())
                .ok_or(AdapterError::Unsupported)?;
            let mut view = snap.view;
            let query = a.query.as_deref().ok_or(AdapterError::Unsupported)?;
            let Value::Array(values) = view[query].take() else {
                return Err(AdapterError::Unsupported.into());
            };
            values
        } else {
            self.journal.rows(0)?
        };
        let read = rows.len();
        let get: Get = if backend {
            journal::lookup
        } else {
            journal::field
        };
        let (actual, status) = evaluate(a.operator, &mut rows, get, &filter, &field, &expected);
        let mut rec = json!({"id":id,"assertion":a,"actual":actual,"matches":rows.len(),"status":status,"provenance":a.source});
        if backend {
            // Nothing else records what the backend answered.
            rows.truncate(20);
            rec["read"] = json!(read);
            rec["rows"] = json!(rows);
            self.journal.secrets.data(&mut rec["rows"]);
            // A count is the engine's own number, never the backend's.
            if !matches!(a.operator, Operator::CountEquals) {
                self.journal.secrets.data(&mut rec["actual"]);
            }
        }
        self.report.assertions.push(rec.clone());
        self.journal
            .append(cause, "assertion.evaluated", "engine", rec)?;
        Ok(status)
    }
}

/// Finds a dotted key in a row: `journal::field` also looks in an event's
/// payload, `journal::lookup` only where the key says.
type Get = for<'a> fn(&'a Value, &str) -> Option<&'a Value>;

/// Keeps the matching rows and compares them with the expectation.
fn evaluate(
    operator: Operator,
    rows: &mut Vec<Value>,
    get: Get,
    filter: &Filter,
    field: &str,
    expected: &Value,
) -> (Option<Value>, Status) {
    rows.retain(|r| filter.iter().all(|(k, v)| get(r, k) == Some(v)));
    let actual = match operator {
        Operator::CountEquals => Some(json!(rows.len())),
        Operator::Equals if rows.len() == 1 => get(&rows[0], field)
            .filter(|v| !v.is_array() && !v.is_object())
            .cloned(),
        Operator::Equals => None,
        Operator::SumEquals => rows
            .iter()
            .try_fold(0i64, |acc, r| acc.checked_add(get(r, field)?.as_i64()?))
            .map(Value::from),
    };
    let status = match &actual {
        None => Status::Inconclusive,
        Some(v) if v == expected => Status::Pass,
        _ => Status::Fail,
    };
    (actual, status)
}

/// Reads a backend query until the assertion passes or its time is up, and
/// returns the last rows. A failed read is not retried: it is no evidence.
async fn poll(backend: &Backend, a: &Assertion) -> Result<Vec<Value>> {
    let end = Instant::now() + Duration::from_millis(a.timeout_ms.unwrap_or(BACKEND_MS));
    let query = a.query.as_deref().ok_or(AdapterError::Unsupported)?;
    let field = a.field.as_deref().unwrap_or_default();
    loop {
        let rows = (backend.read(query).await)
            .map_err(|e| Error::Adapter(format!("{}: {e}", a.source)))?;
        let mut kept = rows.clone();
        let (_, status) = evaluate(
            a.operator,
            &mut kept,
            journal::lookup,
            &a.filter,
            field,
            &a.expected,
        );
        let now = Instant::now();
        if status == Status::Pass || now >= end {
            return Ok(rows);
        }
        // The last read is at the end, not up to one interval before it.
        sleep_until(end.min(now + BACKEND_POLL)).await;
    }
}

/// What concurrent branches share. No borrow of `run` lives across an await.
struct Ctx<'a> {
    run: &'a RefCell<Runner>,
    device_cancel: &'a watch::Sender<bool>,
    /// Notified on every journal append.
    news: Arc<Notify>,
    /// One action at a time per actor, in arrival order.
    queues: BTreeMap<ActorId, Mutex<()>>,
    /// Booted app devices, in actor order. Cloned out of the cell before use.
    devices: RefCell<Devices>,
}

/// The scenario's steps, or one parallel branch.
struct Lane<'s> {
    branch: Option<&'s str>,
    /// Waits match only events after this sequence.
    cursor: Cell<i64>,
    gates: Option<&'s RefCell<BTreeMap<&'s str, Gate>>>,
    /// The running step, recorded as cancelled if fail_fast drops the branch.
    current: Cell<Option<(&'s Step, Instant)>>,
}
#[derive(Default)]
struct Gate {
    parties: usize,
    arrived: usize,
    broken: bool,
}
type Run<'f> = Pin<Box<dyn Future<Output = Result<(Status, bool)>> + 'f>>;
type BootResult = crate::device::Result<(Device, Value)>;
type Boot<'f> = Pin<Box<dyn Future<Output = BootResult> + 'f>>;

/// Poll all unfinished boots on each wakeup (at most eight), keeping actor order.
/// Return the index of the boot that triggered cancellation, if any.
async fn join_boots(
    mut boots: Vec<Boot<'_>>,
    device_cancel: &watch::Sender<bool>,
) -> (Vec<BootResult>, Option<usize>) {
    let mut results: Vec<_> = boots.iter().map(|_| None).collect();
    let mut failed = None;
    poll_fn(|cx| {
        let mut status = Poll::Ready(());
        for (i, (boot, result)) in boots.iter_mut().zip(&mut results).enumerate() {
            if result.is_some() {
                continue;
            }
            let Poll::Ready(value) = boot.as_mut().poll(cx) else {
                status = Poll::Pending;
                continue;
            };
            if let Err(e) = &value
                && !matches!(e, DeviceError::Cancelled)
                && !*device_cancel.borrow()
            {
                failed = Some(i);
                device_cancel.send_replace(true);
            }
            *result = Some(value);
        }
        status
    })
    .await;
    let results = results
        .into_iter()
        .map(|r| r.expect("all boots finished"))
        .collect();
    (results, failed)
}

impl Ctx<'_> {
    async fn schedule(&self, scenario: &Scenario) -> Result<Status> {
        let status = self.run.borrow_mut().provision(scenario)?;
        if status != Status::Pass {
            return Ok(status);
        }
        let status = self.boot().await?;
        if status != Status::Pass {
            return Ok(status);
        }
        let top = Lane {
            branch: None,
            cursor: Cell::new(0),
            gates: None,
            current: Cell::new(None),
        };
        let (status, halted) = tokio::select! {
            biased;
            r = pump(self.run) => match r? {},
            r = self.lane(&top, &scenario.steps) => r?,
        };
        if !halted && status == Status::Pass && self.run.borrow().report.assertions.is_empty() {
            return Ok(Status::Inconclusive);
        }
        Ok(status)
    }

    /// Boots all apps together, then records their results in actor order.
    async fn boot(&self) -> Result<Status> {
        let (apps, root, hashes, cancel, run_id, dir) = {
            let run = self.run.borrow();
            let r = &run.report;
            (
                run.apps.clone(),
                run.root.clone(),
                r.manifest["inputs_sha256"].clone(),
                run.cancel.clone(),
                r.run_id.0.clone(),
                r.directory.clone(),
            )
        };
        if *cancel.borrow() {
            return Ok(Status::Cancelled);
        }
        let boots = apps
            .iter()
            .map(|(id, actor)| {
                let boot = Device::boot(
                    id,
                    actor,
                    &root,
                    &hashes,
                    &run_id,
                    &dir,
                    self.device_cancel.subscribe(),
                );
                Box::pin(boot) as Boot<'_>
            })
            .collect();
        let (results, failed) = join_boots(boots, self.device_cancel).await;
        // Clear only a sibling failure so successful devices can supply evidence.
        if failed.is_some() && !*cancel.borrow() {
            self.device_cancel.send_replace(false);
        }
        // A run cancel wins: its siblings are plain cancels, not failures.
        let reason = failed
            .filter(|_| !*cancel.borrow())
            .map(|i| format!("cancelled after {} failed to boot", apps[i].0));
        let mut run = self.run.borrow_mut();
        let mut first_error = None;
        let mut leaked = false;
        // Even a journal error must not strand a later successful device.
        let mut written = Ok(());
        for (i, ((id, _), booted)) in apps.into_iter().zip(results).enumerate() {
            let (kind, record) = match booted {
                Ok((device, info)) => {
                    run.report.manifest["runtimes"][&id.0] = info.clone();
                    let record = json!({"id":id,"runtime":info});
                    self.devices.borrow_mut().push((id, Rc::new(device)));
                    ("provision.completed", record)
                }
                Err(DeviceError::Cancelled) => {
                    let Some(error) = &reason else { continue };
                    ("provision.failed", json!({"id":id,"error":error}))
                }
                Err(e) => {
                    if let DeviceError::Leaked { cleanup, .. } = &e {
                        leaked = true;
                        let record = json!({"id":id,"ok":false,"quarantined":true,"error":cleanup});
                        run.report.cleanup.push(record.clone());
                        written = written.and(run.journal.append(
                            Cause::default(),
                            "cleanup.completed",
                            "engine",
                            record,
                        ));
                    }
                    // A sibling that leaked while being cancelled is not the cause.
                    let error = match (&e, &reason) {
                        (DeviceError::Leaked { boot, cleanup }, Some(reason))
                            if failed != Some(i) && matches!(**boot, DeviceError::Cancelled) =>
                        {
                            format!("{reason}; cleanup failed: {cleanup}")
                        }
                        _ => {
                            first_error.get_or_insert_with(|| Error::Adapter(format!("{id}: {e}")));
                            e.to_string()
                        }
                    };
                    ("provision.failed", json!({"id":id,"error":error}))
                }
            };
            written = written.and(run.journal.append(Cause::default(), kind, "engine", record));
        }
        written?;
        if !leaked && *cancel.borrow() {
            return Ok(Status::Cancelled);
        }
        first_error.map_or(Ok(Status::Pass), Err)
    }
    /// The `http-json` resource an assertion reads, if it reads one.
    fn backend(&self, a: &Assertion) -> Option<Rc<Backend>> {
        let key = a.source.strip_prefix("resource:")?;
        self.run.borrow().registry.backends.get(key).cloned()
    }

    fn device(&self, id: &ActorId) -> Rc<Device> {
        let devices = self.devices.borrow();
        let (_, device) = devices
            .iter()
            .find(|(d, _)| d == id)
            .expect("booted app actor");
        device.clone()
    }

    /// Runs steps in order. Returns the lane's status and whether it stopped early.
    /// A failed assertion marks the lane failed without stopping it.
    async fn lane<'s>(&self, lane: &Lane<'s>, steps: &'s [Step]) -> Result<(Status, bool)> {
        let mut verdict = Status::Pass;
        for step in steps {
            match self.step(lane, step).await? {
                (status, true) => return Ok((status, true)),
                (Status::Fail, false) => verdict = Status::Fail,
                _ => (),
            }
        }
        Ok((verdict, false))
    }

    async fn step<'s>(&self, lane: &Lane<'s>, step: &'s Step) -> Result<(Status, bool)> {
        tokio::task::yield_now().await;
        let mut cancel = self.run.borrow().cancel.clone();
        if *cancel.borrow() {
            return Ok((Status::Cancelled, true));
        }
        let cause = cause(step);
        {
            let mut run = self.run.borrow_mut();
            run.drain()?;
            let mut started = json!({"id":step.id});
            if let Some(b) = lane.branch {
                started["branch"] = json!(b);
            }
            run.journal
                .append(cause, "step.started", "engine", started)?;
        }
        let start = Instant::now();
        lane.current.set(Some((step, start)));
        if let Primitive::Parallel(p) = &step.primitive {
            let (status, halted, branches) = self.parallel(lane, p).await?;
            let block = json!({"on_failure":p.on_failure,"branches":branches});
            self.complete(lane, step, status, start, None, Some(block))?;
            return Ok((status, halted));
        }
        let outcome = Cell::new(None);
        let timeout = match &step.primitive {
            Primitive::WaitFor(w) => w.timeout_ms,
            Primitive::Action(a) => a.timeout_ms,
            Primitive::Barrier(b) => b.timeout_ms,
            // Reading a device's UI tree can take seconds on a busy host.
            Primitive::Assert(a) if a.source.starts_with("ui:") => 30_000,
            // `poll` ends by itself. This only bounds its last read.
            Primitive::Assert(a) if self.backend(a).is_some() => {
                a.timeout_ms.unwrap_or(BACKEND_MS) + BACKEND_READ_MS
            }
            _ => 2000,
        };
        let deadline = start + Duration::from_millis(timeout);
        let result = FOREGROUND_PENDING
            .scope(Cell::new(false), async {
                tokio::select! {
                    biased;
                    Ok(()) = cancelled(&mut cancel) => Ok(Status::Cancelled),
                    _ = sleep_until(deadline) => {
                        // An unconfirmed foreground cannot satisfy an expected selector timeout.
                        if FOREGROUND_PENDING.with(Cell::get) {
                            outcome.set(Some(Outcome::RuntimeUnavailable));
                            Err(Error::Adapter("foreground application not confirmed".into()))
                        } else {
                            Ok(Status::Timeout)
                        }
                    }
                    res = self.execute(lane, step, cause, &outcome) => res,
                }
            })
            .await;
        let mut status = match result {
            Ok(s) => s,
            Err(e) => {
                let mut run = self.run.borrow_mut();
                run.report.errors.push(format!("{}: {e}", step.id));
                Status::Error
            }
        };
        if *cancel.borrow() {
            status = Status::Cancelled
        } else if matches!(status, Status::Pass | Status::Fail) && Instant::now() >= deadline {
            status = Status::Timeout
        }
        if status == Status::Timeout
            && let Primitive::Action(a) = &step.primitive
        {
            self.run.borrow_mut().journal.append(
                cause,
                "action.deadline",
                "engine",
                json!({"outcome":Outcome::Timeout}),
            )?;
            outcome.set(Some(Outcome::Timeout));
            if a.expect_outcome.allows(Outcome::Timeout) {
                status = Status::Pass
            }
        }
        self.complete(lane, step, status, start, outcome.get(), None)?;
        let halted = match &step.primitive {
            Primitive::Assert(_) => !matches!(status, Status::Pass | Status::Fail),
            _ => status != Status::Pass,
        };
        Ok((status, halted))
    }

    /// Reports and journals a finished step.
    fn complete(
        &self,
        lane: &Lane<'_>,
        step: &Step,
        status: Status,
        start: Instant,
        outcome: Option<Outcome>,
        block: Option<Value>,
    ) -> Result<()> {
        let mut rec = json!({
            "id":step.id, "status":status, "duration_us":start.elapsed().as_micros() as u64
        });
        if let Some(b) = lane.branch {
            rec["branch"] = json!(b);
        }
        let mut run = self.run.borrow_mut();
        if let Primitive::Action(a) = &step.primitive {
            rec["operation"] = json!(a.operation);
            rec["expected"] = json!(a.expect_outcome);
            rec["outcome"] = json!(outcome);
            if status == Status::Error
                && let Some(outcome) = outcome
            {
                run.report.errors.push(format!(
                    "{}: unexpected {outcome:?} from {:?}",
                    step.id, a.operation
                ));
            }
        }
        if let Some(Value::Object(block)) = block {
            rec.as_object_mut().expect("record object").extend(block);
        }
        run.report.steps.push(rec.clone());
        run.journal
            .append(cause(step), "step.completed", "engine", rec)?;
        lane.current.set(None);
        Ok(())
    }

    /// Runs every branch at once and polls each on every wakeup (at most eight).
    /// The block takes the status of the first branch to stop early.
    async fn parallel<'s>(
        &self,
        lane: &Lane<'s>,
        p: &'s Parallel,
    ) -> Result<(Status, bool, BTreeMap<&'s str, Status>)> {
        let mut gates: BTreeMap<&str, Gate> = BTreeMap::new();
        for step in p.branches.iter().flat_map(|b| &b.steps) {
            if let Primitive::Barrier(b) = &step.primitive {
                gates.entry(b.name.as_str()).or_default().parties += 1;
            }
        }
        let gates = RefCell::new(gates);
        let lanes: Vec<Lane> = (p.branches.iter())
            .map(|b| Lane {
                branch: Some(&b.id),
                cursor: Cell::new(lane.cursor.get()),
                gates: Some(&gates),
                current: Cell::new(None),
            })
            .collect();
        let mut running: Vec<Option<Run>> = (lanes.iter().zip(&p.branches))
            .map(|(l, b)| Some(self.branch(l, b)))
            .collect();
        let mut ends = vec![None; lanes.len()];
        let mut first = None;
        poll_fn(|cx| {
            for (i, slot) in running.iter_mut().enumerate() {
                let Some(branch) = slot else { continue };
                let Poll::Ready(end) = branch.as_mut().poll(cx) else {
                    continue;
                };
                *slot = None;
                let (status, halted) = match end {
                    Ok(end) => end,
                    Err(e) => return Poll::Ready(Err(e)),
                };
                ends[i] = Some(status);
                if halted && first.is_none() {
                    first = Some(status);
                    if p.on_failure == OnFailure::FailFast {
                        return Poll::Ready(Ok(()));
                    }
                }
            }
            if running.iter().all(Option::is_none) {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        })
        .await?;
        drop(running);
        for (l, end) in lanes.iter().zip(&ends) {
            if end.is_none()
                && let Some((step, start)) = l.current.get()
            {
                self.complete(l, step, Status::Cancelled, start, None, None)?;
            }
        }
        // Later waits see only events after everything the branches matched.
        lane.cursor.set(
            lanes
                .iter()
                .map(|l| l.cursor.get())
                .fold(lane.cursor.get(), i64::max),
        );
        let branches = (p.branches.iter().zip(&ends))
            .map(|(b, end)| (b.id.as_str(), end.unwrap_or(Status::Cancelled)))
            .collect();
        Ok(match first {
            Some(status) => (status, true, branches),
            None if ends.contains(&Some(Status::Fail)) => (Status::Fail, false, branches),
            None => (Status::Pass, false, branches),
        })
    }

    /// A stopped branch breaks its unreleased barriers so peers stop waiting for it.
    fn branch<'f, 's: 'f>(&'f self, lane: &'f Lane<'s>, b: &'s Branch) -> Run<'f> {
        Box::pin(async move {
            let end = self.lane(lane, &b.steps).await?;
            if let (true, Some(gates)) = (end.1, lane.gates) {
                for step in &b.steps {
                    let Primitive::Barrier(x) = &step.primitive else {
                        continue;
                    };
                    let broke = {
                        let mut gates = gates.borrow_mut();
                        let gate = gates.get_mut(x.name.as_str()).expect("counted barrier");
                        let broke = !gate.broken && gate.arrived < gate.parties;
                        gate.broken |= broke;
                        broke
                    };
                    if broke {
                        self.run.borrow_mut().journal.append(
                            Cause::default(),
                            "barrier.broken",
                            "engine",
                            json!({"name":x.name,"branch":b.id}),
                        )?;
                    }
                }
            }
            Ok(end)
        })
    }

    async fn execute(
        &self,
        lane: &Lane<'_>,
        step: &Step,
        cause: Cause<'_>,
        outcome: &Cell<Option<Outcome>>,
    ) -> Result<Status> {
        match &step.primitive {
            Primitive::Action(a) if a.operation.is_ui() => self.ui(a, cause, outcome).await,
            Primitive::Action(a) => self.action(a, cause, outcome).await,
            Primitive::InjectFault(f) => {
                let mut run = self.run.borrow_mut();
                run.registry.execute(&f.resource.0, Request::Inject(f))?;
                run.active = Some((f.id.clone(), f.resource.clone()));
                let mut record = json!({"id":f.id,"resource":f.resource,"state":"activated","effect":f.effect,"count":f.params.count});
                if let (Some(method), Some(path)) = (&f.params.method, &f.params.path) {
                    record["method"] = json!(method);
                    record["path"] = json!(path);
                }
                run.report.faults.push(record.clone());
                run.journal
                    .append(cause, "fault.activated", &f.resource.0, record)?;
                Ok(Status::Pass)
            }
            Primitive::Restore(r) => self.run.borrow_mut().restore(cause, &r.fault, false),
            // Waiters register before checking, so no append slips between.
            Primitive::WaitFor(w) => loop {
                let news = self.news.notified();
                {
                    let mut run = self.run.borrow_mut();
                    run.drain()?;
                    if let Some(seq) =
                        run.journal
                            .consume(lane.cursor.get(), &w.event, &w.filter)?
                    {
                        lane.cursor.set(seq);
                        run.journal.append(
                            cause,
                            "wait.matched",
                            "engine",
                            json!({"sequence":seq,"event":w.event}),
                        )?;
                        return Ok(Status::Pass);
                    }
                }
                news.await;
            },
            Primitive::Assert(a) => {
                if let Some(backend) = self.backend(a) {
                    let rows = poll(&backend, a).await?;
                    return (self.run.borrow_mut()).assertion(cause, &step.id, a, Some(rows));
                }
                let ui = match a.source.strip_prefix("ui:") {
                    Some(actor) => {
                        let actor = ActorId(actor.into());
                        let _turn = self.queues[&actor].lock().await;
                        let device = self.device(&actor);
                        let rows = elements(&device)
                            .await
                            .map_err(|e| Error::Adapter(e.to_string()))?;
                        Some(rows)
                    }
                    None => None,
                };
                self.run.borrow_mut().assertion(cause, &step.id, a, ui)
            }
            Primitive::Barrier(b) => {
                let gates = lane.gates.expect("barriers belong to branches");
                let released = {
                    let mut gates = gates.borrow_mut();
                    let gate = gates.get_mut(b.name.as_str()).expect("counted barrier");
                    if gate.broken {
                        return Ok(Status::Cancelled);
                    }
                    gate.arrived += 1;
                    (gate.arrived == gate.parties).then_some(gate.parties)
                };
                if let Some(parties) = released {
                    self.run.borrow_mut().journal.append(
                        cause,
                        "barrier.released",
                        "engine",
                        json!({"name":b.name,"parties":parties}),
                    )?;
                }
                loop {
                    let news = self.news.notified();
                    {
                        let gates = gates.borrow();
                        let gate = &gates[b.name.as_str()];
                        if gate.arrived == gate.parties {
                            return Ok(Status::Pass);
                        }
                        if gate.broken {
                            return Ok(Status::Cancelled);
                        }
                    }
                    news.await;
                }
            }
            Primitive::Parallel(_) => unreachable!("step() runs parallel blocks"),
        }
    }
    async fn action(
        &self,
        a: &Action,
        cause: Cause<'_>,
        outcome: &Cell<Option<Outcome>>,
    ) -> Result<Status> {
        let _turn = self.queues[&a.actor].lock().await;
        let (target, addr) = {
            let mut run = self.run.borrow_mut();
            let Reply::Forward(target) = run.registry.execute(&a.actor.0, Request::Action(a))?
            else {
                return Err(AdapterError::Unsupported.into());
            };
            run.journal.append(
                cause,
                "action.accepted",
                &a.actor.0,
                json!({"operation":a.operation,"resource":target}),
            )?;
            let addr = run.registry.endpoint(&target.0);
            (target, addr)
        };
        // The resource reports its own side of the exchange as protocol events.
        let wire = match addr {
            Some(addr) => Some(protocol::call(addr, a).await),
            None => None,
        };
        let mut run = self.run.borrow_mut();
        let result = match wire {
            Some(result) => {
                run.drain()?;
                result
            }
            None => {
                let Reply::Completed(result, event, payload) =
                    run.registry.execute(&target.0, Request::Action(a))?
                else {
                    return Err(AdapterError::Unsupported.into());
                };
                run.journal.append(cause, event, &target.0, payload)?;
                result
            }
        };
        outcome.set(Some(result));
        run.journal.append(
            cause,
            "action.completed",
            &a.actor.0,
            json!({"operation":a.operation,"outcome":result,"expected":a.expect_outcome}),
        )?;
        Ok(match result {
            Outcome::Unsupported => Status::Unsupported,
            Outcome::Cancelled => Status::Cancelled,
            Outcome::PermissionDenied | Outcome::RuntimeUnavailable => Status::Error,
            _ if a.expect_outcome.allows(result) => Status::Pass,
            Outcome::Timeout => Status::Timeout,
            Outcome::Error => Status::Error,
            _ => Status::Fail,
        })
    }
}

impl Ctx<'_> {
    /// A UI operation on an app actor. Selectors wait for exactly one match
    /// within the step deadline. More than one match is an error.
    async fn ui(
        &self,
        a: &Action,
        cause: Cause<'_>,
        outcome: &Cell<Option<Outcome>>,
    ) -> Result<Status> {
        let _turn = self.queues[&a.actor].lock().await;
        let device = self.device(&a.actor);
        let mut accepted = json!({"operation":a.operation,"selector":a.selector});
        if let Some(direction) = a.direction {
            accepted["direction"] = json!(direction);
        }
        if let Some(permissions) = &a.permissions {
            accepted["permissions"] = json!(permissions);
        }
        (self.run.borrow_mut().journal).append(cause, "action.accepted", &a.actor.0, accepted)?;
        let mut retapped = false;
        let mut keyboard_stalled = false;
        let done = async {
            match (a.operation, &a.selector, a.direction) {
                (Operation::LaunchApp, _, _) => {
                    if let Some(permissions) = &a.permissions {
                        device.permit(permissions).await?;
                    }
                    device.launch().await
                }
                (Operation::PressBack, _, _) => device.press_back().await,
                (Operation::Swipe, selector, Some(direction)) => {
                    let frame = match selector {
                        Some(s) => find_still(&device, s, false).await?.0.frame,
                        None => screen_snapshot(&device).await?.0,
                    };
                    let (from, to) = frame.swipe(direction);
                    device.swipe(from, to).await
                }
                (Operation::ScrollTo, Some(s), Some(direction)) => {
                    scroll_to(&device, s, direction).await
                }
                (Operation::Tap | Operation::TypeText, Some(s), _) => {
                    let field = a.operation == Operation::TypeText;
                    let (target, snapshot) = uncover(&device, s, field, a.expect_change).await?;
                    let center = target.center();
                    let before = a.expect_change.then_some(snapshot.elements);
                    device.tap(center).await?;
                    if let Some(before) = before
                        && !wait_for_change(&device, &before).await?
                    {
                        device.tap(center).await?;
                        retapped = true;
                        if !wait_for_change(&device, &before).await? {
                            return Err(DeviceError::Unchanged);
                        }
                    }
                    if let Some(text) = &a.text {
                        let done = device.type_text(text).await;
                        keyboard_stalled =
                            matches!(done, Ok(true) | Err(DeviceError::KeyboardStalled));
                        done?;
                        // Typing lands after the tool returns; finish once it shows.
                        let field = typed(&device, s).await?;
                        if keyboard_stalled
                            && !field.is_some_and(|f| holds(&f, target.text.as_deref(), text))
                        {
                            return Err(DeviceError::KeyboardStalled);
                        }
                    }
                    Ok(())
                }
                (Operation::ClearText, Some(s), _) => {
                    device
                        .tap(uncover(&device, s, true, false).await?.0.center())
                        .await?;
                    clear(&device, s).await
                }
                (Operation::WaitForElement, Some(s), _) => find(&device, s, false).await.map(drop),
                _ => unreachable!("validated UI action"),
            }
        };
        let result = match done.await {
            Ok(()) => Outcome::Ok,
            Err(DeviceError::Cancelled) => Outcome::Cancelled,
            Err(e) => {
                let out = match e {
                    DeviceError::Ambiguous(_)
                    | DeviceError::NotFound
                    | DeviceError::Covered
                    | DeviceError::Unchanged => Outcome::Error,
                    _ => Outcome::RuntimeUnavailable,
                };
                if !a.expect_outcome.allows(out) {
                    let mut run = self.run.borrow_mut();
                    run.report.errors.push(format!("{}: {e}", a.actor));
                }
                out
            }
        };
        outcome.set(Some(result));
        let mut completed =
            json!({"operation":a.operation,"outcome":result,"expected":a.expect_outcome});
        if retapped {
            completed["retapped"] = json!(true);
        }
        if keyboard_stalled {
            completed["keyboard_stalled"] = json!(true);
        }
        (self.run.borrow_mut().journal).append(cause, "action.completed", &a.actor.0, completed)?;
        Ok(match result {
            Outcome::Cancelled => Status::Cancelled,
            Outcome::RuntimeUnavailable => Status::Error,
            _ if a.expect_outcome.allows(result) => Status::Pass,
            Outcome::Error => Status::Error,
            _ => Status::Fail,
        })
    }
}

/// `fields` keeps only text fields, so a field and a heading that share a
/// label are not ambiguous to `type_text` and `clear_text`.
fn unique<'a>(
    elements: &'a [Element],
    selector: &Selector,
    fields: bool,
) -> crate::device::Result<Option<&'a Element>> {
    let mut matches = elements
        .iter()
        .filter(|e| e.matches(selector) && (e.editable || !fields));
    let first = matches.next();
    match matches.count() {
        0 => Ok(first),
        n => Err(DeviceError::Ambiguous(n + 1)),
    }
}

/// Polls until exactly one element matches. The caller's deadline bounds it.
async fn find(
    device: &Device,
    selector: &Selector,
    fields: bool,
) -> crate::device::Result<Element> {
    Ok(find_in(device, selector, fields).await?.0)
}

/// `find`, with the read the match came from.
async fn find_in(
    device: &Device,
    selector: &Selector,
    fields: bool,
) -> crate::device::Result<(Element, crate::device::Snapshot)> {
    loop {
        let snapshot = device.snapshot().await?;
        if let Some(e) = unique(&snapshot.elements, selector, fields)? {
            return Ok((e.clone(), snapshot));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Polls until the single match has the same, non-empty frame in two reads
/// 250 ms apart.
/// A tap during an animation can land where the element was, and Flutter
/// ignores taps while a page transition runs.
async fn find_still(
    device: &Device,
    selector: &Selector,
    fields: bool,
) -> crate::device::Result<(Element, crate::device::Snapshot)> {
    let mut last = find(device, selector, fields).await?;
    loop {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let (now, snapshot) = find_in(device, selector, fields).await?;
        if now.frame == last.frame && now.frame.has_area() {
            return Ok((now, snapshot));
        }
        last = now;
    }
}

/// Swipes the content up while the on-screen keyboard covers the target, and
/// back down if a swipe carried it off the top. iOS drops elements the
/// keyboard hides from the tree, so a target that stays missing while the
/// keyboard is up is scrolled for too. The swipes stay in the app, and the
/// target is located again after each one.
async fn uncover(
    device: &Device,
    selector: &Selector,
    fields: bool,
    expect_change: bool,
) -> crate::device::Result<(Element, crate::device::Snapshot)> {
    let mut swiped = false;
    for attempt in 0..=3 {
        // Give a target that is still appearing about a second first.
        let mut hidden = None;
        for _ in 0..4 {
            let snapshot = device.snapshot().await?;
            if unique(&snapshot.elements, selector, fields)?.is_some() {
                hidden = None;
                break;
            }
            hidden = snapshot.keyboard.zip(snapshot.screen);
            if hidden.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if let Some((keyboard, screen)) = hidden {
            let start = keyboard.y.floor() - 12.0;
            let end = (start - keyboard.height.ceil()).max(screen.y.floor() + 1.0);
            if attempt == 3 || end >= start {
                break;
            }
            let x = screen.center().0.round() as i64;
            device.swipe((x, start as i64), (x, end as i64)).await?;
            swiped = true;
            continue;
        }
        let (mut element, mut snapshot) = find_still(device, selector, fields).await?;
        // Checked taps need a stable screen as well as a stable target. Keep
        // resolving the selector so the tap and the baseline use the same read.
        if expect_change {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let (target, next) = find_in(device, selector, fields).await?;
                let stable = target.frame.has_area() && next.elements == snapshot.elements;
                (element, snapshot) = (target, next);
                if stable {
                    break;
                }
            }
        }
        let keyboard = snapshot.covering_keyboard(&element);
        // Scrolling or a late layout change can leave the target off screen.
        let off = (swiped || expect_change)
            && snapshot
                .screen
                .is_some_and(|screen| !screen.contains_center(element.frame));
        if keyboard.is_none() && !off {
            return Ok((element, snapshot));
        }
        let screen = snapshot.screen.ok_or(DeviceError::Covered)?;
        let (x, y) = (screen.center().0.round(), element.frame.center().1);
        let (start, end) = match keyboard {
            Some(keyboard) => {
                // The first key can start a few points below the keyboard's edge.
                let start = keyboard.y.floor() - 12.0;
                let travel = y - keyboard.y + 2.0 * element.frame.height;
                (start, (start - travel.ceil()).max(screen.y.floor() + 1.0))
            }
            None if y < screen.y => {
                // Start a quarter down, clear of the status bar, and bring the
                // target to a third of the way down.
                let start = (screen.y + screen.height / 4.0).floor();
                let bottom = snapshot.keyboard.map_or(screen.y + screen.height, |k| k.y);
                let travel = screen.y + screen.height / 3.0 - y;
                (start, (start + travel.ceil()).min(bottom.floor() - 12.0))
            }
            None => break,
        };
        if attempt == 3 || start == end || (keyboard.is_some() && end > start) {
            break;
        }
        device
            .swipe((x as i64, start as i64), (x as i64, end as i64))
            .await?;
        swiped = true;
    }
    Err(DeviceError::Covered)
}

const CHANGE_WINDOW: Duration = Duration::from_secs(2);

/// Whether the elements differ from `before` within the window. A read in
/// flight always finishes, so a slow read cannot end the window unread.
async fn wait_for_change(device: &Device, before: &[Element]) -> crate::device::Result<bool> {
    let deadline = tokio::time::Instant::now() + CHANGE_WINDOW;
    loop {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if device.elements().await? != before {
            return Ok(true);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
    }
}

/// Polls until a dump has the screen frame, which it can lack mid-transition,
/// for example right after launch. The caller's deadline bounds it.
async fn screen_snapshot(
    device: &Device,
) -> crate::device::Result<(Frame, crate::device::Snapshot)> {
    loop {
        let snapshot = device.snapshot().await?;
        if let Some(screen) = snapshot.screen {
            return Ok((screen, snapshot));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Polls until the single match shows the same text in two reads 250 ms
/// apart. A read right after typing can show only part of what was typed.
async fn settled_text(
    device: &Device,
    selector: &Selector,
) -> crate::device::Result<Option<String>> {
    let mut last = find(device, selector, true).await?.text;
    loop {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let now = find(device, selector, true).await?.text;
        if now == last {
            return Ok(now);
        }
        last = now;
    }
}

/// `settled_text` after typing, when the field may be gone for good: a
/// one-time-code page submits itself on the last digit. Without a match it
/// settles on every text field left, since typing can also change the text the
/// selector matched. Returns the match, if there still is one.
async fn typed(device: &Device, selector: &Selector) -> crate::device::Result<Option<Element>> {
    let mut last = None;
    loop {
        let elements = device.elements().await?;
        let field = unique(&elements, selector, true)?;
        let now = match field {
            Some(e) => (true, vec![e.text.clone()]),
            None => {
                let fields = elements.iter().filter(|e| e.editable);
                (false, fields.map(|e| e.text.clone()).collect())
            }
        };
        if last.as_ref() == Some(&now) {
            return Ok(field.cloned());
        }
        last = Some(now);
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Whether `field` shows `text` after the text it held before. That was only a
/// placeholder if it is the field's label now. A password field shows one dot
/// for each character.
fn holds(field: &Element, before: Option<&str>, text: &str) -> bool {
    let before = before.filter(|b| field.label.as_deref() != Some(b));
    (field.text.as_deref())
        .and_then(|shown| shown.strip_prefix(before.unwrap_or_default()))
        .is_some_and(|shown| {
            shown == text
                || shown.chars().all(|c| c == '•') && shown.chars().count() == text.chars().count()
        })
}

/// Deletes what the field shows until a pass changes nothing, which an empty
/// field showing its placeholder also satisfies. The caller's deadline bounds it.
async fn clear(device: &Device, selector: &Selector) -> crate::device::Result<()> {
    let mut previous = None;
    loop {
        let text = settled_text(device, selector).await?;
        if previous.as_ref() == Some(&text) {
            return Ok(());
        }
        device
            .clear_text(text.as_deref().map_or(0, |t| t.chars().count()))
            .await?;
        previous = Some(text);
    }
}

async fn scroll_to(
    device: &Device,
    selector: &Selector,
    direction: Direction,
) -> crate::device::Result<()> {
    let mut previous = None;
    let mut unchanged = false;
    loop {
        let (screen, snapshot) = screen_snapshot(device).await?;
        if let Some(e) = unique(&snapshot.elements, selector, false)?
            && screen.contains_center(e.frame)
        {
            return Ok(());
        }
        let same = previous.as_ref() == Some(&snapshot.elements);
        if same && unchanged {
            return Err(DeviceError::NotFound);
        }
        unchanged = same;
        previous = Some(snapshot.elements);
        // Travel through content is opposite to finger motion.
        let (from, to) = screen.swipe(direction);
        device.swipe(to, from).await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn elements(device: &Device) -> std::result::Result<Vec<Value>, DeviceError> {
    Ok((device.elements().await?)
        .into_iter()
        .map(|e| serde_json::to_value(e).expect("element JSON"))
        .collect())
}

/// Journals protocol events as servers emit them, so waits in any branch see them.
async fn pump(run: &RefCell<Runner>) -> Result<Infallible> {
    while let Some(event) = poll_fn(|cx| run.borrow_mut().registry.events.poll_recv(cx)).await {
        run.borrow_mut().journal.record(event)?;
    }
    // Every sender is gone: the world has no protocol servers.
    std::future::pending().await
}

fn cause(step: &Step) -> Cause<'_> {
    Cause {
        step: Some(&step.id),
        actor: match &step.primitive {
            Primitive::Action(a) => Some(&a.actor),
            _ => None,
        },
    }
}

async fn cancelled(
    rx: &mut watch::Receiver<bool>,
) -> std::result::Result<(), watch::error::RecvError> {
    rx.wait_for(|c| *c).await.map(|_| ())
}

#[cfg(all(test, unix))]
pub(crate) use tests::ui_step_on;
#[cfg(test)]
mod tests;
