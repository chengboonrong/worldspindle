//! Loopback protocol resources provisioned from SWS (ADR 0004). Each adapter binds an
//! ephemeral IPv4 loopback port at provision and serves one connection at a time. The
//! runner aborts and awaits the server task before teardown and alone writes the
//! journal, so servers report events through a channel.
use crate::{
    adapters::{Adapter, AdapterError, Payment, Reply, Request, Result, Snapshot, escpos},
    journal::wall_ns,
    lab::{DEADLINE, MAX_HEADERS, MAX_JOB, MAX_JOBS, inspect, reply},
    redact::Secrets,
};
use serde_json::{Value, json};
use sim_spec::{Action, Args, Operation, Outcome, ResourceId, token};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc::UnboundedSender,
    task::JoinHandle,
    time::timeout,
};

/// A server-side observation, stamped when it happened. Its cause is unknown.
pub(crate) struct Event {
    pub origin: String,
    pub kind: &'static str,
    pub payload: Value,
    pub occurred_at: u64,
}
/// Set once when the resource binds, so a proxy can find its upstream.
pub(crate) type Endpoint = Arc<OnceLock<SocketAddr>>;
pub(crate) type Task = JoinHandle<io::Result<()>>;
pub(crate) type Events = UnboundedSender<Event>;

const MAX_BODY: usize = 4096;
const MAX_REPLY: usize = 16384;
const MAX_EXCHANGES: usize = 256;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
fn unavailable(e: impl ToString) -> AdapterError {
    AdapterError::Unavailable(e.to_string())
}
pub(crate) fn emit(events: &Events, origin: &str, kind: &'static str, payload: Value) {
    let occurred_at = wall_ns();
    let origin = origin.into();
    let _ = events.send(Event {
        origin,
        kind,
        payload,
        occurred_at,
    });
}

/// Binds `port` on loopback, or a free one if it is 0.
pub(crate) fn start<F>(
    endpoint: &Endpoint,
    port: u16,
    serve: impl FnOnce(TcpListener) -> F,
) -> Result<Task>
where
    F: Future<Output = io::Result<()>> + Send + 'static,
{
    let socket = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .map_err(|e| unavailable(format!("127.0.0.1:{port}: {e}")))?;
    socket.set_nonblocking(true).map_err(unavailable)?;
    let listener = TcpListener::from_std(socket).map_err(unavailable)?;
    let addr = listener.local_addr().map_err(unavailable)?;
    endpoint
        .set(addr)
        .map_err(|_| unavailable("endpoint already provisioned"))?;
    Ok(tokio::spawn(serve(listener)))
}

#[derive(Default)]
struct Jobs {
    rows: Vec<Value>,
    raw: Vec<Vec<u8>>,
    rejected: usize,
}

pub(crate) struct TcpPrinter {
    secrets: Secrets,
    id: String,
    seed: u64,
    endpoint: Endpoint,
    events: Events,
    jobs: Arc<Mutex<Jobs>>,
    task: Option<Task>,
}
impl TcpPrinter {
    pub fn new(
        id: &ResourceId,
        seed: u64,
        endpoint: Endpoint,
        events: Events,
        secrets: Secrets,
    ) -> Self {
        Self {
            secrets,
            id: id.0.clone(),
            seed,
            endpoint,
            events,
            jobs: Default::default(),
            task: None,
        }
    }
}
impl Adapter for TcpPrinter {
    fn describe(&self) -> &'static str {
        "escpos-tcp-printer"
    }
    fn probe_capabilities(&self) -> &'static [&'static str] {
        &["receipts"]
    }
    fn fidelity(&self) -> &'static str {
        "protocol"
    }
    fn provision(&mut self) -> Result<()> {
        let (id, seed) = (self.id.clone(), self.seed);
        let secrets = self.secrets.clone();
        let (jobs, events) = (self.jobs.clone(), self.events.clone());
        self.task = Some(start(&self.endpoint, 0, move |l| {
            print_jobs(l, id, seed, jobs, events, secrets)
        })?);
        Ok(())
    }
    fn execute(&mut self, _: Request<'_>) -> Result<Reply> {
        Err(AdapterError::Unsupported)
    }
    fn observe(&self) -> Option<Snapshot> {
        let jobs = lock(&self.jobs);
        Some(Snapshot {
            view: json!({"receipts":jobs.rows,"rejected_jobs":jobs.rejected}),
            active: None,
            raw: jobs.raw.clone(),
        })
    }
    fn endpoint(&self) -> Option<SocketAddr> {
        self.endpoint.get().copied()
    }
    fn take_task(&mut self) -> Option<Task> {
        self.task.take()
    }
    fn teardown(&mut self) -> Result<()> {
        *lock(&self.jobs) = Jobs::default();
        Ok(())
    }
}

/// One job per connection, completed by EOF, with the standalone lab's limits.
async fn print_jobs(
    listener: TcpListener,
    id: String,
    seed: u64,
    jobs: Arc<Mutex<Jobs>>,
    events: Events,
    secrets: Secrets,
) -> io::Result<()> {
    for _ in 0..MAX_EXCHANGES {
        let (client, _) = listener.accept().await?;
        let mut raw = Vec::new();
        let read = timeout(
            DEADLINE,
            client.take(MAX_JOB as u64 + 1).read_to_end(&mut raw),
        )
        .await;
        let (kind, payload) = {
            let mut state = lock(&jobs);
            if matches!(read, Ok(Ok(1..=MAX_JOB))) && state.rows.len() < MAX_JOBS {
                let n = state.rows.len() + 1;
                let mut r = inspect(&raw, n);
                // Keep the original preview for matching, but publish only
                // the digest of the bytes that collect_evidence will save.
                if !secrets.is_empty() {
                    r.sha256 = sim_spec::sha256(&secrets.bytes(&raw));
                }
                let row = json!({"receipt_id":format!("rcpt-{seed}-{n}"),"bytes":r.bytes,
                    "sha256":r.sha256,"preview":r.preview,"complete_preview":r.complete_preview,"cuts":r.cuts});
                state.rows.push(row.clone());
                state.raw.push(raw);
                ("printer.job_received", row)
            } else {
                state.rejected += 1;
                ("printer.job_rejected", json!({"bytes":raw.len()}))
            }
        };
        emit(&events, &id, kind, payload);
    }
    emit(
        &events,
        &id,
        "printer.quota_exhausted",
        json!({"exchanges":MAX_EXCHANGES}),
    );
    Ok(())
}

pub(crate) struct HttpPayment {
    id: String,
    currency: String,
    endpoint: Endpoint,
    events: Events,
    ledger: Arc<Mutex<Payment>>,
    task: Option<Task>,
}
impl HttpPayment {
    pub fn new(
        id: &ResourceId,
        currency: &str,
        ledger: Payment,
        endpoint: Endpoint,
        events: Events,
    ) -> Self {
        Self {
            id: id.0.clone(),
            currency: currency.into(),
            endpoint,
            events,
            ledger: Arc::new(Mutex::new(ledger)),
            task: None,
        }
    }
}
impl Adapter for HttpPayment {
    fn describe(&self) -> &'static str {
        "http-payment-sandbox"
    }
    fn probe_capabilities(&self) -> &'static [&'static str] {
        &["captures", "capture_then_drop_response"]
    }
    fn fidelity(&self) -> &'static str {
        "protocol"
    }
    fn provision(&mut self) -> Result<()> {
        let (id, currency) = (self.id.clone(), self.currency.clone());
        let (ledger, events) = (self.ledger.clone(), self.events.clone());
        self.task = Some(start(&self.endpoint, 0, move |l| {
            serve_payments(l, id, currency, ledger, events)
        })?);
        Ok(())
    }
    // Payments arrive over HTTP. Faults keep the in-process semantics.
    fn execute(&mut self, req: Request<'_>) -> Result<Reply> {
        match req {
            Request::Action(_) => Err(AdapterError::Unsupported),
            other => lock(&self.ledger).execute(other),
        }
    }
    fn observe(&self) -> Option<Snapshot> {
        lock(&self.ledger).observe()
    }
    fn endpoint(&self) -> Option<SocketAddr> {
        self.endpoint.get().copied()
    }
    fn take_task(&mut self) -> Option<Task> {
        self.task.take()
    }
    fn teardown(&mut self) -> Result<()> {
        lock(&self.ledger).teardown()
    }
}

async fn serve_payments(
    listener: TcpListener,
    id: String,
    currency: String,
    ledger: Arc<Mutex<Payment>>,
    events: Events,
) -> io::Result<()> {
    for _ in 0..MAX_EXCHANGES {
        let (mut client, _) = listener.accept().await?;
        let exchange = async {
            let args = match read_payment(&mut client, &currency).await? {
                Ok(args) => args,
                Err(code) => {
                    emit(
                        &events,
                        &id,
                        "payment.request_rejected",
                        json!({"status":code}),
                    );
                    return reply(&mut client, code, json!({"error":code})).await;
                }
            };
            // Commit and response disposition share one lock, as in-process.
            let committed = lock(&ledger).submit(&args);
            let Ok(Reply::Completed(outcome, event, payload)) = committed else {
                return reply(&mut client, 400, json!({"error":400})).await;
            };
            emit(&events, &id, event, payload.clone());
            match outcome {
                Outcome::Ok => reply(&mut client, 200, payload).await,
                // Committed. The sandbox fault loses the reply.
                Outcome::OutcomeUnknown => Ok(()),
                _ => reply(&mut client, 409, payload).await,
            }
        };
        let _ = timeout(DEADLINE, exchange).await;
    }
    emit(
        &events,
        &id,
        "payment.quota_exhausted",
        json!({"exchanges":MAX_EXCHANGES}),
    );
    Ok(())
}

/// Reads one bounded `POST /payments` request with a Content-Length JSON body.
async fn read_payment(
    client: &mut TcpStream,
    currency: &str,
) -> io::Result<std::result::Result<Args, u16>> {
    let mut buf = vec![0; MAX_HEADERS + MAX_BODY];
    let mut used = 0;
    let (head, length) = loop {
        let n = client.read(&mut buf[used..]).await?;
        if n == 0 {
            return Ok(Err(400));
        }
        used += n;
        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut req = httparse::Request::new(&mut headers);
        match req.parse(&buf[..used]) {
            Ok(httparse::Status::Complete(head)) if head <= MAX_HEADERS => {
                if req.method != Some("POST") {
                    return Ok(Err(405));
                }
                if req.path != Some("/payments") {
                    return Ok(Err(404));
                }
                let named = |name: &str| {
                    req.headers
                        .iter()
                        .filter(|h| h.name.eq_ignore_ascii_case(name))
                        .map(|h| h.value)
                        .collect::<Vec<_>>()
                };
                let length = match (
                    &named("content-length")[..],
                    &named("transfer-encoding")[..],
                ) {
                    ([value], []) => std::str::from_utf8(value)
                        .ok()
                        .and_then(|v| v.parse::<usize>().ok()),
                    _ => None,
                };
                match length {
                    Some(n) if n <= MAX_BODY => break (head, n),
                    _ => return Ok(Err(400)),
                }
            }
            Ok(httparse::Status::Partial) if used < MAX_HEADERS => {}
            Ok(_) => return Ok(Err(431)),
            Err(_) => return Ok(Err(400)),
        }
    };
    let end = head + length;
    if used > end {
        return Ok(Err(400));
    }
    while used < end {
        let n = client.read(&mut buf[used..end]).await?;
        if n == 0 {
            return Ok(Err(400));
        }
        used += n;
    }
    let Ok(args) = serde_json::from_slice::<Args>(&buf[head..end]) else {
        return Ok(Err(400));
    };
    let valid = token(&args.order_id)
        && args.idempotency_key.as_deref().is_some_and(token)
        && (1..=i64::MAX / 256).contains(&args.amount_minor)
        && args.currency == currency;
    Ok(if valid { Ok(args) } else { Err(400) })
}

#[derive(Default)]
struct Link {
    fault: Option<(String, u32)>,
    forwarded: usize,
    dropped: usize,
    failed: usize,
}

/// Scoped fault proxy. Only traffic sent to this endpoint is affected.
pub(crate) struct Proxy {
    id: String,
    upstream_id: String,
    upstream: Endpoint,
    endpoint: Endpoint,
    events: Events,
    link: Arc<Mutex<Link>>,
    task: Option<Task>,
}
impl Proxy {
    pub fn new(
        id: &ResourceId,
        upstream_id: &ResourceId,
        upstream: Endpoint,
        endpoint: Endpoint,
        events: Events,
    ) -> Self {
        Self {
            id: id.0.clone(),
            upstream_id: upstream_id.0.clone(),
            upstream,
            endpoint,
            events,
            link: Default::default(),
            task: None,
        }
    }
}
impl Adapter for Proxy {
    fn describe(&self) -> &'static str {
        "tcp-fault-proxy"
    }
    fn probe_capabilities(&self) -> &'static [&'static str] {
        &["drop_response"]
    }
    fn fidelity(&self) -> &'static str {
        "protocol"
    }
    fn provision(&mut self) -> Result<()> {
        let upstream = self
            .upstream
            .get()
            .copied()
            .ok_or_else(|| unavailable("upstream is not provisioned"))?;
        let (id, link, events) = (self.id.clone(), self.link.clone(), self.events.clone());
        self.task = Some(start(&self.endpoint, 0, move |l| {
            relay(l, upstream, id, link, events)
        })?);
        Ok(())
    }
    fn execute(&mut self, req: Request<'_>) -> Result<Reply> {
        let mut link = lock(&self.link);
        match req {
            Request::Action(_) => Err(AdapterError::Unsupported),
            Request::Inject(f) if link.fault.is_none() && f.effect == "drop_response" => {
                link.fault = Some((f.id.clone(), f.params.count));
                Ok(Reply::Changed)
            }
            Request::Restore(id) if link.fault.as_ref().is_some_and(|(h, _)| h == id) => {
                link.fault = None;
                Ok(Reply::Changed)
            }
            _ => Err(AdapterError::Fault),
        }
    }
    fn observe(&self) -> Option<Snapshot> {
        let link = lock(&self.link);
        let active = link.fault.as_ref().map(|(id, _)| id.clone());
        Some(Snapshot {
            view: json!({"upstream":self.upstream_id,"active_fault":active,
                "forwarded":link.forwarded,"dropped":link.dropped,"failed":link.failed}),
            active,
            raw: vec![],
        })
    }
    fn endpoint(&self) -> Option<SocketAddr> {
        self.endpoint.get().copied()
    }
    fn take_task(&mut self) -> Option<Task> {
        self.task.take()
    }
    fn teardown(&mut self) -> Result<()> {
        if lock(&self.link).fault.is_some() {
            return Err(AdapterError::Fault);
        }
        Ok(())
    }
}

async fn relay(
    listener: TcpListener,
    upstream: SocketAddr,
    id: String,
    link: Arc<Mutex<Link>>,
    events: Events,
) -> io::Result<()> {
    for _ in 0..MAX_EXCHANGES {
        let (mut client, _) = listener.accept().await?;
        let Ok(Ok(response)) = timeout(DEADLINE, exchange(&mut client, upstream)).await else {
            lock(&link).failed += 1;
            continue;
        };
        // A drop is only consumed once the upstream has sent a complete reply.
        let dropped = {
            let state = &mut *lock(&link);
            match &mut state.fault {
                Some((handle, left)) if *left > 0 && !response.is_empty() => {
                    *left -= 1;
                    state.dropped += 1;
                    Some(handle.clone())
                }
                _ => None,
            }
        };
        if let Some(fault) = dropped {
            let payload = json!({"fault":fault,"bytes":response.len()});
            emit(&events, &id, "proxy.response_dropped", payload);
            continue;
        }
        let sent = timeout(DEADLINE, client.write_all(&response)).await;
        let state = &mut *lock(&link);
        if matches!(sent, Ok(Ok(()))) {
            state.forwarded += 1
        } else {
            state.failed += 1
        }
    }
    emit(
        &events,
        &id,
        "proxy.quota_exhausted",
        json!({"exchanges":MAX_EXCHANGES}),
    );
    Ok(())
}

/// Forwards the request until the upstream closes and returns the buffered reply.
async fn exchange(client: &mut TcpStream, upstream: SocketAddr) -> io::Result<Vec<u8>> {
    let mut origin = TcpStream::connect(upstream).await?;
    let (mut from_client, _) = client.split();
    let (mut from_origin, mut to_origin) = origin.split();
    let mut response = Vec::new();
    {
        let forward = async {
            let mut request = (&mut from_client).take(MAX_JOB as u64);
            tokio::io::copy(&mut request, &mut to_origin).await?;
            to_origin.shutdown().await
        };
        let mut incoming = (&mut from_origin).take(MAX_REPLY as u64 + 1);
        let back = incoming.read_to_end(&mut response);
        tokio::pin!(forward, back);
        // Clients usually keep writing open while they wait for the reply.
        let mut sent = false;
        loop {
            tokio::select! {
                r = &mut forward, if !sent => { r?; sent = true; }
                r = &mut back => { r?; break; }
            }
        }
    }
    if response.len() > MAX_REPLY {
        return Err(io::Error::other("upstream reply too large"));
    }
    Ok(response)
}

/// The synthetic cashier's side of a protocol action. A missing or unreadable reply
/// after the request was sent is `OutcomeUnknown`: the payment may have committed.
pub(crate) async fn call(addr: SocketAddr, a: &Action) -> Outcome {
    let Ok(mut stream) = TcpStream::connect(addr).await else {
        return Outcome::RuntimeUnavailable;
    };
    if a.operation == Operation::PrintReceipt {
        let sent = async {
            stream.write_all(&escpos(a.args())).await?;
            stream.shutdown().await
        };
        return if sent.await.is_ok() {
            Outcome::Ok
        } else {
            Outcome::Error
        };
    }
    let body = serde_json::to_vec(a.args()).expect("typed arguments serialize");
    let mut request = format!(
        "POST /payments HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    request.extend(body);
    let mut response = Vec::new();
    let exchange = async {
        stream.write_all(&request).await?;
        (&mut stream)
            .take(MAX_REPLY as u64)
            .read_to_end(&mut response)
            .await
    };
    if exchange.await.is_err() {
        return Outcome::OutcomeUnknown;
    }
    let mut headers = [httparse::EMPTY_HEADER; 16];
    let mut parsed = httparse::Response::new(&mut headers);
    match (parsed.parse(&response), parsed.code) {
        (Ok(httparse::Status::Complete(_)), Some(200)) => Outcome::Ok,
        (Ok(httparse::Status::Complete(_)), Some(_)) => Outcome::Error,
        _ => Outcome::OutcomeUnknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_spec::{ActorId, Expected, Fault, Params};
    use tokio::sync::mpsc;

    const PAY: &str =
        r#"{"order_id":"ORD-1","amount_minor":2450,"currency":"MYR","idempotency_key":"k-1"}"#;
    fn id(s: &str) -> ResourceId {
        ResourceId(s.into())
    }
    fn post(body: &str) -> Vec<u8> {
        let head = format!(
            "POST /payments HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        (head + body).into_bytes()
    }
    async fn exchange(addr: SocketAddr, msg: &[u8]) -> Vec<u8> {
        timeout(DEADLINE, async {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(msg).await.unwrap();
            stream.shutdown().await.unwrap();
            let mut bytes = vec![];
            stream.read_to_end(&mut bytes).await.unwrap();
            bytes
        })
        .await
        .expect("client deadline")
    }
    async fn stop(adapter: &mut dyn Adapter) {
        let task = adapter.take_task().unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        adapter.teardown().unwrap();
    }
    fn kinds(rx: &mut mpsc::UnboundedReceiver<Event>) -> Vec<&'static str> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|e| e.kind)
            .collect()
    }

    #[tokio::test]
    async fn sandbox_rejects_malformed_requests_without_capturing() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut pay = HttpPayment::new(
            &id("pay"),
            "MYR",
            Payment::default(),
            Endpoint::default(),
            tx,
        );
        pay.provision().unwrap();
        let addr = pay.endpoint().unwrap();
        assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
        let bad = [
            (b"GET /payments HTTP/1.1\r\n\r\n".to_vec(), 405),
            (b"POST /refunds HTTP/1.1\r\nContent-Length: 0\r\n\r\n".to_vec(), 404),
            (b"POST /payments HTTP/1.1\r\n\r\n".to_vec(), 400),
            (b"POST /payments HTTP/1.1\r\nContent-Length: 5000\r\n\r\n".to_vec(), 400),
            (b"POST /payments HTTP/1.1\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n".to_vec(), 400),
            (b"POST /payments HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 0\r\n\r\n".to_vec(), 400),
            (b"POST /payments HTTP/1.1\r\nContent-Length: 9\r\n\r\n{}".to_vec(), 400),
            (post(&PAY.replace("MYR", "USD")), 400),
            (post(&PAY.replace("2450", "0")), 400),
            (post(&PAY.replace("ORD-1", "ORD 1")), 400),
            (post(&PAY.replace(r#","idempotency_key":"k-1""#, "")), 400),
            (post(&PAY.replace('}', r#","tip":1}"#)), 400),
        ];
        let rejected = bad.len();
        for (msg, code) in bad {
            let reply = exchange(addr, &msg).await;
            let text = String::from_utf8_lossy(&msg);
            assert!(
                reply.starts_with(format!("HTTP/1.1 {code} ").as_bytes()),
                "{text}"
            );
        }
        assert_eq!(pay.observe().unwrap().view["captures"], json!([]));
        assert!(
            exchange(addr, &post(PAY))
                .await
                .starts_with(b"HTTP/1.1 200 OK")
        );
        assert!(
            exchange(addr, &post(PAY))
                .await
                .starts_with(b"HTTP/1.1 200 OK")
        );
        let conflict = exchange(addr, &post(&PAY.replace("2450", "2451"))).await;
        assert!(conflict.starts_with(b"HTTP/1.1 409 Conflict"));
        let view = pay.observe().unwrap().view;
        assert_eq!(view["captures"].as_array().unwrap().len(), 1);
        assert_eq!(view["total_minor"], 2450);
        let seen = kinds(&mut rx);
        assert!(
            seen[..rejected]
                .iter()
                .all(|k| *k == "payment.request_rejected")
        );
        assert_eq!(
            seen[rejected..],
            ["payment.captured", "payment.reconciled", "payment.conflict"]
        );
        stop(&mut pay).await;
        crate::assert_refused(addr).await;
    }

    #[tokio::test]
    async fn dropped_reply_is_scoped_to_the_link_and_still_commits() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let upstream = Endpoint::default();
        let mut pay = HttpPayment::new(
            &id("pay"),
            "MYR",
            Payment::default(),
            upstream.clone(),
            tx.clone(),
        );
        let mut link = Proxy::new(&id("link"), &id("pay"), upstream, Endpoint::default(), tx);
        assert!(matches!(
            link.provision(),
            Err(AdapterError::Unavailable(_))
        ));
        pay.provision().unwrap();
        link.provision().unwrap();
        let fault = Fault {
            id: "drop".into(),
            resource: id("link"),
            effect: "drop_response".into(),
            params: Params {
                count: 1,
                method: None,
                path: None,
            },
        };
        link.execute(Request::Inject(&fault)).unwrap();
        let (direct, via) = (pay.endpoint().unwrap(), link.endpoint().unwrap());
        assert!(
            exchange(direct, &post(PAY))
                .await
                .starts_with(b"HTTP/1.1 200 OK")
        );
        let other = post(&PAY.replace("k-1", "k-2"));
        assert!(exchange(via, &other).await.is_empty());
        assert!(exchange(via, &other).await.starts_with(b"HTTP/1.1 200 OK"));
        let view = link.observe().unwrap().view;
        assert_eq!(
            [&view["dropped"], &view["forwarded"], &view["failed"]],
            [1, 1, 0]
        );
        assert_eq!(pay.observe().unwrap().view["total_minor"], 4900);
        assert_eq!(
            kinds(&mut rx),
            [
                "payment.captured",
                "payment.captured",
                "proxy.response_dropped",
                "payment.reconciled"
            ]
        );
        assert!(matches!(link.teardown(), Err(AdapterError::Fault)));
        assert!(link.execute(Request::Restore("other")).is_err());
        link.execute(Request::Restore("drop")).unwrap();
        assert!(link.observe().unwrap().active.is_none());
        stop(&mut link).await;
        stop(&mut pay).await;
        for addr in [direct, via] {
            crate::assert_refused(addr).await;
        }
    }

    #[tokio::test]
    async fn printer_keeps_raw_jobs_and_reports_rejections() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut printer = TcpPrinter::new(
            &id("printer"),
            7,
            Endpoint::default(),
            tx,
            Secrets::default(),
        );
        printer.provision().unwrap();
        let addr = printer.endpoint().unwrap();
        let raw = b"\x1b@Table 7\n\x1dV\x00\xff";
        exchange(addr, raw).await;
        exchange(addr, b"").await;
        let event = rx.recv().await.unwrap();
        let (origin, kind, row) = (event.origin, event.kind, event.payload);
        assert_eq!((origin.as_str(), kind), ("printer", "printer.job_received"));
        assert_eq!(row["receipt_id"], "rcpt-7-1");
        assert_eq!(row["sha256"], sim_spec::sha256(raw));
        assert_eq!(
            (&row["cuts"], &row["complete_preview"]),
            (&json!(1), &json!(false))
        );
        assert_eq!(rx.recv().await.unwrap().kind, "printer.job_rejected");
        let snap = printer.observe().unwrap();
        assert_eq!(snap.raw, [raw.to_vec()]);
        assert_eq!(snap.view["rejected_jobs"], 1);
        stop(&mut printer).await;
        assert!(printer.observe().unwrap().raw.is_empty());
        crate::assert_refused(addr).await;
    }

    #[tokio::test]
    async fn client_outcomes_follow_the_wire() {
        let action = |operation| Action {
            actor: ActorId("cashier".into()),
            operation,
            timeout_ms: 1000,
            args: serde_json::from_str(PAY).unwrap(),
            selector: None,
            text: None,
            direction: None,
            permissions: None,
            expect_change: false,
            expect_outcome: Expected::default(),
        };
        let closed = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap();
        crate::assert_refused(closed).await;
        for op in [Operation::SubmitPayment, Operation::PrintReceipt] {
            assert_eq!(call(closed, &action(op)).await, Outcome::RuntimeUnavailable);
        }
        for (answer, expected) in [
            (&b""[..], Outcome::OutcomeUnknown),
            (b"garbage", Outcome::OutcomeUnknown),
            (b"HTTP/1.1 409 Conflict\r\n\r\n", Outcome::Error),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n", Outcome::Ok),
        ] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = async {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut request = vec![];
                while !request.ends_with(b"}") {
                    let mut chunk = [0; 512];
                    let n = s.read(&mut chunk).await.unwrap();
                    request.extend_from_slice(&chunk[..n]);
                }
                assert!(request.starts_with(b"POST /payments HTTP/1.1\r\n"));
                s.write_all(answer).await.unwrap();
            };
            let pay = action(Operation::SubmitPayment);
            let (outcome, ()) = tokio::join!(call(addr, &pay), server);
            assert_eq!(outcome, expected);
        }
    }

    #[tokio::test]
    async fn printer_stops_at_its_exchange_quota() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut printer = TcpPrinter::new(
            &id("printer"),
            1,
            Endpoint::default(),
            tx,
            Secrets::default(),
        );
        printer.provision().unwrap();
        let addr = printer.endpoint().unwrap();
        for _ in 0..MAX_EXCHANGES {
            exchange(addr, b"").await;
        }
        // The server ends by itself and closes its listener.
        assert!(printer.take_task().unwrap().await.unwrap().is_ok());
        let seen = kinds(&mut rx);
        assert_eq!(seen.len(), MAX_EXCHANGES + 1);
        assert_eq!(seen.last(), Some(&"printer.quota_exhausted"));
        assert_eq!(
            printer.observe().unwrap().view["rejected_jobs"],
            MAX_EXCHANGES
        );
        crate::assert_refused(addr).await;
    }
}
