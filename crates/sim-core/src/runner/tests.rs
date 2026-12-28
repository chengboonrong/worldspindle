use super::*;
use crate::device::fake::SLOW_BOOTS;
use rusqlite::Connection;
use tempfile::TempDir;
const CASE: &str = "payment_recovery";

fn package() -> Package {
    load(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/restaurant/world.yaml"
    ))
    .unwrap()
}
fn setup(p: &Package) -> (TempDir, watch::Sender<bool>, Runner) {
    let tmp = tempfile::tempdir().unwrap();
    let (tx, rx) = watch::channel(false);
    let runner = Runner::new(p, &p.scenarios[CASE], tmp.path(), rx).unwrap();
    (tmp, tx, runner)
}
fn steps(p: &mut Package) -> &mut Vec<Step> {
    &mut p.scenarios.get_mut(CASE).unwrap().steps
}
fn wait(event: &str, timeout_ms: u64) -> Step {
    Step {
        id: CommandId("another_wait".into()),
        primitive: Primitive::WaitFor(Wait {
            event: event.into(),
            timeout_ms,
            filter: Filter::new(),
        }),
    }
}
fn assertion(id: &str, field: &str, expected: Value) -> Step {
    Step {
        id: CommandId(id.into()),
        primitive: Primitive::Assert(Assertion {
            timeout_ms: None,
            source: "journal".into(),
            query: None,
            field: Some(field.into()),
            expected,
            operator: Operator::Equals,
            filter: BTreeMap::from([
                ("type".into(), json!("payment.reconciled")),
                ("order_id".into(), json!("ORD-1001")),
            ]),
        }),
    }
}
#[tokio::test]
async fn journal_filters_sqlite_export_and_append_only() {
    let mut p = package();
    steps(&mut p).push(assertion(
        "reconciliation",
        "payload.amount_minor",
        json!(2450),
    ));
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass);
    let db = Connection::open(rep.directory.join("events.sqlite")).unwrap();
    let mut stmt = db
        .prepare("SELECT event FROM events ORDER BY sequence")
        .unwrap();
    let lines = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        lines.join("\n") + "\n",
        fs::read_to_string(rep.directory.join("events.jsonl")).unwrap()
    );
    assert!(db.execute("DELETE FROM events", []).is_err());
    assert!(db.execute("UPDATE events SET event='{}'", []).is_err());
}
#[tokio::test]
async fn sandbox_cannot_capture_another_currency_after_validation() {
    let mut p = package();
    for step in steps(&mut p) {
        if let Primitive::Action(a) = &mut step.primitive {
            a.args.as_mut().unwrap().currency = "USD".into();
        }
    }
    let (_tmp, _tx, r) = setup(&p);
    let report = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_ne!(report.status, Status::Pass);
    assert_eq!(report.observations["payment"]["captures"], json!([]));
}

#[tokio::test]
async fn stale_receipt_cannot_satisfy_second_wait() {
    let mut p = package();
    steps(&mut p).push(wait("printer.receipt_printed", 5));
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Timeout);
    assert_eq!(rep.steps[5]["status"], "PASS");
    assert_eq!(rep.cleanup.len(), 3);
}
async fn cancel_during_wait(p: &Package) -> (TempDir, Report) {
    let (tmp, tx, r) = setup(p);
    let dir = r.report.directory.clone();
    let trigger = async move {
        let db = Connection::open(dir.join("events.sqlite")).unwrap();
        loop {
            let count:i64=db.query_row("SELECT COUNT(*) FROM events WHERE json_extract(event,'$.causation_id')='another_wait'",[],|r|r.get(0)).unwrap();
            if count > 0 {
                tx.send(true).unwrap();
                break;
            }
            tokio::task::yield_now().await;
        }
    };
    let (report, _) = tokio::join!(
        r.drive(&p.scenarios[CASE]),
        tokio::time::timeout(Duration::from_secs(2), trigger)
    );
    (tmp, report.unwrap())
}
#[tokio::test]
async fn cancellation_during_wait_restores_fault() {
    let mut p = package();
    steps(&mut p).insert(1, wait("never", 5000));
    let (_tmp, rep) = cancel_during_wait(&p).await;
    assert_eq!(rep.status, Status::Cancelled);
    assert_eq!(rep.faults[1]["automatic"], true);
    assert_eq!(rep.faults[1]["verified"], true);
    assert_eq!(rep.cleanup.len(), 3);
}
#[tokio::test]
async fn key_conflict_never_creates_another_capture() {
    for expected in [false, true] {
        let mut p = package();
        let Primitive::Action(retry) = &mut steps(&mut p)[3].primitive else {
            panic!()
        };
        retry.args.as_mut().unwrap().amount_minor += 1;
        if expected {
            retry.expect_outcome = Expected::One(Outcome::Error)
        }
        let (_tmp, _tx, r) = setup(&p);
        let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
        assert_eq!(
            rep.status,
            if expected {
                Status::Pass
            } else {
                Status::Error
            }
        );
        assert_eq!(rep.observations["payment"]["total_minor"], 2450);
        if !expected {
            assert_eq!(rep.steps.len(), 4)
        }
    }
}
#[tokio::test]
async fn unexpected_unknown_halts_and_restores() {
    let mut p = package();
    let Primitive::Action(a) = &mut steps(&mut p)[1].primitive else {
        panic!()
    };
    a.expect_outcome = Expected::default();
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Fail);
    assert_eq!(rep.steps.len(), 2);
    assert_eq!(rep.faults[1]["verified"], true);
}
#[tokio::test]
async fn missing_evidence_is_not_success() {
    for empty in [false, true] {
        let mut p = package();
        if empty {
            steps(&mut p).truncate(6)
        } else {
            steps(&mut p).push(assertion("missing", "nonexistent", json!(0)))
        }
        let (_tmp, _tx, r) = setup(&p);
        assert_eq!(
            r.drive(&p.scenarios[CASE]).await.unwrap().status,
            Status::Inconclusive
        );
    }
    for s in [
        Status::Skipped,
        Status::Unsupported,
        Status::Inconclusive,
        Status::Cancelled,
        Status::Error,
        Status::Timeout,
    ] {
        assert_eq!(s.exit_code(), 2)
    }
}

// Test-only adapter failures never become scenario operations.
struct Broken {
    provision: bool,
}
impl Adapter for Broken {
    fn describe(&self) -> &'static str {
        "test"
    }
    fn probe_capabilities(&self) -> &'static [&'static str] {
        &[]
    }
    fn provision(&mut self) -> std::result::Result<(), AdapterError> {
        if self.provision {
            Err(AdapterError::Unavailable("provision".into()))
        } else {
            Ok(())
        }
    }
    fn execute(&mut self, _: Request<'_>) -> std::result::Result<Reply, AdapterError> {
        Err(AdapterError::Unsupported)
    }
    fn observe(&self) -> Option<Snapshot> {
        None
    }
    fn teardown(&mut self) -> std::result::Result<(), AdapterError> {
        Err(AdapterError::Unavailable("cleanup".into()))
    }
}
#[tokio::test]
async fn partial_provisioning_only_releases_owned_resources() {
    let p = package();
    let (_tmp, _tx, mut r) = setup(&p);
    r.registry
        .devices
        .insert("cashier".into(), Box::new(Broken { provision: true }));
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert_eq!(rep.cleanup.len(), 2);
    assert_eq!(rep.cleanup[0]["id"], "printer");
    assert_eq!(rep.cleanup[1]["id"], "payment");
    assert!(rep.steps.is_empty());
}
#[tokio::test]
async fn cleanup_failure_overrides_pass_and_continues() {
    let mut p = package();
    steps(&mut p).retain(|s| {
        s.id.0 != "print_receipt"
            && s.id.0 != "wait_receipt_event"
            && s.id.0 != "assert_single_receipt"
    });
    let (_tmp, _tx, mut r) = setup(&p);
    r.registry
        .devices
        .insert("printer".into(), Box::new(Broken { provision: false }));
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert!(rep.assertions.iter().all(|a| a["status"] == "PASS"));
    assert_eq!(rep.cleanup[1]["quarantined"], true);
    assert_eq!(rep.cleanup[2]["ok"], true);
    let events = fs::read_to_string(rep.directory.join("events.jsonl")).unwrap();
    assert!(events.contains("\"quarantined\":true"));
}

// A server task that runs until the runner stops it, or that has already failed.
struct Server {
    fail: bool,
    alive: std::sync::Arc<()>,
    task: Option<protocol::Task>,
}
impl Adapter for Server {
    fn describe(&self) -> &'static str {
        "test"
    }
    fn probe_capabilities(&self) -> &'static [&'static str] {
        &[]
    }
    fn provision(&mut self) -> std::result::Result<(), AdapterError> {
        let alive = self.alive.clone();
        self.task = Some(if self.fail {
            // A blocking task cannot be aborted once started, so its error must surface.
            let (started, wait) = std::sync::mpsc::channel();
            let task = tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                Err(std::io::Error::other("boom"))
            });
            wait.recv().unwrap();
            task
        } else {
            tokio::spawn(async move {
                let _alive = alive;
                std::future::pending().await
            })
        });
        Ok(())
    }
    fn execute(&mut self, _: Request<'_>) -> std::result::Result<Reply, AdapterError> {
        Err(AdapterError::Unsupported)
    }
    fn observe(&self) -> Option<Snapshot> {
        let serving = std::sync::Arc::strong_count(&self.alive) > 1;
        Some(Snapshot {
            view: json!({ "serving": serving }),
            active: None,
            raw: vec![],
        })
    }
    fn take_task(&mut self) -> Option<protocol::Task> {
        self.task.take()
    }
    fn teardown(&mut self) -> std::result::Result<(), AdapterError> {
        Ok(())
    }
}
#[tokio::test]
async fn servers_stop_before_evidence_and_failures_are_kept() {
    for fail in [false, true] {
        let mut p = package();
        steps(&mut p).retain(|s| {
            ![
                "print_receipt",
                "wait_receipt_event",
                "assert_single_receipt",
            ]
            .contains(&&*s.id.0)
        });
        let (_tmp, _tx, mut r) = setup(&p);
        let server = Server {
            fail,
            alive: Default::default(),
            task: None,
        };
        r.registry
            .devices
            .insert("printer".into(), Box::new(server));
        let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
        assert_eq!(rep.observations["printer"]["serving"], false);
        assert_eq!(rep.cleanup[1]["id"], "printer");
        assert_eq!(rep.cleanup[1]["quarantined"], fail);
        let status = if fail { Status::Error } else { Status::Pass };
        assert_eq!(rep.status, status, "{:?}", rep.errors);
        assert_eq!(rep.errors.iter().any(|e| e.contains("server: boom")), fail);
    }
}

#[tokio::test]
async fn seeded_domain_ids_and_isolated_runs() {
    let mut p = package();
    let tmp = tempfile::tempdir().unwrap();
    let (_tx, rx) = watch::channel(false);
    let first = run(&p, CASE, tmp.path(), rx.clone()).await.unwrap();
    let second = run(&p, CASE, tmp.path(), rx.clone()).await.unwrap();
    assert_ne!(first.run_id, second.run_id);
    assert_eq!(first.observations, second.observations);
    p.world.world.seed += 1;
    let third = run(&p, CASE, tmp.path(), rx).await.unwrap();
    assert_ne!(
        first.observations["payment"]["captures"][0]["transaction_id"],
        third.observations["payment"]["captures"][0]["transaction_id"]
    );
    assert_ne!(
        first.observations["printer"]["receipts"][0]["receipt_id"],
        third.observations["printer"]["receipts"][0]["receipt_id"]
    );
}

fn protocol_world() -> Package {
    load(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/restaurant-protocol/world.yaml"
    ))
    .unwrap()
}
#[tokio::test]
async fn tcp_receipt_only_publishes_the_hash_of_the_masked_artifact() {
    let mut p = protocol_world();
    p.scenarios.get_mut(CASE).unwrap().secrets = vec!["ORD-1001".into()];
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    let raw_hash = sha256(b"\x1b@ORDER ORD-1001\nMYR 24.50\n\n\x1dV\x00");
    let masked = fs::read(rep.directory.join("receipt-1.bin")).unwrap();
    assert_eq!(masked, b"\x1b@ORDER [secret:1]\nMYR 24.50\n\n\x1dV\x00");
    let digest = sha256(&masked);
    assert_eq!(rep.artifacts["receipt-1.bin"], digest);
    let job = events(&rep)
        .into_iter()
        .find(|e| e["type"] == "printer.job_received")
        .unwrap();
    assert_eq!(job["payload"]["sha256"], digest);
    assert_eq!(rep.observations["printer"]["receipts"][0]["sha256"], digest);
    for entry in fs::read_dir(&rep.directory).unwrap() {
        let path = entry.unwrap().path();
        let bytes = fs::read(&path).unwrap();
        assert!(
            !bytes
                .windows(raw_hash.len())
                .any(|w| w == raw_hash.as_bytes()),
            "{}",
            path.display()
        );
    }
}

#[tokio::test]
async fn protocol_world_recovers_over_loopback_and_closes_endpoints() {
    let p = protocol_world();
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(rep.observations["payment"]["total_minor"], 2450);
    assert_eq!(rep.observations["payment_link"]["dropped"], 1);
    assert_eq!(rep.manifest["adapters"]["printer"]["fidelity"], "protocol");
    assert_eq!(
        fs::read(rep.directory.join("receipt-1.bin")).unwrap(),
        b"\x1b@ORDER ORD-1001\nMYR 24.50\n\n\x1dV\x00"
    );
    let events = fs::read_to_string(rep.directory.join("events.jsonl")).unwrap();
    let rows: Vec<Value> = events
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let protocol = |kind: &str| {
        rows.iter()
            .any(|e| e["type"] == kind && e["provenance"]["fidelity"] == "protocol")
    };
    assert!(protocol("proxy.response_dropped") && protocol("printer.job_received"));
    // Server events keep their own time, name no causing step and precede cleanup.
    let cleanup = rows
        .iter()
        .position(|e| e["type"] == "cleanup.completed")
        .unwrap();
    for (i, e) in rows.iter().enumerate() {
        if e["provenance"]["fidelity"] == "protocol" {
            assert!(e["causation_id"].is_null() && i < cleanup, "{e}");
            assert!(
                e["occurred_at"].as_u64() <= e["observed_at"].as_u64(),
                "{e}"
            );
        }
    }
    let endpoints: Vec<std::net::SocketAddr> = rows
        .iter()
        .filter_map(|e| e["payload"]["endpoint"].as_str()?.parse().ok())
        .collect();
    assert_eq!(endpoints.len(), 3);
    for addr in endpoints {
        crate::assert_refused(addr).await;
    }
}
#[tokio::test]
async fn protocol_wait_cannot_reuse_a_consumed_job() {
    let mut p = protocol_world();
    steps(&mut p).push(wait("printer.job_received", 50));
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Timeout);
    assert_eq!(rep.steps[5]["status"], "PASS");
    assert_eq!(rep.cleanup.len(), 4);
    assert!(rep.cleanup.iter().all(|c| c["ok"] == true));
}
#[tokio::test]
async fn dead_upstream_never_passes() {
    let p = protocol_world();
    let (_tmp, _tx, mut r) = setup(&p);
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    crate::assert_refused(closed).await;
    let upstream = protocol::Endpoint::default();
    upstream.set(closed).unwrap();
    let link = protocol::Proxy::new(
        &ResourceId("payment_link".into()),
        &ResourceId("payment".into()),
        upstream,
        Default::default(),
        tokio::sync::mpsc::unbounded_channel().0,
    );
    r.registry
        .devices
        .insert("payment_link".into(), Box::new(link));
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    // A lost link looks like a dropped reply, so only the same-key retry exposes it.
    assert_eq!(rep.status, Status::Fail);
    assert_eq!(rep.steps.len(), 4);
    assert_eq!(rep.steps[3]["outcome"], "outcome_unknown");
    assert_eq!(rep.observations["payment"]["captures"], json!([]));
    assert_eq!(rep.observations["payment_link"]["failed"], 2);
    assert!(rep.cleanup.iter().all(|c| c["ok"] == true));
}
#[tokio::test]
async fn sandbox_fault_behind_the_link_loses_the_reply_upstream() {
    let mut p = protocol_world();
    let Primitive::InjectFault(f) = &mut steps(&mut p)[0].primitive else {
        panic!()
    };
    f.resource = ResourceId("payment".into());
    f.effect = "capture_then_drop_response".into();
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(rep.steps[1]["outcome"], "outcome_unknown");
    assert_eq!(rep.observations["payment"]["total_minor"], 2450);
    let link = &rep.observations["payment_link"];
    assert_eq!([&link["dropped"], &link["forwarded"]], [0, 2]);
}

/// The two-till world with one scenario built from `steps` (JSON is YAML).
fn tills(steps: Value) -> (TempDir, Package) {
    let tmp = tempfile::tempdir().unwrap();
    let world = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/restaurant-tills/world.yaml"
    ))
    .unwrap();
    let (world, _) = world.split_once("scenarios:\n").unwrap();
    let case = json!({"sws_version":"0.1.0","id":CASE,"steps":steps});
    fs::write(
        tmp.path().join("world.yaml"),
        format!("{world}scenarios: [case.yaml]\n"),
    )
    .unwrap();
    fs::write(tmp.path().join("case.yaml"), case.to_string()).unwrap();
    let p = load(tmp.path().join("world.yaml")).unwrap();
    (tmp, p)
}
async fn run_tills(steps: Value) -> (TempDir, Report, Vec<Value>) {
    let (tmp, p) = tills(steps);
    let (_tx, rx) = watch::channel(false);
    let rep = run(&p, CASE, tmp.path(), rx).await.unwrap();
    let events = journal_of(&rep);
    (tmp, rep, events)
}
fn journal_of(rep: &Report) -> Vec<Value> {
    let data = fs::read_to_string(rep.directory.join("events.jsonl")).unwrap();
    data.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}
fn block(on_failure: &str, branches: Value) -> Value {
    json!({"id":"block","parallel":{"on_failure":on_failure,"branches":branches}})
}
fn pay(id: &str, actor: &str, order: &str, expect: &str) -> Value {
    json!({"id":id,"action":{"actor":actor,"operation":"submit_payment","expect_outcome":expect,
        "args":{"order_id":order,"idempotency_key":format!("{order}-key"),"amount_minor":100,"currency":"MYR"}}})
}
fn gate(id: &str, timeout_ms: u64) -> Value {
    json!({"id":id,"barrier":{"name":"met","timeout_ms":timeout_ms}})
}
/// Waits for a capture of `order`.
fn seen(id: &str, order: &str, timeout_ms: u64) -> Value {
    json!({"id":id,"wait_for":{"event":"payment.captured","timeout_ms":timeout_ms,"filter":{"order_id":order}}})
}
fn captures(id: &str, n: u64) -> Value {
    json!({"id":id,"assert":{"source":"resource:payment","query":"captures","operator":"count_equals","expected":n}})
}
fn fault_on(link: &str) -> Value {
    json!({"id":"fault","inject_fault":{"id":"lost_reply","resource":link,"effect":"drop_response"}})
}
fn step<'r>(rep: &'r Report, id: &str) -> &'r Value {
    rep.steps.iter().find(|s| s["id"] == id).unwrap()
}
fn seq(events: &[Value], kind: &str, step: &str) -> i64 {
    let e = events
        .iter()
        .find(|e| e["type"] == kind && e["causation_id"] == step);
    e.unwrap()["sequence"].as_i64().unwrap()
}

#[tokio::test]
async fn branches_run_together_and_name_their_actors() {
    // Each branch waits for the other's capture, so either serial order times out.
    let (_tmp, rep, events) = run_tills(json!([
        block("wait_all", json!([
            {"id":"a","steps":[seen("a_waits","ORD-B",2000), pay("a_pays","till_a","ORD-A","ok")]},
            {"id":"b","steps":[pay("b_pays","till_b","ORD-B","ok"), seen("b_waits","ORD-A",2000)]}
        ])),
        captures("both", 2)
    ]))
    .await;
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(step(&rep, "a_waits")["branch"], "a");
    assert_eq!(
        step(&rep, "block")["branches"],
        json!({"a":"PASS","b":"PASS"})
    );
    for e in &events {
        let actor = &e["actor_id"];
        match e["type"].as_str().unwrap() {
            "action.accepted" | "action.completed" => assert_eq!(actor, &e["provenance"]["source"]),
            "run.started" | "payment.captured" | "barrier.released" => assert!(actor.is_null()),
            _ => (),
        }
    }
    // A sole actor still names every event.
    let (tmp, _tx, r) = setup(&package());
    let rep = r.drive(&package().scenarios[CASE]).await.unwrap();
    assert!(journal_of(&rep).iter().all(|e| e["actor_id"] == "cashier"));
    drop(tmp);
}

#[tokio::test]
async fn one_actor_runs_one_action_at_a_time() {
    let (_tmp, rep, events) = run_tills(json!([
        block(
            "wait_all",
            json!([
                {"id":"a","steps":[pay("first","till_a","ORD-1","ok")]},
                {"id":"b","steps":[pay("second","till_a","ORD-2","ok")]}
            ])
        ),
        captures("both", 2)
    ]))
    .await;
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    let kinds: Vec<_> = (events.iter())
        .filter(|e| e["actor_id"] == "till_a" && e["provenance"]["source"] == "till_a")
        .map(|e| e["type"].as_str().unwrap())
        .collect();
    let pair = ["action.accepted", "action.completed"];
    assert_eq!(kinds, [pair, pair].concat());
}

#[tokio::test]
async fn barrier_holds_parties_until_the_last_arrives() {
    let (_tmp, rep, events) = run_tills(json!([
        block(
            "wait_all",
            json!([
                {"id":"a","steps":[gate("a_at",2000), pay("a_after","till_a","ORD-1","ok")]},
                {"id":"b","steps":[pay("b_before","till_b","ORD-2","ok"), gate("b_at",2000)]}
            ])
        ),
        captures("both", 2)
    ]))
    .await;
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    let released = events
        .iter()
        .find(|e| e["type"] == "barrier.released")
        .unwrap();
    assert_eq!(released["payload"], json!({"name":"met","parties":2}));
    let released = released["sequence"].as_i64().unwrap();
    assert!(seq(&events, "step.started", "a_at") < seq(&events, "step.completed", "b_before"));
    assert!(seq(&events, "step.completed", "b_before") < released);
    assert!(released < seq(&events, "step.started", "a_after"));
}

#[tokio::test]
async fn a_halted_branch_breaks_barriers_and_keeps_the_blame() {
    // Till A's reply is lost, so its `ok` expectation fails before it reaches the barrier.
    let (_tmp, rep, events) = run_tills(json!([
        fault_on("link_a"),
        block(
            "wait_all",
            json!([
                {"id":"b","steps":[gate("b_at",5000)]},
                {"id":"a","steps":[pay("a_pays","till_a","ORD-1","ok"), gate("a_at",5000)]}
            ])
        )
    ]))
    .await;
    assert_eq!(rep.status, Status::Fail);
    assert_eq!(
        step(&rep, "block")["branches"],
        json!({"a":"FAIL","b":"CANCELLED"})
    );
    assert_eq!(step(&rep, "b_at")["status"], "CANCELLED");
    assert!(step(&rep, "b_at")["duration_us"].as_u64().unwrap() < 1_000_000);
    let broken = events
        .iter()
        .find(|e| e["type"] == "barrier.broken")
        .unwrap();
    assert_eq!(broken["payload"], json!({"name":"met","branch":"a"}));
    assert!(rep.faults.last().unwrap()["automatic"] == true);
}

#[tokio::test]
async fn wait_all_runs_every_branch_and_blames_the_first_to_stop() {
    let (_tmp, rep, _) = run_tills(json!([block(
        "wait_all",
        json!([
            {"id":"slow","steps":[seen("never","ORD-0",300)]},
            {"id":"b","steps":[pay("b_pays","till_b","ORD-1","outcome_unknown")]}
        ])
    )]))
    .await;
    assert_eq!(rep.status, Status::Fail);
    assert_eq!(
        step(&rep, "block")["branches"],
        json!({"b":"FAIL","slow":"TIMEOUT"})
    );
}

#[tokio::test]
async fn fail_fast_cancels_running_branches_and_restores_their_fault() {
    let (_tmp, rep, events) = run_tills(json!([block(
        "fail_fast",
        json!([
            {"id":"slow","steps":[fault_on("link_a"), seen("never","ORD-0",5000)]},
            {"id":"b","steps":[pay("b_pays","till_b","ORD-1","outcome_unknown")]}
        ])
    )]))
    .await;
    assert_eq!(rep.status, Status::Fail);
    assert!(rep.duration_ms < 4000);
    assert_eq!(
        step(&rep, "block")["branches"],
        json!({"b":"FAIL","slow":"CANCELLED"})
    );
    assert_eq!(step(&rep, "never")["status"], "CANCELLED");
    assert_eq!(step(&rep, "never")["branch"], "slow");
    assert_eq!(
        seq(&events, "step.completed", "never"),
        seq(&events, "step.completed", "block") - 1
    );
    let restored = rep.faults.last().unwrap();
    assert_eq!(
        (&restored["automatic"], &restored["verified"]),
        (&json!(true), &json!(true))
    );
}

#[tokio::test]
async fn failed_assertions_mark_branches_without_stopping_them() {
    let (_tmp, rep, _) = run_tills(json!([
        block(
            "wait_all",
            json!([
                {"id":"a","steps":[captures("too_early", 5), pay("a_pays","till_a","ORD-1","ok")]},
                {"id":"b","steps":[pay("b_pays","till_b","ORD-2","ok")]}
            ])
        ),
        captures("after", 2)
    ]))
    .await;
    assert_eq!(rep.status, Status::Fail);
    assert_eq!(step(&rep, "a_pays")["status"], "PASS");
    assert_eq!(step(&rep, "after")["status"], "PASS");
    assert_eq!(step(&rep, "block")["status"], "FAIL");
    assert_eq!(
        step(&rep, "block")["branches"],
        json!({"a":"FAIL","b":"PASS"})
    );
}

#[tokio::test]
async fn waits_after_a_block_skip_what_branches_matched() {
    let (_tmp, rep, _) = run_tills(json!([
        block("wait_all", json!([
            {"id":"a","steps":[pay("a_pays","till_a","ORD-1","ok"), seen("a_sees","ORD-1",2000)]},
            {"id":"b","steps":[pay("b_pays","till_b","ORD-2","ok")]}
        ])),
        seen("stale","ORD-1",300)
    ]))
    .await;
    assert_eq!(rep.status, Status::Timeout);
    assert_eq!(step(&rep, "a_sees")["status"], "PASS");
}

#[tokio::test]
async fn cancellation_stops_every_branch() {
    let (tmp, p) = tills(json!([block(
        "wait_all",
        json!([
            {"id":"a","steps":[seen("a_waits","ORD-0",5000)]},
            {"id":"b","steps":[seen("b_waits","ORD-0",5000)]}
        ])
    )]));
    let (tx, rx) = watch::channel(false);
    let trigger = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        tx.send(true).unwrap();
    };
    let (rep, ()) = tokio::join!(run(&p, CASE, tmp.path(), rx), trigger);
    let rep = rep.unwrap();
    assert_eq!(rep.status, Status::Cancelled);
    assert!(rep.duration_ms < 2000);
    assert_eq!(step(&rep, "a_waits")["status"], "CANCELLED");
    assert_eq!(step(&rep, "b_waits")["status"], "CANCELLED");
}

#[cfg(unix)]
pub(crate) async fn ui_step_on(device: Device, steps: &str) -> Status {
    let (_dir, p) = app_world("fake", steps);
    let (_tmp, tx, mut runner) = setup(&p);
    let device = Rc::new(device);
    let ctx = Ctx {
        queues: std::mem::take(&mut runner.queues),
        news: runner.journal.news.clone(),
        device_cancel: &tx,
        devices: RefCell::new(vec![(ActorId("phone".into()), device.clone())]),
        run: &RefCell::new(runner),
    };
    let lane = Lane {
        branch: None,
        cursor: Cell::new(0),
        gates: None,
        current: Cell::new(None),
    };
    let result = ctx.step(&lane, &p.scenarios[CASE].steps[0]).await;
    device.shutdown().await.unwrap();
    result.unwrap().0
}

/// A world with one fake app actor `phone` and the given scenario steps.
fn app_world(avd: &str, steps: &str) -> (TempDir, Package) {
    app_world_with(&[("phone", avd)], steps)
}
fn app_world_with(apps: &[(&str, &str)], steps: &str) -> (TempDir, Package) {
    let tmp = tempfile::tempdir().unwrap();
    let actors: String = apps
        .iter()
        .map(|(id, avd)| {
            format!(
                r#"
  {id}:
    adapter: android-app
    config: {{avd: {avd}, apk: app.apk, package: dev.fake}}"#
            )
        })
        .collect();
    let world = format!(
        r#"sws_version: "0.1.0"
metadata: {{id: fake_app, name: Fake app, version: "0.1.0"}}
world: {{seed: 1, clock: monotonic, isolation: local}}
actors:{actors}
resources: {{}}
scenarios: [case.yaml]
"#
    );
    fs::write(tmp.path().join("world.yaml"), world).unwrap();
    fs::write(tmp.path().join("app.apk"), b"not an apk").unwrap();
    let case = format!("sws_version: \"0.1.0\"\nid: {CASE}\nsteps:\n{steps}");
    fs::write(tmp.path().join("case.yaml"), case).unwrap();
    let p = load(tmp.path().join("world.yaml")).unwrap();
    (tmp, p)
}
const GREET: &str = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: type_name, action: {actor: phone, operation: type_text, selector: {id: name}, text: Ada}}
  - {id: press, action: {actor: phone, operation: tap, selector: {id: greet}}}
  - {id: wait, action: {actor: phone, operation: wait_for_element, selector: {text: "Hello, Ada"}}}
  - {id: shown, assert: {source: "ui:phone", query: elements, filter: {id: greeting}, field: text, operator: equals, expected: "Hello, Ada"}}
"#;
fn events(rep: &Report) -> Vec<Value> {
    fs::read_to_string(rep.directory.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[tokio::test]
async fn app_actor_drives_the_ui_and_asserts_from_its_tree() {
    let (_dir, p) = app_world("fake", GREET);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(rep.assertions[0]["actual"], "Hello, Ada");
    assert_eq!(rep.assertions[0]["provenance"], "ui:phone");
    // Type taps the field first, and each tap hits the element's center.
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", "tap 50 5", "type Ada", "tap 50 25"])
    );
    assert_eq!(rep.cleanup[0]["ok"], true);
    assert_eq!(rep.manifest["fidelity"], "real-runtime");
    assert_eq!(rep.manifest["runtimes"]["phone"]["platform"], "fake");
    assert_eq!(
        rep.observations["phone"]["elements"][2]["text"],
        "Hello, Ada"
    );
    assert_eq!(
        fs::read(rep.directory.join("phone-device.log")).unwrap(),
        b"launch\ntap 50 5\ntype Ada\ntap 50 25\n"
    );
    let lock: Value =
        serde_json::from_slice(&fs::read(rep.directory.join("run.lock.json")).unwrap()).unwrap();
    assert_eq!(lock["manifest"]["runtimes"]["phone"]["platform"], "fake");
    for name in ["phone-screen.png", "phone-ui.json", "phone-device.log"] {
        let bytes = fs::read(rep.directory.join(name)).unwrap();
        assert_eq!(rep.artifacts[name], sha256(&bytes));
        assert_eq!(lock["artifacts"][name], rep.artifacts[name]);
    }
    let ev = events(&rep);
    let accepted: Vec<_> = ev
        .iter()
        .filter(|e| e["type"] == "action.accepted")
        .collect();
    assert_eq!(accepted.len(), 4);
    assert!(accepted.iter().all(|e| e["actor_id"] == "phone"));
    assert_eq!(accepted[1]["payload"]["selector"], json!({"id":"name"}));
    let kinds: Vec<_> = ev.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(kinds[..2], ["run.started", "provision.completed"]);
    assert_eq!(
        kinds[kinds.len() - 2..],
        ["cleanup.completed", "run.finished"]
    );
}

#[tokio::test]
async fn device_log_failure_keeps_screen_and_ui_and_still_shuts_down() {
    let (_dir, p) = app_world("fake-nolog", GREET);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert!(rep.errors.iter().any(|e| e.starts_with("phone logs: ")));
    assert!(!rep.directory.join("phone-device.log").exists());
    assert!(!rep.artifacts.contains_key("phone-device.log"));
    for name in ["phone-screen.png", "phone-ui.json"] {
        let bytes = fs::read(rep.directory.join(name)).unwrap();
        assert_eq!(rep.artifacts[name], sha256(&bytes));
    }
    assert_eq!(rep.cleanup[0]["ok"], true);
}

#[tokio::test]
async fn failed_device_artifact_write_keeps_the_other_artifacts() {
    let (_dir, p) = app_world("fake", GREET);
    let names = ["phone-screen.png", "phone-ui.json", "phone-device.log"];
    for blocked in names {
        let (_tmp, _tx, r) = setup(&p);
        fs::create_dir(r.report.directory.join(blocked)).unwrap();
        let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
        assert_eq!(rep.status, Status::Error);
        assert!(!rep.artifacts.contains_key(blocked));
        if blocked == "phone-device.log" {
            assert!(rep.errors.iter().any(|e| e.starts_with("phone logs: ")));
        }
        for name in names.into_iter().filter(|&name| name != blocked) {
            let bytes = fs::read(rep.directory.join(name)).unwrap();
            assert_eq!(rep.artifacts[name], sha256(&bytes));
        }
        assert_eq!(rep.cleanup[0]["ok"], true);
    }
}

#[tokio::test]
async fn cancellation_skips_device_log_after_launch() {
    let (_dir, mut p) = app_world("fake", GREET);
    steps(&mut p).push(wait("never", 5000));
    let (_tmp, rep) = cancel_during_wait(&p).await;
    assert_eq!(rep.status, Status::Cancelled);
    assert_eq!(rep.cleanup[0]["device"]["log"][0], "launch");
    assert!(!rep.directory.join("phone-device.log").exists());
    assert!(!rep.artifacts.contains_key("phone-device.log"));
}

#[tokio::test]
async fn permissions_are_set_before_each_launch() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app, permissions: {location: deny}}}
  - {id: relaunch, action: {actor: phone, operation: launch_app, permissions: {location: ask}}}
  - {id: plain, action: {actor: phone, operation: launch_app}}
  - {id: up, assert: {source: "ui:phone", query: elements, filter: {id: greet}, operator: count_equals, expected: 1}}
"#;
    let (_dir, p) = app_world("fake", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!([
            "permit Location Deny",
            "launch",
            "permit Location Ask",
            "launch",
            "launch"
        ])
    );
    let accepted: Vec<_> = events(&rep)
        .into_iter()
        .filter(|e| e["type"] == "action.accepted")
        .collect();
    assert_eq!(
        accepted[0]["payload"]["permissions"],
        json!({"location":"deny"})
    );
    // Launches without permissions journal exactly as before.
    assert_eq!(
        accepted[2]["payload"],
        json!({"operation":"launch_app","selector":null})
    );
}

#[tokio::test]
async fn a_permission_the_app_does_not_request_stops_the_launch() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app, permissions: {location: allow, camera: allow}}}
  - {id: up, assert: {source: "ui:phone", query: elements, filter: {id: greet}, operator: count_equals, expected: 1}}
"#;
    let (_dir, p) = app_world("fake", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert_eq!(step(&rep, "launch")["outcome"], "runtime_unavailable");
    assert!(
        rep.errors
            .iter()
            .any(|e| e.contains("does not request Camera")),
        "{:?}",
        rep.errors
    );
    // Location was set, then camera failed, and the app never started.
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["permit Location Allow"])
    );
}

#[tokio::test]
async fn scroll_to_swipes_up_until_an_offscreen_row_is_visible() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: present, assert: {source: "ui:phone", query: elements, filter: {id: row-25}, operator: count_equals, expected: 1}}
  - {id: scroll, action: {actor: phone, operation: scroll_to, selector: {id: row-25}, direction: down, timeout_ms: 30000}}
"#;
    let (_dir, p) = app_world("fake-list", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(step(&rep, "scroll")["outcome"], "ok");
    // The row's centre starts at 610 and moves up 120 per swipe.
    let up = "swipe 50 160 50 40";
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", up, up, up, up])
    );
    let accepted: Vec<_> = events(&rep)
        .into_iter()
        .filter(|e| e["type"] == "action.accepted")
        .collect();
    assert_eq!(
        accepted[0]["payload"],
        json!({"operation":"launch_app","selector":null})
    );
    assert_eq!(accepted[1]["payload"]["direction"], "down");
}

#[tokio::test]
async fn scroll_to_stops_after_two_unchanged_swipes() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: absent, action: {actor: phone, operation: scroll_to, selector: {id: row-99}, direction: down, timeout_ms: 30000}}
"#;
    let (_dir, p) = app_world("fake-list", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert_eq!(rep.steps[1]["outcome"], "error");
    assert!(rep.errors.iter().any(|e| e.contains("end of the content")));
    assert!(rep.duration_ms < 15000);
    // Launch, five swipes to the bottom, then two without movement.
    assert_eq!(rep.cleanup[0]["device"]["log"].as_array().unwrap().len(), 8);
}

#[tokio::test]
async fn expected_scroll_miss_passes_without_errors() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: absent, action: {actor: phone, operation: scroll_to, selector: {id: row-99}, direction: up, timeout_ms: 30000, expect_outcome: error}}
  - {id: count, assert: {source: "ui:phone", query: elements, filter: {id: row-99}, operator: count_equals, expected: 0}}
"#;
    let (_dir, p) = app_world("fake-list", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(rep.steps[1]["outcome"], "error");
    assert!(rep.errors.is_empty());
    let down = "swipe 50 40 50 160";
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", down, down])
    );
}

#[tokio::test]
async fn swipe_uses_the_element_or_screen_frame() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: button, action: {actor: phone, operation: swipe, selector: {id: greet}, direction: left}}
  - {id: screen, action: {actor: phone, operation: swipe, direction: down}}
  - {id: count, assert: {source: "ui:phone", query: elements, filter: {id: greet}, operator: count_equals, expected: 1}}
"#;
    let (_dir, p) = app_world("fake", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", "swipe 80 25 20 25", "swipe 50 40 50 160"])
    );
}

#[tokio::test]
async fn swipe_and_scroll_reject_ambiguous_targets() {
    for op in ["swipe", "scroll_to"] {
        let steps = format!("
  - {{id: launch, action: {{actor: phone, operation: launch_app}}}}
  - {{id: move, action: {{actor: phone, operation: {op}, selector: {{id: greet}}, direction: down}}}}
");
        let (_dir, p) = app_world("fake-twin", &steps);
        let (_tmp, _tx, r) = setup(&p);
        let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
        assert_eq!(rep.status, Status::Error);
        assert_eq!(rep.steps[1]["outcome"], "error");
        assert!(rep.errors.iter().any(|e| e.contains("matches 2 elements")));
        assert_eq!(rep.cleanup[0]["device"]["log"], json!(["launch"]));
    }
}

#[tokio::test]
async fn swipe_waits_for_a_missing_target_without_moving() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: absent, action: {actor: phone, operation: swipe, selector: {id: missing}, direction: left, timeout_ms: 100}}
"#;
    let (_dir, p) = app_world("fake", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Timeout);
    assert_eq!(rep.steps[1]["outcome"], "timeout");
    assert_eq!(rep.cleanup[0]["device"]["log"], json!(["launch"]));
}

#[tokio::test]
async fn a_missing_screen_frame_only_holds_back_screen_gestures() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: wait, action: {actor: phone, operation: wait_for_element, selector: {id: name}, timeout_ms: 1000}}
  - {id: tap, action: {actor: phone, operation: tap, selector: {id: greet}, timeout_ms: 1000}}
  - {id: element, action: {actor: phone, operation: swipe, selector: {id: greet}, direction: left, timeout_ms: 1000}}
  - {id: screen, action: {actor: phone, operation: swipe, direction: down, timeout_ms: 300, expect_outcome: timeout}}
  - {id: scroll, action: {actor: phone, operation: scroll_to, selector: {id: name}, direction: down, timeout_ms: 300, expect_outcome: timeout}}
  - {id: count, assert: {source: "ui:phone", query: elements, filter: {id: greet}, operator: count_equals, expected: 1}}
"#;
    let (_dir, p) = app_world("fake-noscreen", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    for (i, outcome) in ["ok", "ok", "ok", "ok", "timeout", "timeout"]
        .iter()
        .enumerate()
    {
        assert_eq!(rep.steps[i]["outcome"], *outcome, "step {i}");
    }
    // The screen gestures kept polling instead of swiping a guessed frame.
    let log = rep.cleanup[0]["device"]["log"].as_array().unwrap();
    assert_eq!(log.last().unwrap(), "swipe 80 25 20 25", "{log:?}");
}

#[tokio::test]
async fn scroll_deadline_includes_settling() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: scroll, action: {actor: phone, operation: scroll_to, selector: {id: row-25}, direction: down, timeout_ms: 100}}
"#;
    let (_dir, p) = app_world("fake-list", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Timeout);
    assert_eq!(rep.steps[1]["outcome"], "timeout");
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", "swipe 50 160 50 40"])
    );
}

// The `city` step waits 1.5 s by design inside its 2 s default timeout. Paused
// time measures that budget against the runner's waits, not the host's speed.
#[tokio::test(start_paused = true)]
async fn typing_scrolls_a_covered_field_above_the_keyboard() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: name, action: {actor: phone, operation: type_text, selector: {id: name}, text: Ada}}
  - {id: city, action: {actor: phone, operation: type_text, selector: {id: city}, text: Paris}}
  - {id: shown, assert: {source: "ui:phone", query: elements, filter: {id: city}, field: text, operator: equals, expected: Paris}}
  - {id: kept, assert: {source: "ui:phone", query: elements, filter: {id: name}, field: text, operator: equals, expected: Ada}}
"#;
    let (_dir, p) = app_world("fake-keyboard", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    // The keyboard hides the field from the tree, so the swipe is the
    // keyboard's height, which brings the centre to 85.
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!([
            "launch",
            "tap 50 5",
            "type Ada",
            "swipe 50 108 50 28",
            "tap 50 85",
            "type Paris"
        ])
    );
}

#[tokio::test]
async fn an_overshot_field_is_brought_back_on_screen_before_the_tap() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: name, action: {actor: phone, operation: type_text, selector: {id: name}, text: Ada}}
  - {id: city, action: {actor: phone, operation: type_text, selector: {id: city}, text: Paris, timeout_ms: 10000}}
  - {id: shown, assert: {source: "ui:phone", query: elements, filter: {id: city}, field: text, operator: equals, expected: Paris}}
  - {id: kept, assert: {source: "ui:phone", query: elements, filter: {id: name}, field: text, operator: equals, expected: Ada}}
"#;
    let (_dir, p) = app_world("fake-overshoot", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    let log = rep.cleanup[0]["device"]["log"].as_array().unwrap();
    // Up past the top, then back down into view.
    let swipes: Vec<_> = log
        .iter()
        .filter(|l| l.as_str().unwrap().starts_with("swipe"))
        .collect();
    assert_eq!(swipes.len(), 2, "{log:?}");
    let tap = log
        .iter()
        .rev()
        .find(|l| l.as_str().unwrap().starts_with("tap"))
        .unwrap();
    let y: i64 = tap
        .as_str()
        .unwrap()
        .rsplit(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!((0..120).contains(&y), "{log:?}");
}

#[tokio::test]
async fn a_pinned_field_errors_after_three_swipes_without_tapping() {
    for action in ["tap", "clear_text", "type_text, text: Paris"] {
        let steps = format!(
            r#"
  - {{id: launch, action: {{actor: phone, operation: launch_app}}}}
  - {{id: focus, action: {{actor: phone, operation: tap, selector: {{id: name}}}}}}
  - {{id: city, action: {{actor: phone, operation: {action}, selector: {{id: city}}, timeout_ms: 10000}}}}
"#
        );
        let (_dir, p) = app_world("fake-pinned", &steps);
        let (_tmp, _tx, r) = setup(&p);
        let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
        assert_eq!(rep.status, Status::Error);
        assert_eq!(step(&rep, "city")["outcome"], "error");
        assert!(
            rep.errors
                .iter()
                .any(|e| e == "phone: the element is under the on-screen keyboard, or not above it"),
            "{:?}",
            rep.errors
        );
        // The keyboard hides the field, so each swipe is the keyboard's height.
        let up = "swipe 50 108 50 28";
        assert_eq!(
            rep.cleanup[0]["device"]["log"],
            json!(["launch", "tap 50 5", up, up, up])
        );
    }
}

#[tokio::test]
async fn a_field_above_the_open_keyboard_needs_no_swipe() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: focus, action: {actor: phone, operation: tap, selector: {id: name}}}
  - {id: type, action: {actor: phone, operation: type_text, selector: {id: name}, text: Ada}}
  - {id: shown, assert: {source: "ui:phone", query: elements, filter: {id: name}, field: text, operator: equals, expected: Ada}}
"#;
    let (_dir, p) = app_world("fake-keyboard", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", "tap 50 5", "tap 50 5", "type Ada"])
    );
}

#[tokio::test]
async fn clear_text_empties_the_field_wherever_the_cursor_is() {
    // The fake puts the cursor at the start on every tap, so backspaces alone
    // would leave "Ada" in place.
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: type, action: {actor: phone, operation: type_text, selector: {id: name}, text: Ada}}
  - {id: clear, action: {actor: phone, operation: clear_text, selector: {id: name}}}
  - {id: again, action: {actor: phone, operation: clear_text, selector: {id: name}}}
  - {id: retype, action: {actor: phone, operation: type_text, selector: {id: name}, text: Bob}}
  - {id: greet, action: {actor: phone, operation: tap, selector: {id: greet}}}
  - {id: name, assert: {source: "ui:phone", query: elements, filter: {id: name}, field: text, operator: equals, expected: Bob}}
  - {id: shown, assert: {source: "ui:phone", query: elements, filter: {id: greeting}, field: text, operator: equals, expected: "Hello, Bob"}}
"#;
    let (_dir, p) = app_world("fake", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!([
            "launch",
            "tap 50 5",
            "type Ada",
            "tap 50 5",
            "clear 3",
            "clear 0",
            "tap 50 5",
            "clear 0",
            "tap 50 5",
            "type Bob",
            "tap 50 25"
        ])
    );
}

#[tokio::test]
async fn clear_text_counts_from_a_settled_read() {
    // The tree shows part of the name for three reads after typing, like the stale read
    // that left "Ada " in a live iOS run.
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: type, action: {actor: phone, operation: type_text, selector: {id: name}, text: Ada Lovelace}}
  - {id: clear, action: {actor: phone, operation: clear_text, selector: {id: name}}}
  - {id: retype, action: {actor: phone, operation: type_text, selector: {id: name}, text: Bob}}
  - {id: greet, action: {actor: phone, operation: tap, selector: {id: greet}}}
  - {id: shown, assert: {source: "ui:phone", query: elements, filter: {id: greeting}, field: text, operator: equals, expected: "Hello, Bob"}}
"#;
    let (_dir, p) = app_world("fake-lag", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    let log = rep.cleanup[0]["device"]["log"].as_array().unwrap();
    assert!(log.contains(&json!("clear 12")), "{log:?}");
}

#[tokio::test]
async fn typing_settles_when_it_changes_the_text_the_selector_matched() {
    // "Ada" no longer matches once typed into, but the field is still there and still filling.
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: first, action: {actor: phone, operation: type_text, selector: {id: name}, text: Ada}}
  - {id: more, action: {actor: phone, operation: type_text, selector: {text: Ada}, text: "Bob "}}
  - {id: full, assert: {source: "ui:phone", query: elements, filter: {id: name}, field: text, operator: equals, expected: Bob Ada}}
"#;
    let (_dir, p) = app_world("fake-lag", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.assertions);
}

#[tokio::test]
async fn typing_ends_when_the_app_submits_and_leaves() {
    // A one-time-code page submits on the last digit and takes its field away.
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: code, action: {actor: phone, operation: type_text, selector: {id: name}, text: "123456", timeout_ms: 3000}}
  - {id: gone, assert: {source: "ui:phone", query: elements, filter: {id: name}, operator: count_equals, expected: 0}}
  - {id: again, action: {actor: phone, operation: type_text, selector: {id: name}, text: "1", timeout_ms: 1000}}
"#;
    let (_dir, p) = app_world("fake-submit", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.steps[1]["status"], "PASS", "{:?}", rep.steps);
    assert_eq!(rep.assertions[0]["status"], "PASS", "{:?}", rep.assertions);
    // A field that is missing before typing is still a timeout, and nothing is typed.
    assert_eq!(rep.status, Status::Timeout);
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", "tap 50 5", "type 123456"])
    );
}

#[tokio::test]
async fn a_keyboard_stall_passes_only_when_the_field_shows_the_text() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: name, action: {actor: phone, operation: type_text, selector: {id: name}, text: Ada, timeout_ms: 3000}}
  - {id: shown, assert: {source: "ui:phone", query: elements, filter: {id: name}, field: text, operator: equals, expected: Ada}}
"#;
    for (kind, status) in [
        ("fake", Status::Pass),
        ("fake-stall", Status::Pass),
        ("fake-stuck", Status::Error),
        ("fake-frozen", Status::Error),
    ] {
        let (_dir, p) = app_world(kind, steps);
        let (_tmp, _tx, r) = setup(&p);
        let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
        assert_eq!(rep.status, status, "{kind}: {:?}", rep.errors);
        let stalled = (rep.errors.iter()).any(|e| e.contains("the keyboard stalled"));
        assert_eq!(stalled, status == Status::Error, "{:?}", rep.errors);
        let completed = events(&rep)
            .into_iter()
            .find(|e| e["type"] == "action.completed" && e["causation_id"] == "name")
            .unwrap();
        assert_eq!(
            completed["payload"].get("keyboard_stalled").is_some(),
            kind != "fake"
        );
    }
}

#[tokio::test]
async fn a_keyboard_stall_fails_when_the_old_value_or_the_field_is_lost() {
    // The field shows just `x` after `Ada`. The text selector finds it no more.
    for selector in ["id: name", "text: Ada"] {
        let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: name, action: {actor: phone, operation: type_text, selector: {id: name}, text: Ada, timeout_ms: 3000}}
  - {id: more, action: {actor: phone, operation: type_text, selector: {SELECTOR}, text: x, timeout_ms: 3000}}
"#
        .replace("SELECTOR", selector);
        let (_dir, p) = app_world("fake-lossy", &steps);
        let (_tmp, _tx, r) = setup(&p);
        let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
        assert_eq!(rep.steps[1]["status"], "PASS", "{:?}", rep.errors);
        assert_eq!(rep.steps[2]["status"], "ERROR", "{selector}");
        assert!(rep.errors[0].contains("the keyboard stalled"));
    }
}

#[test]
fn holds_accepts_only_the_text_after_what_the_field_held_before() {
    let holds = |shown: &str, before| {
        let field = Element {
            id: None,
            text: Some(shown.to_owned()),
            label: Some("Name".into()),
            editable: true,
            enabled: true,
            frame: Frame {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
        };
        holds(&field, before, "Ada")
    };
    assert!(holds("Ada", None));
    assert!(holds("Ada", Some("Name")), "that was the placeholder");
    assert!(holds("Bo Ada", Some("Bo ")));
    assert!(holds("•••", None));
    assert!(holds("•••••", Some("••")));
    assert!(!holds("Ada", Some("B")), "typing again deleted the B");
    assert!(!holds("AAda", None));
    assert!(!holds("Bo AAda", Some("Bo ")));
    assert!(!holds("••••", None));
    assert!(!holds("", None));
}

#[tokio::test]
async fn press_back_reaches_the_app() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: back, action: {actor: phone, operation: press_back}}
  - {id: shown, assert: {source: "ui:phone", query: elements, filter: {id: greeting}, field: text, operator: equals, expected: Back pressed}}
"#;
    let (_dir, p) = app_world("fake", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(rep.cleanup[0]["device"]["log"], json!(["launch", "back"]));
    let caps = &rep.manifest["adapters"]["phone"]["capabilities"];
    assert!(
        caps.as_array().unwrap().contains(&json!("press_back")),
        "{caps}"
    );
}

#[tokio::test]
async fn clear_text_rejects_an_ambiguous_target() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: clear, action: {actor: phone, operation: clear_text, selector: {id: name}}}
"#;
    let (_dir, p) = app_world("fake-twin-field", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert_eq!(rep.steps[1]["outcome"], "error");
    assert_eq!(rep.cleanup[0]["device"]["log"], json!(["launch"]));
}

#[tokio::test]
async fn missing_elements_time_out_unless_expected() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: absent, action: {actor: phone, operation: wait_for_element, selector: {text: Nope}, timeout_ms: 300}}
"#;
    let (_dir, p) = app_world("fake", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Timeout);
    assert_eq!(rep.steps[1]["outcome"], "timeout");
    assert_eq!(rep.cleanup[0]["ok"], true, "devices stop after a halt");

    let expected = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: absent, action: {actor: phone, operation: wait_for_element, selector: {text: Nope}, timeout_ms: 300, expect_outcome: timeout}}
  - {id: count, assert: {source: "ui:phone", query: elements, filter: {id: greet}, operator: count_equals, expected: 1}}
"#;
    let (_dir, p) = app_world("fake", expected);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
}

#[tokio::test]
async fn ambiguous_selectors_are_errors_not_guesses() {
    let (_dir, p) = app_world("fake-twin", GREET);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert_eq!(rep.steps[2]["id"], "press");
    assert_eq!(rep.steps[2]["outcome"], "error");
    assert!(
        rep.errors.iter().any(|e| e.contains("matches 2 elements")),
        "{:?}",
        rep.errors
    );
    let log = &rep.cleanup[0]["device"]["log"];
    assert_eq!(
        log.as_array().unwrap().len(),
        3,
        "no tap after the ambiguous match: {log}"
    );
}

fn boot_world(phone: &str, tablet: &str, watch: &str) -> (TempDir, Package) {
    app_world_with(
        &[("phone", phone), ("tablet", tablet), ("watch", watch)],
        GREET,
    )
}

fn assert_released(rep: &Report, ids: &[&str]) {
    assert_eq!(rep.cleanup.len(), ids.len());
    for (record, id) in rep.cleanup.iter().zip(ids) {
        assert_eq!(record["id"], *id);
        assert_eq!(record["ok"], true);
        assert_eq!(record["quarantined"], false);
        assert!(record["device"]["log"].is_array());
    }
}

#[tokio::test]
async fn boots_overlap() {
    let (_dir, p) = boot_world("fake-slow", "fake-slow", "fake-slow");
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(SLOW_BOOTS.get(), (0, 3, 0));
}

#[tokio::test]
async fn failed_boot_cancels_siblings() {
    let (_dir, p) = boot_world("fake-slow", "fake-noboot", "fake-slow");
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert_eq!(
        rep.errors,
        ["adapter: tablet: boot did not finish within boot_timeout_ms"]
    );
    assert_eq!(SLOW_BOOTS.get().2, 2);
    let ev = events(&rep);
    let failed: Vec<_> = ev
        .iter()
        .filter(|e| e["type"] == "provision.failed")
        .map(|e| &e["payload"])
        .collect();
    assert_eq!(
        failed,
        [
            &json!({"id":"phone","error":"cancelled after tablet failed to boot"}),
            &json!({"id":"tablet","error":"boot did not finish within boot_timeout_ms"}),
            &json!({"id":"watch","error":"cancelled after tablet failed to boot"}),
        ]
    );
}

#[tokio::test]
async fn run_cancel_during_boot_journals_no_failures() {
    let (_dir, p) = boot_world("fake-slow", "fake-slow", "fake-slow");
    let (_tmp, tx, r) = setup(&p);
    let (rep, ()) = tokio::join!(biased;
        r.drive(&p.scenarios[CASE]),
        async { tx.send(true).unwrap() }
    );
    let rep = rep.unwrap();
    assert_eq!(rep.status, Status::Cancelled);
    assert_eq!(SLOW_BOOTS.get(), (0, 3, 3));
    assert!(!events(&rep).iter().any(|e| e["type"] == "provision.failed"));
}

#[tokio::test]
async fn boots_record_actor_order_even_when_the_first_finishes_last() {
    let (_dir, p) = boot_world("fake-slow", "fake", "fake");
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass);
    let ev = events(&rep);
    let ids: Vec<_> = ev
        .iter()
        .filter(|e| e["type"] == "provision.completed")
        .map(|e| e["payload"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["phone", "tablet", "watch"]);
    assert_released(&rep, &["watch", "tablet", "phone"]);
}

#[tokio::test]
async fn boots_keep_both_successes_across_a_failure() {
    let (_dir, p) = boot_world("fake", "fake-slow-noboot", "fake");
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert_eq!(
        rep.errors,
        ["adapter: tablet: boot did not finish within boot_timeout_ms"]
    );
    assert!(rep.steps.is_empty());
    assert_eq!(
        rep.manifest["runtimes"],
        json!({"phone":{"platform":"fake"},"watch":{"platform":"fake"}})
    );
    assert!(rep.artifacts.contains_key("phone-device.log"));
    assert!(rep.artifacts.contains_key("watch-device.log"));
    assert_released(&rep, &["watch", "phone"]);
}

#[tokio::test]
async fn boots_journal_every_failure_and_report_the_first_actor() {
    let (_dir, p) = boot_world("fake-noboot", "fake-noboot", "fake");
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert_eq!(
        rep.errors,
        ["adapter: phone: boot did not finish within boot_timeout_ms"]
    );
    let ev = events(&rep);
    let failed: Vec<_> = ev
        .iter()
        .filter(|e| e["type"] == "provision.failed")
        .map(|e| e["payload"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(failed, ["phone", "tablet"]);
    assert_released(&rep, &["watch"]);
}

#[tokio::test]
async fn a_sibling_leaking_on_cancel_does_not_replace_the_real_boot_error() {
    let (_dir, p) = boot_world("fake-slow-leak", "fake-noboot", "fake-slow");
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert_eq!(
        rep.errors,
        ["adapter: tablet: boot did not finish within boot_timeout_ms"]
    );
    assert_eq!(rep.cleanup[0]["id"], "phone");
    assert_eq!(rep.cleanup[0]["quarantined"], true);
    let ev = events(&rep);
    let failed: Vec<_> = ev
        .iter()
        .filter(|e| e["type"] == "provision.failed")
        .map(|e| &e["payload"])
        .collect();
    assert_eq!(
        failed,
        [
            &json!({"id":"phone","error":"cancelled after tablet failed to boot; cleanup failed: delete: busy"}),
            &json!({"id":"tablet","error":"boot did not finish within boot_timeout_ms"}),
            &json!({"id":"watch","error":"cancelled after tablet failed to boot"}),
        ]
    );
}

#[tokio::test]
async fn boots_quarantine_a_leak_and_cancel_slow_siblings() {
    let (_dir, p) = boot_world("fake-slow", "fake-leak", "fake-slow");
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert_eq!(rep.cleanup[0]["id"], "tablet");
    assert_eq!(rep.cleanup[0]["quarantined"], true);
    assert_eq!(rep.cleanup[0]["error"], "delete: busy");
    assert_eq!(SLOW_BOOTS.get().2, 2);
    let ev = events(&rep);
    let lifecycle: Vec<_> = ev[1..ev.len() - 1]
        .iter()
        .map(|e| {
            (
                e["type"].as_str().unwrap(),
                e["payload"]["id"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        lifecycle,
        [
            ("provision.failed", "phone"),
            ("cleanup.completed", "tablet"),
            ("provision.failed", "tablet"),
            ("provision.failed", "watch"),
        ]
    );
}

#[tokio::test]
async fn boots_skip_every_actor_if_already_cancelled() {
    let (_dir, p) = boot_world("fake", "fake-leak", "fake-slow");
    let (_tmp, tx, r) = setup(&p);
    tx.send(true).unwrap();
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Cancelled);
    assert!(rep.cleanup.is_empty());
    assert!(rep.steps.is_empty());
    assert!(rep.manifest.get("runtimes").is_none());
    assert_eq!(events(&rep).len(), 2);
}

#[tokio::test]
async fn boots_release_successes_on_cancellation_and_never_hide_a_leak() {
    for (kind, status) in [
        ("fake-slow", Status::Cancelled),
        ("fake-noboot", Status::Cancelled),
        ("fake-leak", Status::Error),
    ] {
        let (_dir, p) = boot_world("fake-slow", kind, "fake");
        let (_tmp, tx, r) = setup(&p);
        // Cancel after the first poll, with the phone pending and watch ready.
        let (rep, ()) = tokio::join!(biased;
            r.drive(&p.scenarios[CASE]),
            async { tx.send(true).unwrap() }
        );
        let rep = rep.unwrap();
        assert_eq!(rep.status, status);
        assert!(rep.steps.is_empty());
        if status == Status::Error {
            assert_eq!(rep.cleanup.len(), 2);
            assert_eq!(rep.cleanup[0]["id"], "tablet");
            assert_eq!(rep.cleanup[0]["quarantined"], true);
            assert!(rep.errors[0].contains("tablet: cancelled; cleanup failed"));
            assert_eq!(rep.cleanup[1]["id"], "watch");
            assert_eq!(rep.cleanup[1]["ok"], true);
        } else {
            assert_released(&rep, &["watch"]);
        }
    }
}

#[tokio::test]
async fn boots_release_every_success_even_if_journaling_fails() {
    let (_dir, p) = boot_world("fake", "fake", "fake");
    let (_tmp, _tx, r) = setup(&p);
    Connection::open(r.report.directory.join("events.sqlite"))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_boot BEFORE INSERT ON events
             WHEN json_extract(NEW.event, '$.type') = 'provision.completed'
             BEGIN SELECT RAISE(ABORT, 'boot journal failure'); END;",
        )
        .unwrap();
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert!(rep.errors[0].contains("boot journal failure"));
    assert_released(&rep, &["watch", "tablet", "phone"]);
}

#[tokio::test]
async fn failed_boot_runs_no_step() {
    let (_dir, p) = app_world("fake-noboot", GREET);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert!(rep.steps.is_empty());
    assert!(
        rep.cleanup.is_empty(),
        "nothing booted, so nothing to release"
    );
    let ev = events(&rep);
    let failed = ev.iter().find(|e| e["type"] == "provision.failed").unwrap();
    assert_eq!(failed["payload"]["id"], "phone");
    assert!(!ev.iter().any(|e| e["type"] == "step.started"));
}

#[tokio::test]
async fn a_device_that_will_not_stop_is_quarantined() {
    let (_dir, p) = app_world("fake-stuck", GREET);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(
        rep.status,
        Status::Error,
        "a passing scenario cannot hide a leak"
    );
    assert_eq!(rep.cleanup[0]["quarantined"], true);
    assert!(rep.errors.iter().any(|e| e.contains("phone cleanup")));
    // Repeated reads are reported even when shutdown fails.
    assert_eq!(rep.cleanup[0]["screen_read_retries"], json!(["stalled"]));
}

#[tokio::test]
async fn devices_stop_before_resources() {
    let tmp = tempfile::tempdir().unwrap();
    let world = include_str!("../../../../examples/restaurant/world.yaml").replace(
        "resources:",
        "  phone:\n    adapter: android-app\n    config: {avd: fake, apk: app.apk, package: dev.fake}\nresources:",
    );
    fs::write(tmp.path().join("world.yaml"), world).unwrap();
    fs::write(tmp.path().join("app.apk"), b"x").unwrap();
    let scenarios = tmp.path().join("scenarios");
    fs::create_dir(&scenarios).unwrap();
    for name in ["payment_recovery", "payment_duplicate_negative"] {
        let src = format!(
            "{}/../../examples/restaurant/scenarios/{name}.yaml",
            env!("CARGO_MANIFEST_DIR")
        );
        fs::copy(src, scenarios.join(format!("{name}.yaml"))).unwrap();
    }
    let p = load(tmp.path().join("world.yaml")).unwrap();
    let (_out, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    let order: Vec<_> = rep
        .cleanup
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(order, ["phone", "cashier", "printer", "payment"]);
    assert_eq!(rep.manifest["fidelity"], "mixed");
}

#[tokio::test]
async fn a_boot_that_cannot_clean_up_is_quarantined_even_when_cancelled() {
    let (_dir, p) = app_world("fake-leak", GREET);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    assert!(rep.steps.is_empty());
    assert_eq!(rep.cleanup[0]["quarantined"], true);
    assert_eq!(rep.cleanup[0]["error"], "delete: busy");
}

#[tokio::test]
async fn expected_ambiguity_passes_without_errors() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: press, action: {actor: phone, operation: tap, selector: {id: greet}, expect_outcome: error}}
  - {id: count, assert: {source: "ui:phone", query: elements, filter: {id: greet}, operator: count_equals, expected: 2}}
"#;
    let (_dir, p) = app_world("fake-twin", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass);
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
}

async fn tap_greet(kind: &str, options: &str) -> (Report, Option<Value>) {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: press, action: {actor: phone, operation: tap, selector: {id: greet}OPTIONS}}
  - {id: shown, assert: {source: "ui:phone", query: elements, filter: {id: greeting, text: "Hello, "}, operator: count_equals, expected: COUNT}}
"#
    .replace("OPTIONS", options)
    .replace("COUNT", if kind == "fake-dead" { "0" } else { "1" });
    let (_dir, p) = app_world(kind, &steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    let completed = events(&rep)
        .into_iter()
        .find(|e| e["type"] == "action.completed" && e["causation_id"] == "press")
        .map(|mut e| e["payload"].take());
    (rep, completed)
}

#[tokio::test(start_paused = true)]
async fn checked_tap_cannot_use_the_old_center_after_settling() {
    let (rep, completed) =
        tap_greet("fake-late-slide", ", expect_change: true, timeout_ms: 8000").await;
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", "tap 50 25"])
    );
    assert_eq!(rep.status, Status::Pass);
    assert!(completed.unwrap().get("retapped").is_none());
}

#[tokio::test]
async fn tap_expect_change_stops_at_the_first_change() {
    let (rep, completed) = tap_greet("fake", ", expect_change: true, timeout_ms: 8000").await;
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", "tap 50 25"])
    );
    assert!(completed.unwrap().get("retapped").is_none());
}

#[tokio::test]
async fn tap_expect_change_retries_once_at_the_same_center() {
    let (rep, completed) = tap_greet("fake-deaf", ", expect_change: true, timeout_ms: 8000").await;
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", "tap 50 25", "tap 50 25"])
    );
    assert_eq!(completed.unwrap()["retapped"], true);
}

#[tokio::test]
async fn tap_expect_change_reports_an_ignored_retry() {
    let (rep, completed) = tap_greet("fake-dead", ", expect_change: true, timeout_ms: 8000").await;
    assert_eq!(rep.status, Status::Error);
    assert_eq!(rep.steps[1]["outcome"], "error");
    assert!(
        rep.errors
            .iter()
            .any(|e| e.contains("the tap changed nothing on screen"))
    );
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", "tap 50 25", "tap 50 25"])
    );
    assert_eq!(completed.unwrap()["retapped"], true);
}

#[tokio::test]
async fn tap_expect_change_can_expect_an_error() {
    let (rep, _) = tap_greet(
        "fake-dead",
        ", expect_change: true, timeout_ms: 8000, expect_outcome: error",
    )
    .await;
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(rep.steps[1]["outcome"], "error");
    assert!(rep.errors.is_empty());
}

#[tokio::test]
async fn tap_without_expect_change_accepts_an_ignored_tap() {
    let (rep, completed) = tap_greet("fake-dead", "").await;
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    assert_eq!(rep.steps[1]["outcome"], "ok");
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch", "tap 50 25"])
    );
    assert_eq!(
        completed.unwrap(),
        json!({"operation":"tap","outcome":"ok","expected":"ok"})
    );
}

#[tokio::test]
async fn taps_wait_for_the_element_to_stop_moving_and_show_up() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: greet, action: {actor: phone, operation: tap, selector: {id: greet}}}
"#;
    for kind in ["fake-slide", "fake-offscreen"] {
        let (_dir, p) = app_world(kind, steps);
        let (_tmp, _tx, r) = setup(&p);
        let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
        assert_eq!(rep.steps[1]["outcome"], "ok", "{kind}");
        assert_eq!(
            rep.cleanup[0]["device"]["log"],
            json!(["launch", "tap 50 25"]),
            "{kind}: the tap lands where greet settles"
        );
    }
}

#[tokio::test]
async fn typing_into_something_that_is_not_a_field_finds_nothing() {
    let steps = r#"
  - {id: launch, action: {actor: phone, operation: launch_app}}
  - {id: type, action: {actor: phone, operation: type_text, selector: {id: greet}, text: Ada, timeout_ms: 300}}
"#;
    let (_dir, p) = app_world("fake", steps);
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Timeout);
    assert_eq!(
        rep.cleanup[0]["device"]["log"],
        json!(["launch"]),
        "nothing is tapped"
    );
}

#[test]
fn typing_selects_the_field_over_a_heading_with_its_label() {
    let element = |editable| Element {
        id: None,
        text: Some("WhatsApp number".into()),
        label: None,
        editable,
        enabled: true,
        frame: crate::device::Frame {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        },
    };
    let selector = Selector {
        id: None,
        text: Some("WhatsApp number".into()),
    };
    let both = [element(false), element(true)];
    assert!(matches!(
        unique(&both, &selector, false),
        Err(DeviceError::Ambiguous(2))
    ));
    assert!(unique(&both, &selector, true).unwrap().unwrap().editable);
    assert_eq!(unique(&both[..1], &selector, true).unwrap(), None);
    let two_fields = [element(true), element(true)];
    assert!(matches!(
        unique(&two_fields, &selector, true),
        Err(DeviceError::Ambiguous(2))
    ));
}

// Redaction must not change how a filter or a wait reads the event envelope.
#[tokio::test]
async fn secret_collision_with_payload_cannot_hide_a_capture() {
    let mut p = package();
    p.scenarios.get_mut(CASE).unwrap().secrets = vec!["payload".into()];
    steps(&mut p).remove(5);
    let mut check = assertion("absent", "order_id", json!(0));
    let Primitive::Assert(a) = &mut check.primitive else {
        unreachable!()
    };
    a.field = None;
    a.operator = Operator::CountEquals;
    steps(&mut p).push(check);
    let (_tmp, _tx, r) = setup(&p);
    let report = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(report.status, Status::Fail);
    assert_eq!(report.assertions.last().unwrap()["actual"], 1);
}

#[tokio::test]
async fn secret_collision_with_sequence_still_consumes_once_and_cleans_up() {
    let mut p = package();
    p.scenarios.get_mut(CASE).unwrap().secrets = vec!["sequence".into()];
    steps(&mut p).push(wait("printer.receipt_printed", 5));
    let (_tmp, _tx, r) = setup(&p);
    let report = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(report.status, Status::Timeout);
    assert_eq!(report.steps[5]["status"], "PASS");
    assert_eq!(report.cleanup.len(), 3);
}

#[tokio::test]
async fn secret_collision_with_literal_mask_is_not_equality() {
    let mut p = package();
    p.scenarios.get_mut(CASE).unwrap().secrets = vec!["ORD-1001".into()];
    steps(&mut p).push(assertion("literal", "order_id", json!("[secret:1]")));
    let (_tmp, _tx, r) = setup(&p);
    let report = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(report.status, Status::Fail);
    for entry in fs::read_dir(&report.directory).unwrap() {
        let path = entry.unwrap().path();
        let bytes = fs::read(&path).unwrap();
        assert!(
            !bytes.windows(8).any(|w| w == b"ORD-1001"),
            "{}",
            path.display()
        );
    }
}

#[tokio::test]
async fn secret_receipt_has_no_unmasked_byte_array() {
    let mut p = package();
    p.scenarios.get_mut(CASE).unwrap().secrets = vec!["ORD-1001".into()];
    let (_tmp, _tx, r) = setup(&p);
    let report = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(report.status, Status::Pass);
    let disk: Value =
        serde_json::from_slice(&fs::read(report.directory.join("report.json")).unwrap()).unwrap();
    let receipt = &disk["observations"]["printer"]["receipts"][0];
    assert_eq!(receipt["order_id"], "[secret:1]");
    assert!(receipt.get("raw").is_none());
    let bytes = fs::read(report.directory.join("receipt-1.bin")).unwrap();
    assert!(bytes.windows(10).any(|w| w == b"[secret:1]"));
    assert_eq!(report.artifacts["receipt-1.bin"], sha256(&bytes));
}

#[tokio::test]
async fn secret_backend_value_is_distinct_from_the_literal_mask() {
    let row = r#"[{"name":"Ada","pin":"unique-order"}]"#;
    let (_dir, mut p) = backend_world(
        vec![Some(row)],
        "field: pin, operator: equals, expected: unique-order",
    )
    .await;
    p.scenarios.get_mut(CASE).unwrap().secrets = vec!["unique-order".into()];
    let mut check = assertion("literal", "actual", json!("[secret:1]"));
    let Primitive::Assert(a) = &mut check.primitive else {
        unreachable!()
    };
    a.filter = BTreeMap::from([
        ("type".into(), json!("assertion.evaluated")),
        ("id".into(), json!("order")),
    ]);

    steps(&mut p).push(check);
    let (_tmp, _tx, r) = setup(&p);
    let report = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(report.status, Status::Fail);
}

#[tokio::test]
async fn secrets_are_masked_in_every_written_artifact() {
    // `"` and `\` are escaped in JSON files, so check both forms.
    const SECRET: &str = r#"Hunter2-"Pa$$\"#;
    const ESCAPED: &str = r#"Hunter2-\"Pa$$\\"#;
    // A wrong expectation puts the secret in a failed assertion and an error.
    let steps = format!(
        r#"
  - {{id: launch, action: {{actor: phone, operation: launch_app}}}}
  - {{id: type_pw, action: {{actor: phone, operation: type_text, selector: {{id: name}}, text: '{SECRET}'}}}}
  - {{id: shown, assert: {{source: "ui:phone", query: elements, filter: {{id: name}}, field: text, operator: equals, expected: '{SECRET}'}}}}
  - {{id: wrong, assert: {{source: "ui:phone", query: elements, filter: {{id: name}}, field: text, operator: equals, expected: 'x {SECRET}'}}}}
"#
    );
    let (_dir, mut p) = app_world("fake", &steps);
    p.scenarios.get_mut(CASE).unwrap().secrets = vec![SECRET.into()];
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Fail, "{:?}", rep.errors);
    let shown = rep.assertions.iter().find(|a| a["id"] == "shown").unwrap();
    assert_eq!(shown["status"], "PASS");
    assert_eq!(shown["actual"], "[secret:1]");
    let text = serde_json::to_string(&rep).unwrap();
    assert!(
        !text.contains(SECRET) && !text.contains(ESCAPED),
        "returned report"
    );
    let mut checked = 0;
    for entry in fs::read_dir(&rep.directory).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "png") {
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        for s in [SECRET, ESCAPED] {
            let found = bytes.windows(s.len()).any(|w| w == s.as_bytes());
            assert!(!found, "{} holds the secret", path.display());
        }
        checked += 1;
    }
    // report, lock, both journals, UI dump and device log.
    assert!(checked >= 6, "{checked}");
    assert!(rep.artifacts.contains_key("phone-device.log"));
}

#[tokio::test]
async fn journal_assertions_and_waits_match_secrets_through_the_mask() {
    const SECRET: &str = "Hunter2-Pa$$";
    // The ui assertion stores its expected value in the journal, masked.
    let steps = format!(
        r#"
  - {{id: launch, action: {{actor: phone, operation: launch_app}}}}
  - {{id: type_pw, action: {{actor: phone, operation: type_text, selector: {{id: name}}, text: "{SECRET}"}}}}
  - {{id: shown, assert: {{source: "ui:phone", query: elements, filter: {{id: name}}, field: text, operator: equals, expected: "{SECRET}"}}}}
  - {{id: seen, wait_for: {{event: assertion.evaluated, filter: {{assertion.expected: "{SECRET}"}}, timeout_ms: 2000}}}}
  - {{id: once, assert: {{source: journal, filter: {{type: assertion.evaluated, assertion.expected: "{SECRET}"}}, operator: count_equals, expected: 1}}}}
  - {{id: value, assert: {{source: journal, filter: {{type: assertion.evaluated, id: shown}}, field: assertion.expected, operator: equals, expected: "{SECRET}"}}}}
  - {{id: other, assert: {{source: journal, filter: {{type: assertion.evaluated, assertion.expected: "not-the-secret"}}, operator: count_equals, expected: 0}}}}
"#
    );
    let (_dir, mut p) = app_world("fake", &steps);
    p.scenarios.get_mut(CASE).unwrap().secrets = vec![SECRET.into()];
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(
        rep.status,
        Status::Pass,
        "{:?} {:?}",
        rep.errors,
        rep.assertions
    );
}

/// A world whose `shop` resource reads from a server that answers the nth
/// request with the nth reply, then repeats the last. `None` never answers.
async fn backend_world(replies: Vec<Option<&'static str>>, assert: &str) -> (TempDir, Package) {
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut held = vec![];
        let mut replies = replies.into_iter().peekable();
        loop {
            let (mut s, _) = server.accept().await.unwrap();
            let _ = s.read(&mut [0; 2048]).await;
            let reply = *replies.peek().unwrap();
            if replies.len() > 1 {
                replies.next();
            }
            match reply {
                Some(body) => {
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                    let _ = s.write_all((head + body).as_bytes()).await;
                }
                None => held.push(s),
            }
        }
    });
    let (dir, _) = app_world("fake", GREET);
    let world = dir.path().join("world.yaml");
    let shop = format!(
        "resources: {{shop: {{adapter: http-json, config: {{port: {port}, queries: {{orders: {{path: /orders}}}}}}}}}}"
    );
    let text = fs::read_to_string(&world).unwrap();
    fs::write(&world, text.replace("resources: {}", &shop)).unwrap();
    let case = format!(
        "sws_version: \"0.1.0\"\nid: {CASE}\nsteps:\n  - {{id: order, assert: {{source: \"resource:shop\", query: orders, {assert}}}}}\n  - {{id: after, assert: {{source: journal, filter: {{type: none}}, operator: count_equals, expected: 0}}}}\n"
    );
    fs::write(dir.path().join("case.yaml"), case).unwrap();
    let p = load(world).unwrap();
    (dir, p)
}
const PAID: &str = "filter: {name: Ada}, field: total.minor, operator: equals, expected: 2450";

#[tokio::test]
async fn a_backend_assertion_waits_for_the_row_and_masks_what_it_records() {
    let row = r#"[{"name":"Bob","total":{"minor":1}},{"name":"Ada","total":{"minor":2450},"token":"tok-\"99\""}]"#;
    let (_dir, mut p) = backend_world(vec![Some("[]"), Some("[]"), Some(row)], PAID).await;
    p.scenarios.get_mut(CASE).unwrap().secrets = vec!["tok-\"99\"".into()];
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
    let order = &rep.assertions[0];
    assert_eq!(order["actual"], 2450);
    assert_eq!((&order["matches"], &order["read"]), (&json!(1), &json!(2)));
    let kept = json!([{"name":"Ada","total":{"minor":2450},"token":"[secret:1]"}]);
    assert_eq!(order["rows"], kept);
    for entry in fs::read_dir(&rep.directory).unwrap() {
        let path = entry.unwrap().path();
        let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
        assert!(!text.contains("tok-"), "{}", path.display());
    }
    assert_eq!(rep.manifest["adapters"]["shop"]["fidelity"], "real-runtime");
}

#[tokio::test]
async fn a_backend_that_disagrees_fails_and_one_without_the_row_never_passes() {
    let wrong = r#"[{"name":"Ada","total":{"minor":4900}}]"#;
    let two = r#"[{"name":"Ada"},{"name":"Ada"}]"#;
    let once = "filter: {name: Ada}, operator: count_equals, expected: 1, timeout_ms: 300";
    let soon = format!("{PAID}, timeout_ms: 300");
    for (body, assert, status, ran) in [
        (wrong, soon.as_str(), Status::Fail, 2),
        (two, once, Status::Fail, 2),
        ("[]", soon.as_str(), Status::Inconclusive, 1),
    ] {
        let (_dir, p) = backend_world(vec![Some(body)], assert).await;
        let (_tmp, _tx, r) = setup(&p);
        let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
        assert_eq!(rep.status, status, "{body} {:?}", rep.errors);
        assert_eq!(rep.steps.len(), ran, "{body}");
    }
}

#[tokio::test]
async fn a_backend_row_is_read_only_where_the_key_says() {
    // Journal events are also searched in their payload. A backend row is not.
    let row = r#"[{"id":1,"payload":{"status":"paid"}}]"#;
    for (key, status) in [("status", Status::Fail), ("payload.status", Status::Pass)] {
        let once =
            format!("filter: {{{key}: paid}}, operator: count_equals, expected: 1, timeout_ms: 1");
        let (_dir, p) = backend_world(vec![Some(row)], &once).await;
        let (_tmp, _tx, r) = setup(&p);
        let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
        assert_eq!(rep.status, status, "{key} {:?}", rep.errors);
    }
}

#[tokio::test]
async fn a_secret_returned_as_a_number_is_masked() {
    let row = r#"[{"name":"Ada","pin":482915}]"#;
    let pin = "filter: {name: Ada}, field: pin, operator: equals, expected: 1, timeout_ms: 1";
    let (_dir, mut p) = backend_world(vec![Some(row)], pin).await;
    p.scenarios.get_mut(CASE).unwrap().secrets = vec!["482915".into()];
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.assertions[0]["actual"], "[secret:1]");
    for entry in fs::read_dir(&rep.directory).unwrap() {
        let bytes = fs::read(entry.unwrap().path()).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("482915"));
    }
}

#[tokio::test]
async fn a_backend_is_read_once_more_when_the_time_is_up() {
    let paid = r#"[{"name":"Ada","total":{"minor":2450}}]"#;
    let short = format!("{PAID}, timeout_ms: 100");
    let (_dir, p) = backend_world(vec![Some("[]"), Some(paid)], &short).await;
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Pass, "{:?}", rep.errors);
}

#[tokio::test]
async fn an_unreadable_backend_is_an_error_and_a_silent_one_times_out() {
    let soon = format!("{PAID}, timeout_ms: 300");
    let (_dir, p) = backend_world(vec![Some("sorry, Ada")], &soon).await;
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Error);
    let errors = rep.errors.join("\n");
    assert!(
        errors.contains("resource:shop: query orders: the reply is not JSON"),
        "{errors}"
    );
    assert!(!errors.contains("sorry"), "{errors}");
    assert!(rep.assertions.is_empty(), "no evidence was read");

    let (_dir, p) = backend_world(vec![None], &soon).await;
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Timeout, "{:?}", rep.errors);
}

/// A shop that stores every POST and lists what it stored, and an app that sends one
/// order and sends it again when it gets no reply.
#[tokio::test]
async fn a_lost_reply_shows_the_duplicate_the_app_created() {
    use std::io::{Read, Write};
    let shop = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream = shop.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut orders = vec![];
        for stream in shop.incoming() {
            let mut stream = stream.unwrap();
            let mut buf = [0; 4096];
            let n = stream.read(&mut buf).unwrap();
            if buf[..n].starts_with(b"POST") {
                orders.push(json!({"customer":"mei"}));
            }
            let body = json!(orders).to_string();
            let length = body.len();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
        }
    });
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let listen = free.local_addr().unwrap().port();
    drop(free);
    let app = std::thread::spawn(move || {
        let mut tries = 0;
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        // The proxy opens just before the fault goes on, so wait a little after it is up.
        while std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", listen)) else {
                continue;
            };
            if tries == 0 {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            tries += 1;
            let _ = s.write_all(b"POST /orders?key=hidden HTTP/1.1\r\nHost: shop\r\nAuthorization: hidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
            let mut reply = String::new();
            let _ = s.read_to_string(&mut reply);
            if reply.starts_with("HTTP/1.1 200") {
                return tries;
            }
        }
        panic!("no reply");
    });
    let tmp = tempfile::tempdir().unwrap();
    let world = format!(
        r#"{{"sws_version":"0.1.0","metadata":{{"id":"w","name":"W","version":"1"}},
        "world":{{"seed":1,"clock":"monotonic","isolation":"local"}},
        "actors":{{"till":{{"adapter":"synthetic-cashier","config":{{"payment_resource":"pay","printer_resource":"ink"}}}}}},
        "resources":{{"pay":{{"adapter":"payment-sandbox","config":{{"currency":"MYR"}}}},
        "ink":{{"adapter":"synthetic-printer","config":{{"encoding":"escpos"}}}},
        "net":{{"adapter":"http-fault-proxy","config":{{"listen":{listen},"upstream_port":{upstream}}}}},
        "shop":{{"adapter":"http-json","config":{{"port":{upstream},"queries":{{"orders":{{"path":"/orders"}}}}}}}}}},
        "scenarios":["case.yaml"]}}"#
    );
    fs::write(tmp.path().join("world.yaml"), world).unwrap();
    let count = |id: &str, n: u32| json!({"id":id,"assert":{"source":"resource:shop","query":"orders","filter":{"customer":"mei"},"operator":"count_equals","expected":n,"timeout_ms":3000}});
    let case = json!({"sws_version":"0.1.0","id":"c","steps":[
        {"id":"fault","inject_fault":{"id":"lost","resource":"net","effect":"drop_response","params":{"method":"POST","path":"/orders"}}},
        {"id":"lost","wait_for":{"event":"proxy.response_dropped","timeout_ms":9000,"filter":{"path":"/orders","status":200}}},
        count("two", 2),
        count("one", 1),
    ]});
    fs::write(tmp.path().join("case.yaml"), case.to_string()).unwrap();
    let p = load(tmp.path().join("world.yaml")).unwrap();
    let (_tx, rx) = watch::channel(false);
    let rep = run(&p, "c", tmp.path(), rx).await.unwrap();
    assert_eq!(app.join().unwrap(), 2);
    assert_eq!(rep.status, Status::Fail, "{:?}", rep.errors);
    assert_eq!(step(&rep, "two")["status"], "PASS", "{:?}", rep.steps);
    assert_eq!(step(&rep, "one")["status"], "FAIL", "{:?}", rep.steps);
    let events = fs::read_to_string(rep.directory.join("events.jsonl")).unwrap();
    // Cleanup restored the fault, freed the port and kept the app's secrets out.
    assert!(events.contains("fault.restored") && !events.contains("hidden"));
    std::net::TcpListener::bind(("127.0.0.1", listen)).unwrap();
}

// A synchronous completion cannot be preempted by the scheduler's timer.
struct LatePrinter {
    cancel_on_release: Option<watch::Sender<bool>>,
}

impl Adapter for LatePrinter {
    fn describe(&self) -> &'static str {
        "late printer"
    }
    fn probe_capabilities(&self) -> &'static [&'static str] {
        &[]
    }
    fn execute(&mut self, _: Request<'_>) -> crate::adapters::Result<Reply> {
        std::thread::sleep(Duration::from_millis(60));
        Ok(Reply::Completed(
            Outcome::Ok,
            "printer.receipt_printed",
            json!({}),
        ))
    }
    fn observe(&self) -> Option<Snapshot> {
        None
    }
    fn teardown(&mut self) -> crate::adapters::Result<()> {
        if let Some(tx) = &self.cancel_on_release {
            tx.send(true).unwrap();
        }
        Ok(())
    }
}

async fn late_printer_report(expected: Expected) -> (TempDir, Report) {
    let mut p = package();
    steps(&mut p).retain(|s| matches!(s.id.0.as_str(), "print_receipt" | "assert_single_capture"));
    steps(&mut p).swap(0, 1);
    let Primitive::Assert(check) = &mut steps(&mut p)[0].primitive else {
        unreachable!()
    };
    check.expected = json!(0);
    let Primitive::Action(print) = &mut steps(&mut p)[1].primitive else {
        unreachable!()
    };
    print.timeout_ms = 30;
    print.expect_outcome = expected;
    let (_tmp, _tx, mut r) = setup(&p);
    r.registry.devices.insert(
        "printer".into(),
        Box::new(LatePrinter {
            cancel_on_release: None,
        }),
    );
    (_tmp, r.drive(&p.scenarios[CASE]).await.unwrap())
}

#[tokio::test]
async fn verdict_late_ok_passes_when_ok_and_timeout_are_both_allowed() {
    let (_tmp, report) =
        late_printer_report(Expected::Many(vec![Outcome::Ok, Outcome::Timeout])).await;
    assert_eq!(report.status, Status::Pass);
    assert_eq!(report.steps[1]["outcome"], "ok");
    assert!(
        !events(&report)
            .iter()
            .any(|e| e["type"] == "action.deadline")
    );
}

#[tokio::test]
async fn verdict_completed_mismatch_cannot_become_an_expected_timeout() {
    let (_tmp, report) = late_printer_report(Expected::One(Outcome::Timeout)).await;
    assert_eq!(report.status, Status::Fail);
    assert_eq!(report.steps[1]["outcome"], "ok");
    assert!(
        !events(&report)
            .iter()
            .any(|e| e["type"] == "action.deadline")
    );
}

#[tokio::test]
async fn verdict_cancellation_during_release_never_passes() {
    let mut p = package();
    steps(&mut p).retain(|s| {
        !matches!(
            s.id.0.as_str(),
            "print_receipt" | "wait_receipt_event" | "assert_single_receipt"
        )
    });
    let (_tmp, tx, mut r) = setup(&p);
    r.registry.devices.insert(
        "printer".into(),
        Box::new(LatePrinter {
            cancel_on_release: Some(tx),
        }),
    );
    let report = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(report.status, Status::Cancelled);
    assert_eq!(report.cleanup.len(), 3);
    assert_eq!(
        events(&report).last().unwrap()["payload"]["status"],
        "CANCELLED"
    );
}
