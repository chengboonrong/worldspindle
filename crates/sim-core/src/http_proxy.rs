//! A fault proxy in front of the user's own local backend (ADR 0012). It passes
//! HTTP/1.1 through and can lose the reply to one chosen request after the backend
//! has answered it. It binds and connects to IPv4 loopback only.
use crate::{
    adapters::{Adapter, AdapterError, Reply, Request, Result, Snapshot},
    protocol::{Endpoint, Events, Task, emit, lock, start},
};
use http_body_util::{BodyExt, Either, Empty};
use hyper::{
    Method, Response, StatusCode, Version,
    body::{Bytes, Incoming},
    header::{self, HeaderMap, HeaderName},
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::json;
use sim_spec::ResourceId;
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::timeout,
};

const MAX_CONNECTIONS: usize = 64;
/// An app's own timeout is usually shorter, so this only bounds a stuck backend.
const ANSWER_LIMIT: Duration = Duration::from_secs(60);
/// These describe one connection, not the message, so a proxy must not pass them on.
/// `Transfer-Encoding` stays: hyper redoes the chunked framing, and any other coding
/// is still applied to the body it hands on. `Trailer` stays so trailer fields pass.
const HOP_BY_HOP: [HeaderName; 6] = [
    header::CONNECTION,
    HeaderName::from_static("keep-alive"),
    header::TE,
    header::UPGRADE,
    header::PROXY_AUTHORIZATION,
    header::PROXY_AUTHENTICATE,
];

struct Fault {
    id: String,
    method: String,
    path: String,
    left: u32,
}
#[derive(Default)]
struct Link {
    fault: Option<Fault>,
    forwarded: usize,
    dropped: usize,
    failed: usize,
}
impl Link {
    fn active(&mut self, id: &str) -> Option<&mut Fault> {
        self.fault.as_mut().filter(|f| f.id == id)
    }
}
struct Shared {
    id: String,
    upstream: SocketAddr,
    link: Mutex<Link>,
    events: Events,
}

pub(crate) struct HttpProxy {
    listen: u16,
    endpoint: Endpoint,
    shared: Arc<Shared>,
    task: Option<Task>,
}
impl HttpProxy {
    pub fn new(
        id: &ResourceId,
        listen: u16,
        upstream_port: u16,
        endpoint: Endpoint,
        events: Events,
    ) -> Self {
        Self {
            listen,
            endpoint,
            shared: Arc::new(Shared {
                id: id.0.clone(),
                upstream: (Ipv4Addr::LOCALHOST, upstream_port).into(),
                link: Default::default(),
                events,
            }),
            task: None,
        }
    }
}
impl Adapter for HttpProxy {
    fn describe(&self) -> &'static str {
        "http-fault-proxy"
    }
    fn probe_capabilities(&self) -> &'static [&'static str] {
        &["drop_response"]
    }
    fn fidelity(&self) -> &'static str {
        "protocol"
    }
    fn provision(&mut self) -> Result<()> {
        let shared = self.shared.clone();
        self.task = Some(start(&self.endpoint, self.listen, move |l| {
            serve(l, shared)
        })?);
        Ok(())
    }
    fn execute(&mut self, req: Request<'_>) -> Result<Reply> {
        let mut link = lock(&self.shared.link);
        match req {
            Request::Action(_) => return Err(AdapterError::Unsupported),
            Request::Inject(f) if link.fault.is_none() && f.effect == "drop_response" => {
                let (Some(method), Some(path)) = (&f.params.method, &f.params.path) else {
                    return Err(AdapterError::Fault);
                };
                link.fault = Some(Fault {
                    id: f.id.clone(),
                    method: method.clone(),
                    path: path.clone(),
                    left: f.params.count,
                });
            }
            Request::Restore(id) if link.active(id).is_some() => link.fault = None,
            _ => return Err(AdapterError::Fault),
        }
        Ok(Reply::Changed)
    }
    fn observe(&self) -> Option<Snapshot> {
        let link = lock(&self.shared.link);
        let active = link.fault.as_ref().map(|f| f.id.clone());
        Some(Snapshot {
            view: json!({"upstream":self.shared.upstream.to_string(),"active_fault":active,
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
        if lock(&self.shared.link).fault.is_some() {
            return Err(AdapterError::Fault);
        }
        Ok(())
    }
}

/// Dropping this future, as the runner does at cleanup, closes every connection.
async fn serve(listener: TcpListener, shared: Arc<Shared>) -> io::Result<()> {
    let mut clients = JoinSet::new();
    loop {
        while clients.try_join_next().is_some() {}
        if clients.len() >= MAX_CONNECTIONS {
            clients.join_next().await;
        }
        let (client, _) = listener.accept().await?;
        let shared = shared.clone();
        clients.spawn(async move {
            // Owned by this client, so they end with it.
            let upstreams = Arc::new(Mutex::new(JoinSet::new()));
            let service = service_fn(move |req| {
                let (shared, upstreams) = (shared.clone(), upstreams.clone());
                async move {
                    let mut unfinished = Unfinished(Some(&shared));
                    let reply = forward(req, &shared, &upstreams).await;
                    unfinished.0 = None;
                    reply
                }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .serve_connection(TokioIo::new(client), service)
                .await;
        });
    }
}

/// Returned to hyper, which then closes the client's connection without a reply.
#[derive(Debug, thiserror::Error)]
#[error("reply withheld")]
struct Withheld;

type Body = Either<Incoming, Empty<Bytes>>;
fn status(code: StatusCode) -> Response<Body> {
    let mut reply = Response::new(Either::Right(Empty::new()));
    *reply.status_mut() = code;
    reply
}
fn end_to_end(headers: &mut HeaderMap) {
    // `Connection` can name further headers that belong to the connection.
    let named: Vec<HeaderName> = (headers.get_all(header::CONNECTION).iter())
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|name| name.trim().parse().ok())
        .collect();
    // Kept even when named: without it hyper would take a GET body for no body.
    for name in HOP_BY_HOP.iter().chain(&named) {
        if name != header::TRANSFER_ENCODING {
            headers.remove(name);
        }
    }
}

/// A request hyper gave up on because the app hung up, or half-closed, before its
/// reply: no reply went out, so it counts as failed.
struct Unfinished<'a>(Option<&'a Shared>);
impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        if let Some(shared) = self.0 {
            lock(&shared.link).failed += 1;
        }
    }
}

/// One of the fault's drops, held by a request. It goes back if no reply was lost:
/// the backend gave no full answer, or the app hung up first and hyper dropped us.
/// ponytail: hyper misses a hang-up behind unread pipelined bytes; watch the socket if an app pipelines.
struct Claim<'a> {
    shared: &'a Shared,
    id: String,
    used: bool,
}
impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if !self.used
            && let Some(f) = lock(&self.shared.link).active(&self.id)
        {
            f.left += 1;
        }
    }
}

async fn forward(
    mut req: hyper::Request<Incoming>,
    shared: &Shared,
    upstreams: &Mutex<JoinSet<()>>,
) -> std::result::Result<Response<Body>, Withheld> {
    // ponytail: no WebSocket or CONNECT tunnels; add hyper::upgrade when an app needs one.
    // Other upgrades, such as h2c, are offers a server may ignore, so they are only removed.
    let websocket = (req.headers().get_all(header::UPGRADE).iter())
        .any(|v| v.as_bytes().to_ascii_lowercase().starts_with(b"websocket"));
    if req.method() == Method::CONNECT || websocket {
        lock(&shared.link).failed += 1;
        return Ok(status(StatusCode::NOT_IMPLEMENTED));
    }
    let (method, path) = (req.method().to_string(), req.uri().path().to_owned());
    // Claimed on arrival: a request already under way when the fault starts is not
    // the next one, and two at once cannot both take the last drop.
    let claimed = match &mut lock(&shared.link).fault {
        Some(f) if f.left > 0 && f.method == method && f.path == path => {
            f.left -= 1;
            let id = f.id.clone();
            Some(Claim {
                shared,
                id,
                used: false,
            })
        }
        _ => None,
    };
    end_to_end(req.headers_mut());
    // hyper has already told the client to continue.
    req.headers_mut().remove(header::EXPECT);
    *req.version_mut() = Version::HTTP_11;
    let answer = timeout(ANSWER_LIMIT, async {
        let stream = TcpStream::connect(shared.upstream).await.ok()?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .ok()?;
        {
            let mut upstreams = lock(upstreams);
            while upstreams.try_join_next().is_some() {}
            upstreams.spawn(async move {
                let _ = conn.await;
            });
        }
        sender.send_request(req).await.ok()
    });
    let mut answer = answer.await.ok().flatten();
    if let Some(mut claim) = claimed {
        // Read to the end, so the backend has finished before the reply is lost.
        let code = answer.as_ref().map(|a| a.status().as_u16());
        let complete = match &mut answer {
            Some(reply) => timeout(ANSWER_LIMIT, async {
                while let Some(frame) = reply.frame().await {
                    frame?;
                }
                Ok::<_, hyper::Error>(())
            })
            .await
            .is_ok_and(|r| r.is_ok()),
            None => false,
        };
        if complete {
            lock(&shared.link).dropped += 1;
            let payload = json!({"fault":claim.id,"method":method,"path":path,"status":code});
            claim.used = true;
            emit(
                &shared.events,
                &shared.id,
                "proxy.response_dropped",
                payload,
            );
            return Err(Withheld);
        }
        lock(&shared.link).failed += 1;
        return Ok(status(StatusCode::BAD_GATEWAY));
    }
    let Some(mut reply) = answer else {
        lock(&shared.link).failed += 1;
        return Ok(status(StatusCode::BAD_GATEWAY));
    };
    lock(&shared.link).forwarded += 1;
    end_to_end(reply.headers_mut());
    *reply.version_mut() = Version::HTTP_11;
    Ok(reply.map(Either::Left))
}

#[cfg(test)]
mod tests;
