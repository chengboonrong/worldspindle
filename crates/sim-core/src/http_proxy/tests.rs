use super::*;
use crate::protocol::Event;
use sim_spec::{Fault as Inject, Params};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc::{UnboundedReceiver, unbounded_channel},
};

const OK: &str = "HTTP/1.1 201 Created\r\nContent-Length: 2\r\nX-Kept: yes\r\n\r\nhi";

/// A backend that answers each request with `answer` and records the raw requests.
async fn backend(answer: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let log = log.clone();
            tokio::spawn(async move {
                let mut raw = String::new();
                let mut buf = [0; 4096];
                // The proxy opens one connection per request.
                while !(raw.contains("\r\n\r\n") && (raw.starts_with("GET") || raw.ends_with("!")))
                {
                    let n = stream.read(&mut buf).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    raw += std::str::from_utf8(&buf[..n]).unwrap();
                }
                lock(&log).push(raw);
                stream.write_all(answer.as_bytes()).await.unwrap();
            });
        }
    });
    (port, seen)
}
fn proxy(upstream: u16) -> (HttpProxy, SocketAddr, UnboundedReceiver<Event>) {
    let (tx, rx) = unbounded_channel();
    let mut proxy = HttpProxy::new(
        &ResourceId("net".into()),
        0,
        upstream,
        Endpoint::default(),
        tx,
    );
    proxy.provision().unwrap();
    let addr = proxy.endpoint().unwrap();
    (proxy, addr, rx)
}
fn drop_post(count: u32) -> Inject {
    Inject {
        id: "lost".into(),
        resource: ResourceId("net".into()),
        effect: "drop_response".into(),
        params: Params {
            count,
            method: Some("POST".into()),
            path: Some("/orders".into()),
        },
    }
}
/// Sends one request on its own connection. An empty reply is a closed connection.
async fn send(addr: SocketAddr, method: &str, path: &str) -> String {
    let body = if method == "GET" { "" } else { "order!" };
    let length = body.len();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: app\r\nAuthorization: Bearer t\r\nContent-Length: {length}\r\nConnection: close, x-hop\r\nX-Hop: 1\r\n\r\n{body}"
    );
    raw(addr, &request).await
}
async fn raw(addr: SocketAddr, request: &str) -> String {
    timeout(Duration::from_secs(5), async {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        let _ = stream.read_to_string(&mut reply).await;
        reply
    })
    .await
    .expect("client deadline")
}
fn view(p: &HttpProxy) -> (u64, u64, u64) {
    let v = p.observe().unwrap().view;
    let n = |k: &str| v[k].as_u64().unwrap();
    (n("forwarded"), n("dropped"), n("failed"))
}

#[tokio::test]
async fn requests_and_replies_pass_through_unchanged() {
    let (port, seen) = backend(OK).await;
    let (p, addr, _rx) = proxy(port);
    assert!(addr.ip().is_loopback());
    let reply = send(addr, "POST", "/orders?select=id").await;
    assert!(reply.starts_with("HTTP/1.1 201"), "{reply}");
    assert!(reply.to_lowercase().contains("x-kept: yes") && reply.ends_with("\r\n\r\nhi"));
    let sent = lock(&seen)[0].to_lowercase();
    assert!(
        sent.starts_with("post /orders?select=id http/1.1"),
        "{sent}"
    );
    assert!(sent.contains("host: app") && sent.contains("authorization: bearer t"));
    assert!(sent.ends_with("\r\n\r\norder!"));
    assert!(!sent.contains("x-hop"), "{sent}");
    assert_eq!(view(&p), (1, 0, 0));
}

#[tokio::test]
async fn only_the_next_matching_request_loses_its_reply_after_the_backend_has_it() {
    let (port, seen) = backend(OK).await;
    let (mut p, addr, mut rx) = proxy(port);
    p.execute(Request::Inject(&drop_post(1))).unwrap();
    // Another method, another path and a longer path are untouched.
    for (method, path) in [
        ("GET", "/orders"),
        ("POST", "/order"),
        ("POST", "/orders/1"),
    ] {
        assert!(
            send(addr, method, path).await.contains("201"),
            "{method} {path}"
        );
    }
    assert_eq!(send(addr, "POST", "/orders?token=hidden").await, "");
    assert_eq!(
        lock(&seen).len(),
        4,
        "the backend answered the lost request"
    );
    // The user's second try goes through.
    assert!(send(addr, "POST", "/orders").await.contains("201"));
    assert_eq!(view(&p), (4, 1, 0));
    let event = rx.try_recv().unwrap();
    assert_eq!(
        (&*event.origin, event.kind),
        ("net", "proxy.response_dropped")
    );
    // No query, headers or body.
    assert_eq!(
        event.payload,
        json!({"fault":"lost","method":"POST","path":"/orders","status":201})
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn a_reused_connection_still_loses_only_the_chosen_reply() {
    let (port, _) = backend(OK).await;
    let (mut p, addr, _rx) = proxy(port);
    p.execute(Request::Inject(&drop_post(1))).unwrap();
    let get = "GET /orders HTTP/1.1\r\nHost: app\r\n\r\n";
    let post = "POST /orders HTTP/1.1\r\nHost: app\r\nContent-Length: 6\r\n\r\norder!";
    let reply = raw(addr, &format!("{get}{post}")).await;
    assert_eq!(reply.matches("HTTP/1.1 201").count(), 1, "{reply}");
    assert_eq!(view(&p), (1, 1, 0));
}

#[tokio::test]
async fn an_unanswered_request_does_not_use_up_the_drop() {
    // Reserve a port and close it, so the backend refuses.
    let closed = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let (mut p, addr, mut rx) = proxy(port);
    p.execute(Request::Inject(&drop_post(1))).unwrap();
    assert!(
        send(addr, "POST", "/orders")
            .await
            .starts_with("HTTP/1.1 502")
    );
    assert!(
        send(addr, "GET", "/orders")
            .await
            .starts_with("HTTP/1.1 502")
    );
    assert!(rx.try_recv().is_err());
    assert_eq!(view(&p), (0, 0, 2));
    assert_eq!(lock(&p.shared.link).fault.as_ref().unwrap().left, 1);
}

#[tokio::test]
async fn a_reply_cut_short_is_a_failure_and_not_a_drop() {
    let (port, _) = backend("HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\npart").await;
    let (mut p, addr, mut rx) = proxy(port);
    p.execute(Request::Inject(&drop_post(1))).unwrap();
    assert!(
        send(addr, "POST", "/orders")
            .await
            .starts_with("HTTP/1.1 502")
    );
    assert!(rx.try_recv().is_err());
    assert_eq!(view(&p), (0, 0, 1));
}

#[tokio::test]
async fn a_restored_fault_stops_and_teardown_refuses_an_active_one() {
    let (port, _) = backend(OK).await;
    let (mut p, addr, _rx) = proxy(port);
    assert!(p.execute(Request::Restore("lost")).is_err());
    p.execute(Request::Inject(&drop_post(9))).unwrap();
    assert!(p.execute(Request::Inject(&drop_post(1))).is_err());
    assert!(p.execute(Request::Restore("other")).is_err());
    assert!(p.teardown().is_err());
    assert_eq!(p.observe().unwrap().active.as_deref(), Some("lost"));
    p.execute(Request::Restore("lost")).unwrap();
    assert!(send(addr, "POST", "/orders").await.contains("201"));
    assert!(p.teardown().is_ok());
}

#[tokio::test]
async fn chunked_and_old_http_replies_arrive_whole() {
    for answer in [
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n",
        "HTTP/1.0 200 OK\r\nContent-Length: 5\r\n\r\nabcde",
    ] {
        let (port, _) = backend(answer).await;
        let (_p, addr, _rx) = proxy(port);
        let reply = send(addr, "GET", "/").await;
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(reply.replace("\r\n", "").contains("abc"), "{reply}");
        assert!(reply.contains("de"), "{reply}");
    }
}

#[tokio::test]
async fn tunnels_are_refused_and_never_reach_another_host() {
    let (port, seen) = backend(OK).await;
    let (_p, addr, _rx) = proxy(port);
    let connect =
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n";
    assert!(raw(addr, connect).await.starts_with("HTTP/1.1 501"));
    let upgrade =
        "GET /ws HTTP/1.1\r\nHost: app\r\nConnection: Upgrade, close\r\nUpgrade: websocket\r\n\r\n";
    assert!(raw(addr, upgrade).await.starts_with("HTTP/1.1 501"));
    assert!(lock(&seen).is_empty());
    // A full URL still goes to the configured backend only.
    let absolute =
        "GET http://example.com/x HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n";
    assert!(raw(addr, absolute).await.contains("201"));
    assert_eq!(lock(&seen).len(), 1);
}

#[tokio::test]
async fn a_busy_port_names_itself_and_stopping_closes_connections() {
    let (port, _) = backend(OK).await;
    let (mut p, addr, _rx) = proxy(port);
    let (tx, _rx2) = unbounded_channel();
    let id = ResourceId("two".into());
    let mut second = HttpProxy::new(&id, addr.port(), port, Endpoint::default(), tx);
    let error = second.provision().unwrap_err().to_string();
    assert!(error.contains(&addr.to_string()), "{error}");

    let mut idle = TcpStream::connect(addr).await.unwrap();
    idle.write_all(b"GET /orders HTTP/1.1\r\nHost: app\r\n\r\n")
        .await
        .unwrap();
    let mut buf = [0; 512];
    assert!(idle.read(&mut buf).await.unwrap() > 0);
    let task = p.take_task().unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let end = timeout(Duration::from_secs(2), idle.read(&mut buf)).await;
    assert!(matches!(end, Ok(Ok(0) | Err(_))), "{end:?}");
    assert!(TcpStream::connect(addr).await.is_err());
}

#[tokio::test]
async fn an_app_that_hangs_up_first_does_not_use_up_the_drop() {
    // Accepts and never answers.
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let (mut p, addr, mut rx) = proxy(silent.local_addr().unwrap().port());
    p.execute(Request::Inject(&drop_post(1))).unwrap();
    let left = || lock(&p.shared.link).fault.as_ref().unwrap().left;
    let mut app = TcpStream::connect(addr).await.unwrap();
    let post = "POST /orders HTTP/1.1\r\nHost: app\r\nContent-Length: 6\r\n\r\norder!";
    app.write_all(post.as_bytes()).await.unwrap();
    let _backend = silent.accept().await.unwrap();
    assert_eq!(left(), 0);
    drop(app);
    timeout(Duration::from_secs(2), async {
        while left() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the drop goes back");
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn an_ignorable_upgrade_and_a_chunked_get_body_reach_the_backend() {
    let (port, seen) = backend(OK).await;
    let (_p, addr, _rx) = proxy(port);
    let h2c = "POST /orders HTTP/1.1\r\nHost: app\r\nConnection: Upgrade, HTTP2-Settings, close\r\nUpgrade: h2c\r\nHTTP2-Settings: AAMAAABk\r\nContent-Length: 6\r\n\r\norder!";
    assert!(raw(addr, h2c).await.contains("201"));
    let sent = lock(&seen)[0].to_lowercase();
    assert!(!sent.contains("upgrade") && !sent.contains("http2-settings"));
    // The test backend answers a GET at its headers, so read this one by hand.
    let shop = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let (_p, addr, _rx) = proxy(shop.local_addr().unwrap().port());
    let mut app = TcpStream::connect(addr).await.unwrap();
    let get =
        "GET / HTTP/1.1\r\nHost: app\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
    app.write_all(get.as_bytes()).await.unwrap();
    let (mut stream, _) = shop.accept().await.unwrap();
    let mut got = String::new();
    timeout(Duration::from_secs(2), async {
        let mut buf = [0; 1024];
        while !got.ends_with("0\r\n\r\n") {
            let n = stream.read(&mut buf).await.unwrap();
            assert!(n > 0, "{got}");
            got += std::str::from_utf8(&buf[..n]).unwrap();
        }
    })
    .await
    .expect("the whole body");
    assert!(got.contains("abc"), "{got}");
}

/// Reads one chunked request on the backend side, up to its trailer section.
async fn read_chunked(shop: &TcpListener, end: &str) -> String {
    let (mut stream, _) = shop.accept().await.unwrap();
    let mut got = String::new();
    timeout(Duration::from_secs(2), async {
        let mut buf = [0; 1024];
        while !got.ends_with(end) {
            let n = stream.read(&mut buf).await.unwrap();
            assert!(n > 0, "{got}");
            got += std::str::from_utf8(&buf[..n]).unwrap();
        }
    })
    .await
    .expect("the whole body");
    got.to_lowercase()
}

#[tokio::test]
async fn transfer_codings_and_trailers_reach_the_backend() {
    let shop = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let (_p, addr, _rx) = proxy(shop.local_addr().unwrap().port());
    let mut app = TcpStream::connect(addr).await.unwrap();
    let post = "POST /orders HTTP/1.1\r\nHost: app\r\nTransfer-Encoding: gzip, chunked\r\nTrailer: X-Sum\r\n\r\n3\r\nabc\r\n0\r\nX-Sum: 9\r\n\r\n";
    app.write_all(post.as_bytes()).await.unwrap();
    let got = read_chunked(&shop, "x-sum: 9\r\n\r\n").await;
    assert!(got.contains("transfer-encoding: gzip, chunked"), "{got}");
    assert!(got.contains("trailer: x-sum"), "{got}");
}

#[tokio::test]
async fn an_app_that_half_closes_is_counted_as_failed() {
    // Accepts and never answers, so the request is surely on its way first.
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let (p, addr, _rx) = proxy(silent.local_addr().unwrap().port());
    let mut app = TcpStream::connect(addr).await.unwrap();
    app.write_all(b"GET /orders HTTP/1.1\r\nHost: app\r\n\r\n")
        .await
        .unwrap();
    let _backend = silent.accept().await.unwrap();
    app.shutdown().await.unwrap();
    let mut reply = String::new();
    let _ = timeout(Duration::from_secs(2), app.read_to_string(&mut reply)).await;
    // A known limit: no reply goes out, but the loss is not silent.
    timeout(Duration::from_secs(2), async {
        while view(&p) == (0, 0, 0) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("counted");
    assert_eq!(view(&p), (0, 0, 1), "{reply}");
}
