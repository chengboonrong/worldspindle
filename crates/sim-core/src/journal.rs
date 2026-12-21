use crate::{Result, protocol::Event};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sim_spec::{ActorId, CommandId, EventId, Filter, RunId, WorldId};
use std::{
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
        mut payload: Value,
    ) -> Result<()> {
        self.secrets.value(&mut payload);
        let seq = self.seq + 1;
        let actor = cause.actor.or(self.actor.as_ref());
        let event = json!({
            "schema_version":"0.1.0","event_id":EventId(format!("{}-{seq}",self.run)),
            "run_id":self.run,"world_id":self.world,"sequence":seq,"actor_id":actor,
            "type":kind,"occurred_at":occurred_at,"observed_at":wall_ns(),
            "monotonic_offset_ns":self.start.elapsed().as_nanos() as u64,
            "correlation_id":self.run,"causation_id":cause.step,
            "provenance":{"source":origin,"fidelity":fidelity},"payload":payload
        });
        self.db.execute(
            "INSERT INTO events(sequence,event) VALUES(?1,?2)",
            params![seq, event.to_string()],
        )?;
        self.seq = seq;
        self.news.notify_waiters();
        tracing::debug!(seq, kind, "appended event");
        Ok(())
    }
    pub fn rows(&self, after: i64) -> Result<Vec<Value>> {
        let mut stmt = self
            .db
            .prepare("SELECT event FROM events WHERE sequence>?1 ORDER BY sequence")?;
        stmt.query_map([after], |row| row.get::<_, String>(0))?
            .map(|s| Ok(serde_json::from_str(&s?)?))
            .collect()
    }
    /// The sequence of the first matching event after `cursor`.
    // ponytail: every wake rescans the rows after the cursor; filter on type in SQL if busy worlds slow waits.
    /// Events are stored masked, so the filter is masked the same way.
    pub fn consume(&self, cursor: i64, kind: &str, filter: &Filter) -> Result<Option<i64>> {
        let mut filter = filter.clone();
        filter.values_mut().for_each(|v| self.secrets.value(v));
        Ok(self
            .rows(cursor)?
            .iter()
            .find(|row| row["type"] == kind && matches(row, &filter))
            .map(|row| row["sequence"].as_i64().expect("stored sequence")))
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

fn lookup<'a>(row: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(row, |v, k| v.get(k))
}
pub(crate) fn field<'a>(row: &'a Value, key: &str) -> Option<&'a Value> {
    lookup(row, key).or_else(|| lookup(row.get("payload")?, key))
}
pub(crate) fn matches(row: &Value, filter: &Filter) -> bool {
    filter.iter().all(|(k, v)| field(row, k) == Some(v))
}
