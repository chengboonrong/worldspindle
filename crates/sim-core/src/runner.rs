use crate::{
    Error, Report, Result, Status,
    adapters::*,
    journal::{self, Journal},
    protocol,
};
use serde_json::{Value, json};
use sim_spec::*;
use std::{collections::BTreeMap, fs, path::Path, time::Duration};
use tokio::{
    sync::watch,
    time::{Instant, sleep_until},
};

struct Runner {
    registry: Registry,
    journal: Journal,
    report: Report,
    active: Option<(String, ResourceId)>,
    action_outcome: Option<Outcome>,
    cancel: watch::Receiver<bool>,
}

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
        let registry = Registry::new(world);
        let run_id = RunId(format!("run-{}-{}", journal::wall_ns(), std::process::id()));
        let dir = out.join(&run_id.0);
        fs::create_dir_all(out)?;
        fs::create_dir(&dir)?;
        let world_id = world.metadata.id.clone();
        let actor = world.actors.keys().next().expect("validated actor").clone();
        let journal = Journal::new(
            &dir.join("events.sqlite"),
            run_id.clone(),
            world_id.clone(),
            actor,
        )?;
        let adapters: BTreeMap<_, _> = registry
            .devices
            .iter()
            .map(|(id, adapter)| {
                let info = json!({
                    "name": adapter.describe(),
                    "version": env!("CARGO_PKG_VERSION"),
                    "capabilities": adapter.probe_capabilities(),
                    "fidelity": adapter.fidelity()
                });
                (id, info)
            })
            .collect();
        let synthetic = registry
            .devices
            .values()
            .all(|a| a.fidelity() == "synthetic");
        let manifest = json!({"sws_version":"0.1.0","engine":env!("CARGO_PKG_VERSION"),
            "runtime":{"name":"in-process","version":env!("CARGO_PKG_VERSION"),"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"sqlite":rusqlite::version()},
            "adapters":adapters,"world":world,"inputs_sha256":package.hashes,
            "fidelity":if synthetic {"synthetic"} else {"mixed"},"timestamp_unit":"unix_ns"});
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
            action_outcome: None,
            cancel,
        })
    }

    async fn drive(mut self, scenario: &Scenario) -> Result<Report> {
        match self.schedule(scenario).await {
            Ok(s) => self.report.status = s,
            Err(e) => self.error(e),
        }
        self.journal.step = None;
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
            && let Err(e) = self.restore(&handle, true)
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
            if let Err(e) = self.journal.append("cleanup.completed", "engine", record) {
                self.error(e)
            }
        }
        self.report.duration_ms = self.journal.start.elapsed().as_millis() as u64;
        let summary = json!({"status":self.report.status,"errors":self.report.errors});
        if let Err(e) = self.journal.append("run.finished", "engine", summary) {
            self.error(e)
        }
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
                fs::write(self.report.directory.join(&name), raw)?;
                self.report.artifacts.insert(name, sha256(raw));
            }
            self.report.observations.insert(key.clone(), snap.view);
        }
        Ok(())
    }

    async fn schedule(&mut self, scenario: &Scenario) -> Result<Status> {
        self.journal
            .append("run.started", "engine", json!({"scenario":scenario.id}))?;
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
            self.journal
                .append("provision.completed", "engine", record)?;
        }
        let mut verdict = Status::Pass;
        for step in &scenario.steps {
            tokio::task::yield_now().await;
            if *self.cancel.borrow() {
                return Ok(Status::Cancelled);
            }
            self.drain()?;
            self.journal.step = Some(step.id.clone());
            self.journal
                .append("step.started", "engine", json!({"id":step.id}))?;
            self.action_outcome = None;
            let start = Instant::now();
            let timeout = match &step.primitive {
                Primitive::WaitFor(w) => w.timeout_ms,
                Primitive::Action(a) => a.timeout_ms,
                _ => 2000,
            };
            let deadline = start + Duration::from_millis(timeout);
            let mut cancel = self.cancel.clone();
            let result = tokio::select! {
                biased;
                Ok(()) = cancelled(&mut cancel)=>Ok(Status::Cancelled),
                _=sleep_until(deadline)=>Ok(Status::Timeout),
                res=self.execute(step)=>res,
            };
            let mut status = match result {
                Ok(s) => s,
                Err(e) => {
                    self.report.errors.push(format!("{}: {e}", step.id));
                    Status::Error
                }
            };
            if *self.cancel.borrow() {
                status = Status::Cancelled
            } else if matches!(status, Status::Pass | Status::Fail) && Instant::now() >= deadline {
                status = Status::Timeout
            }
            if status == Status::Timeout
                && let Primitive::Action(a) = &step.primitive
            {
                self.journal.append(
                    "action.deadline",
                    "engine",
                    json!({"outcome":Outcome::Timeout}),
                )?;
                self.action_outcome = Some(Outcome::Timeout);
                if a.expect_outcome.allows(Outcome::Timeout) {
                    status = Status::Pass
                }
            }
            let mut rec = json!({
                "id":step.id, "status":status, "duration_us":start.elapsed().as_micros() as u64
            });
            if let Primitive::Action(a) = &step.primitive {
                rec["operation"] = json!(a.operation);
                rec["expected"] = json!(a.expect_outcome);
                rec["outcome"] = json!(self.action_outcome);
                if status == Status::Error
                    && let Some(outcome) = self.action_outcome
                {
                    self.report.errors.push(format!(
                        "{}: unexpected {outcome:?} from {:?}",
                        step.id, a.operation
                    ));
                }
            }
            self.report.steps.push(rec.clone());
            self.journal.append("step.completed", "engine", rec)?;
            match status {
                Status::Pass => (),
                Status::Fail if matches!(step.primitive, Primitive::Assert(_)) => {
                    verdict = Status::Fail
                }
                _ => return Ok(status),
            }
        }
        if verdict == Status::Pass && self.report.assertions.is_empty() {
            return Ok(Status::Inconclusive);
        }
        Ok(verdict)
    }
    async fn execute(&mut self, step: &Step) -> Result<Status> {
        match &step.primitive {
            Primitive::Action(a) => self.action(a).await,
            Primitive::InjectFault(f) => {
                self.registry.execute(&f.resource.0, Request::Inject(f))?;
                self.active = Some((f.id.clone(), f.resource.clone()));
                let record = json!({"id":f.id,"resource":f.resource,"state":"activated","effect":f.effect,"count":f.params.count});
                self.report.faults.push(record.clone());
                self.journal
                    .append("fault.activated", &f.resource.0, record)?;
                Ok(Status::Pass)
            }
            Primitive::Restore(r) => self.restore(&r.fault, false),
            Primitive::WaitFor(w) => loop {
                self.drain()?;
                if self.journal.consume(&w.event, &w.filter)? {
                    self.journal.append(
                        "wait.matched",
                        "engine",
                        json!({"sequence":self.journal.cursor,"event":w.event}),
                    )?;
                    return Ok(Status::Pass);
                }
                // Protocol servers emit concurrently. Without them only cancellation
                // or the step deadline can wake this single-actor scheduler.
                let Some(event) = self.registry.events.recv().await else {
                    return std::future::pending().await;
                };
                self.journal.record(event)?;
            },
            Primitive::Assert(a) => self.assertion(&step.id, a),
        }
    }
    fn restore(&mut self, handle: &str, automatic: bool) -> Result<Status> {
        let (_, resource) = self.active.as_ref().ok_or(AdapterError::Fault)?;
        self.registry
            .execute(&resource.0, Request::Restore(handle))?;
        let verified = self.registry.devices[&resource.0]
            .observe()
            .is_some_and(|s| s.active.is_none());
        let record = json!({"id":handle,"resource":resource,"state":"restored","verified":verified,"automatic":automatic});
        self.report.faults.push(record.clone());
        self.journal.append("fault.restored", &resource.0, record)?;
        if !verified {
            return Err(AdapterError::Fault.into());
        }
        self.active = None;
        Ok(Status::Pass)
    }
    async fn action(&mut self, a: &Action) -> Result<Status> {
        let Reply::Forward(target) = self.registry.execute(&a.actor.0, Request::Action(a))? else {
            return Err(AdapterError::Unsupported.into());
        };
        self.journal.append(
            "action.accepted",
            &a.actor.0,
            json!({"operation":a.operation,"resource":target}),
        )?;
        let outcome = if let Some(addr) = self.registry.endpoint(&target.0) {
            // The resource reports its own side of the exchange as protocol events.
            let outcome = protocol::call(addr, a).await;
            self.drain()?;
            outcome
        } else {
            let Reply::Completed(outcome, event, payload) =
                self.registry.execute(&target.0, Request::Action(a))?
            else {
                return Err(AdapterError::Unsupported.into());
            };
            self.journal.append(event, &target.0, payload)?;
            outcome
        };
        self.action_outcome = Some(outcome);
        self.journal.append(
            "action.completed",
            &a.actor.0,
            json!({"operation":a.operation,"outcome":outcome,"expected":a.expect_outcome}),
        )?;
        Ok(match outcome {
            Outcome::Unsupported => Status::Unsupported,
            Outcome::Cancelled => Status::Cancelled,
            Outcome::PermissionDenied | Outcome::RuntimeUnavailable => Status::Error,
            _ if a.expect_outcome.allows(outcome) => Status::Pass,
            Outcome::Timeout => Status::Timeout,
            Outcome::Error => Status::Error,
            _ => Status::Fail,
        })
    }

    fn assertion(&mut self, id: &CommandId, a: &Assertion) -> Result<Status> {
        let mut rows = if let Some(key) = a.source.strip_prefix("resource:") {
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
        rows.retain(|r| journal::matches(r, &a.filter));
        let field = a.field.as_deref().unwrap_or_default();
        let actual = match a.operator {
            Operator::CountEquals => Some(json!(rows.len())),
            Operator::Equals if rows.len() == 1 => journal::field(&rows[0], field)
                .filter(|v| !v.is_array() && !v.is_object())
                .cloned(),
            Operator::Equals => None,
            Operator::SumEquals => rows
                .iter()
                .try_fold(0i64, |acc, r| {
                    acc.checked_add(journal::field(r, field)?.as_i64()?)
                })
                .map(Value::from),
        };
        let status = match &actual {
            None => Status::Inconclusive,
            Some(v) if v == &a.expected => Status::Pass,
            _ => Status::Fail,
        };
        let rec = json!({"id":id,"assertion":a,"actual":actual,"matches":rows.len(),"status":status,"provenance":a.source});
        self.report.assertions.push(rec.clone());
        self.journal.append("assertion.evaluated", "engine", rec)?;
        Ok(status)
    }
}

async fn cancelled(
    rx: &mut watch::Receiver<bool>,
) -> std::result::Result<(), watch::error::RecvError> {
    rx.wait_for(|c| *c).await.map(|_| ())
}

#[cfg(test)]
mod tests;
