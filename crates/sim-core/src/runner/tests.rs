use super::*;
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
async fn stale_receipt_cannot_satisfy_second_wait() {
    let mut p = package();
    steps(&mut p).push(wait("printer.receipt_printed", 5));
    let (_tmp, _tx, r) = setup(&p);
    let rep = r.drive(&p.scenarios[CASE]).await.unwrap();
    assert_eq!(rep.status, Status::Timeout);
    assert_eq!(rep.steps[5]["status"], "PASS");
    assert_eq!(rep.cleanup.len(), 3);
}
#[tokio::test]
async fn cancellation_during_wait_restores_fault() {
    let mut p = package();
    steps(&mut p).insert(1, wait("never", 5000));
    let (_tmp, tx, r) = setup(&p);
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
    let rep = report.unwrap();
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
        retry.args.amount_minor += 1;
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
