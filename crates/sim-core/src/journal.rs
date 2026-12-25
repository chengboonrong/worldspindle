use crate::{Result, protocol::Event};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sim_spec::{ActorId, CommandId, EventId, Filter, RunId, WorldId};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Notify;

pub(crate) fn wall_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}
/// The step and actor an engine event belongs to.
#[derive(Clone, Copy, Default)]
pub(crate) struct Cause<'a> {
    pub step: Option<&'a CommandId>,
    pub actor: Option<&'a ActorId>,
}
pub(crate) struct Journal {
    db: Connection,
    pub run: RunId,
    world: WorldId,
    /// Named by events without their own actor: the sole actor, else none.
    actor: Option<ActorId>,
    pub start: Instant,
    seq: i64,
    // Only changed rows need an in-memory original for exact matching.
    originals: BTreeMap<i64, Value>,
    /// Wakes every waiter after each append.
    pub news: Arc<Notify>,
    /// Masked in every event before it is stored.
    pub secrets: crate::redact::Secrets,
}
impl Journal {
    pub fn new(path: &Path, run: RunId, world: WorldId, actor: Option<ActorId>) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA synchronous=FULL;
        CREATE TABLE events(sequence INTEGER PRIMARY KEY, event TEXT NOT NULL CHECK(json_valid(event)));
        CREATE TRIGGER no_update BEFORE UPDATE ON events BEGIN SELECT RAISE(ABORT,'append only'); END;
        CREATE TRIGGER no_delete BEFORE DELETE ON events BEGIN SELECT RAISE(ABORT,'append only'); END;")?;
        Ok(Self {
            db,
            run,
            world,
            actor,
            start: Instant::now(),
            seq: 0,
            originals: BTreeMap::new(),
            news: Arc::default(),
            secrets: Default::default(),
        })
    }
    pub fn append(
        &mut self,
        cause: Cause<'_>,
        kind: &str,
        origin: &str,
        payload: Value,
    ) -> Result<()> {
        self.write(kind, origin, "synthetic", wall_ns(), cause, payload)
    }
    /// A protocol event keeps the time its server stamped and names no causing step.
    pub fn record(&mut self, e: Event) -> Result<()> {
        self.write(
            e.kind,
            &e.origin,
            "protocol",
            e.occurred_at,
            Cause::default(),
            e.payload,
        )
    }
    fn write(
        &mut self,
        kind: &str,
        origin: &str,
        fidelity: &str,
        occurred_at: u64,
        cause: Cause<'_>,
        payload: Value,
    ) -> Result<()> {
        let seq = self.seq + 1;
        let actor = cause.actor.or(self.actor.as_ref());
        let mut event = json!({
            "schema_version":"0.1.0","event_id":EventId(format!("{}-{seq}",self.run)),
            "run_id":self.run,"world_id":self.world,"sequence":seq,"actor_id":actor,
            "type":kind,"occurred_at":occurred_at,"observed_at":wall_ns(),
            "monotonic_offset_ns":self.start.elapsed().as_nanos() as u64,
            "correlation_id":self.run,"causation_id":cause.step,
            "provenance":{"source":origin,"fidelity":fidelity},"payload":payload
        });
        let original = (!self.secrets.is_empty()).then(|| event.clone());
        if kind == "assertion.evaluated" {
            self.secrets.assertion_numbers(&mut event["payload"]);
        }
        self.secrets.value(&mut event);
        self.db.execute(
            "INSERT INTO events(sequence,event) VALUES(?1,?2)",
            params![seq, event.to_string()],
        )?;
        if let Some(original) = original
            && original != event
        {
            self.originals.insert(seq, original);
        }
        self.seq = seq;
        self.news.notify_waiters();
        tracing::debug!(seq, kind, "appended event");
        Ok(())
    }
    /// Read in committed order. Never derive a cursor from redacted JSON.
    fn scan(&self, after: i64, mut visit: impl FnMut(i64, Value) -> bool) -> Result<()> {
        let mut stmt = self
            .db
            .prepare("SELECT sequence,event FROM events WHERE sequence>?1 ORDER BY sequence")?;
        let mut rows = stmt.query([after])?;
        while let Some(row) = rows.next()? {
            let seq = row.get(0)?;
            let event = match self.originals.get(&seq) {
                Some(original) => original.clone(),
                None => serde_json::from_str(&row.get::<_, String>(1)?)?,
            };
            if !visit(seq, event) {
                break;
            }
        }
        Ok(())
    }
    pub fn rows(&self) -> Result<Vec<Value>> {
        let mut rows = Vec::new();
        self.scan(0, |_, event| {
            rows.push(event);
            true
        })?;
        Ok(rows)
    }
    /// The sequence of the first matching event after `cursor`.
    pub fn consume(&self, cursor: i64, kind: &str, filter: &Filter) -> Result<Option<i64>> {
        let mut matched = None;
        self.scan(cursor, |seq, event| {
            if event["type"] == kind && matches(&event, filter) {
                matched = Some(seq);
            }
            matched.is_none()
        })?;
        Ok(matched)
    }
    pub fn export(self, path: &Path) -> Result<()> {
        use std::io::Write;
        let mut file = std::io::BufWriter::new(std::fs::File::create_new(path)?);
        let mut stmt = self
            .db
            .prepare("SELECT event FROM events ORDER BY sequence")?;
        for line in stmt.query_map([], |row| row.get::<_, String>(0))? {
            writeln!(file, "{}", line?)?
        }
        file.flush()?;
        Ok(())
    }
}

pub(crate) fn lookup<'a>(row: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(row, |v, k| v.get(k))
}
pub(crate) fn field<'a>(row: &'a Value, key: &str) -> Option<&'a Value> {
    lookup(row, key).or_else(|| lookup(row.get("payload")?, key))
}
pub(crate) fn matches(row: &Value, filter: &Filter) -> bool {
    filter.iter().all(|(k, v)| field(row, k) == Some(v))
}
