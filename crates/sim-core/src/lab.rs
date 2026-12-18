//! Bounded loopback protocol lab. No caller-supplied upstream, DNS or TLS.
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    fs,
    future::Future,
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Mutex,
    time::timeout,
};

pub(crate) const MAX_JOB: usize = 64 * 1024;
pub(crate) const MAX_JOBS: usize = 64;
pub(crate) const MAX_HEADERS: usize = 8192;
pub(crate) const DEADLINE: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum LabError {
    #[error("lab I/O: {0}")]
    Io(#[from] io::Error),
    #[error("lab manifest: {0}")]
    Json(#[from] serde_json::Error),
    #[error("duration must be 1–600 seconds")]
    Duration,
    #[error("lab {reason}: {source}; manifest {}", manifest.display())]
    Service {
        reason: &'static str,
        source: io::Error,
        manifest: PathBuf,
    },
}

#[derive(Serialize)]
pub(crate) struct Receipt {
    file: String,
    pub bytes: usize,
    pub sha256: String,
    pub preview: String,
    pub complete_preview: bool,
    pub cuts: usize,
}

pub(crate) fn inspect(data: &[u8], index: usize) -> Receipt {
    let mut record = Receipt {
        file: format!("job-{index:03}.bin"),
        bytes: data.len(),
        sha256: sim_spec::sha256(data),
        preview: String::new(),
        complete_preview: true,
        cuts: 0,
    };
    let mut rest = data;
    while !rest.is_empty() {
        rest = match rest {
            [0x1b, b'@', tail @ ..] => tail,
            [0x1d, b'V', 0 | 1 | 48 | 49, tail @ ..] => {
                record.cuts += 1;
                tail
            }
            [b @ (b' '..=b'~' | b'\n' | b'\r'), tail @ ..] => {
                record.preview.push(char::from(*b));
                tail
            }
            _ => {
                record.complete_preview = false;
                break;
            }
        };
    }
    record
}

#[derive(Default)]
struct Printer {
    jobs: Vec<Receipt>,
    rejected: usize,
}

async fn print_jobs(listener: TcpListener, dir: &Path, state: &Mutex<Printer>) -> io::Result<()> {
    loop {
        let (client, _) = listener.accept().await?;
        let mut raw = Vec::new();
        let mut stream = client.take((MAX_JOB + 1) as u64);
        let read = timeout(DEADLINE, stream.read_to_end(&mut raw)).await;
        let mut state = state.lock().await;
        if !matches!(read, Ok(Ok(1..=MAX_JOB))) || state.jobs.len() >= MAX_JOBS {
            state.rejected += 1;
            continue;
        }
        let receipt = inspect(&raw, state.jobs.len() + 1);
        fs::File::create_new(dir.join(&receipt.file))?.write_all(&raw)?;
        state.jobs.push(receipt);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Health,
    Receipts,
}
impl Route {
    fn path(self) -> &'static str {
        match self {
            Self::Health => "/health",
            Self::Receipts => "/receipts",
        }
    }
}

fn parse(buf: &[u8]) -> Result<Route, u16> {
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut req = httparse::Request::new(&mut headers);
    match req.parse(buf) {
        Ok(httparse::Status::Complete(n)) if n == buf.len() => {}
        _ => return Err(400),
    }
    if req.headers.iter().any(|h| {
        h.name.eq_ignore_ascii_case("transfer-encoding")
            || (h.name.eq_ignore_ascii_case("content-length") && h.value != b"0")
    }) {
        return Err(400);
    }
    if req.method != Some("GET") {
        return Err(405);
    }
    match req.path {
        Some("/health") => Ok(Route::Health),
        Some("/receipts") => Ok(Route::Receipts),
        _ => Err(404),
    }
}

async fn request(stream: &mut TcpStream) -> io::Result<Result<Route, u16>> {
    let mut buf = [0; MAX_HEADERS];
    let mut used = 0;
    while used < MAX_HEADERS {
        let n = stream.read(&mut buf[used..]).await?;
        if n == 0 {
            return Ok(Err(400));
        }
        let start = used.saturating_sub(3);
        used += n;
        if buf[start..used].windows(4).any(|w| w == b"\r\n\r\n") {
            return Ok(parse(&buf[..used]));
        }
    }
    Ok(Err(431))
}

pub(crate) async fn reply(client: &mut TcpStream, status: u16, body: Value) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        431 => "Request Header Fields Too Large",
        502 => "Bad Gateway",
        _ => "Bad Request",
    };
    let body = body.to_string();
    let msg = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client.write_all(msg.as_bytes()).await
}

#[derive(Default, Serialize)]
struct Fault {
    enabled: bool,
    upstream_replies: usize,
    dropped: usize,
    forwarded: usize,
}

async fn proxy(
    client: &mut TcpStream,
    upstream: SocketAddr,
    route: Route,
    fault: &mut Fault,
) -> io::Result<()> {
    let mut origin = TcpStream::connect(upstream).await?;
    let msg = format!(
        "GET {} HTTP/1.1\r\nHost: {upstream}\r\nConnection: close\r\n\r\n",
        route.path()
    );
    origin.write_all(msg.as_bytes()).await?;
    let mut bytes = Vec::new();
    origin.take(16385).read_to_end(&mut bytes).await?;
    if bytes.len() > 16384 || !bytes.starts_with(b"HTTP/1.1 200 OK\r\n") {
        return reply(client, 502, json!({"error":502})).await;
    }
    fault.upstream_replies += 1;
    if fault.enabled && fault.dropped == 0 {
        fault.dropped += 1;
        return Ok(());
    }
    client.write_all(&bytes).await?;
    fault.forwarded += 1;
    Ok(())
}

enum Service<'a> {
    Mock(&'a Mutex<Printer>),
    Proxy(SocketAddr, &'a mut Fault),
}

async fn http(
    listener: TcpListener,
    mut service: Service<'_>,
    failures: &mut usize,
) -> io::Result<()> {
    loop {
        let (mut client, _) = listener.accept().await?;
        let exchange = async {
            let route = match request(&mut client).await? {
                Ok(route) => route,
                Err(code) => return reply(&mut client, code, json!({"error":code})).await,
            };
            match &mut service {
                Service::Proxy(addr, fault) => proxy(&mut client, *addr, route, fault).await,
                Service::Mock(printer) => {
                    let body = match route {
                        Route::Health => json!({"status":"ok"}),
                        Route::Receipts => {
                            let state = printer.lock().await;
                            let jobs: Vec<_> = state
                                .jobs
                                .iter()
                                .map(|r| json!({"bytes":r.bytes,"sha256":r.sha256}))
                                .collect();
                            json!({"receipts":jobs})
                        }
                    };
                    reply(&mut client, 200, body).await
                }
            }
        };
        if !matches!(timeout(DEADLINE, exchange).await, Ok(Ok(()))) {
            *failures += 1;
        }
    }
}

pub struct Lab {
    printer: TcpListener,
    mock: TcpListener,
    proxy: TcpListener,
    directory: PathBuf,
    fault: Fault,
}

impl Lab {
    pub async fn bind(out: &Path, drop_first: bool) -> Result<Self, LabError> {
        let local = (Ipv4Addr::LOCALHOST, 0);
        let printer = TcpListener::bind(local).await?;
        let mock = TcpListener::bind(local).await?;
        let proxy = TcpListener::bind(local).await?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        fs::create_dir_all(out)?;
        let directory = out.join(format!("lab-{}-{stamp}", std::process::id()));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&directory)?;
        Ok(Self {
            printer,
            mock,
            proxy,
            directory,
            fault: Fault {
                enabled: drop_first,
                ..Default::default()
            },
        })
    }

    pub fn ready(&self) -> io::Result<Value> {
        Ok(json!({"event":"ready","printer":self.printer.local_addr()?,
            "mock":self.mock.local_addr()?,"proxy":self.proxy.local_addr()?,
            "drop_first_response":self.fault.enabled,"directory":self.directory}))
    }

    pub async fn run(
        self,
        seconds: u16,
        shutdown: impl Future<Output = io::Result<()>>,
    ) -> Result<Value, LabError> {
        if !(1..=600).contains(&seconds) {
            return Err(LabError::Duration);
        }
        let Self {
            printer,
            mock,
            proxy,
            directory,
            mut fault,
        } = self;
        let upstream = mock.local_addr()?;
        let state = Mutex::new(Printer::default());
        let (mut mock_errors, mut proxy_errors) = (0, 0);
        let mut failure = None;
        // No detached tasks. Dropping the service futures closes listeners and
        // in-flight sockets before the manifest is written.
        let reason = tokio::select! {
            biased;
            stop=shutdown=>{stop?;"cancelled"},
            _=tokio::time::sleep(Duration::from_secs(seconds.into()))=>"deadline",
            r=http(proxy,Service::Proxy(upstream,&mut fault),&mut proxy_errors)=>{failure=r.err();"proxy_failed"},
            r=http(mock,Service::Mock(&state),&mut mock_errors)=>{failure=r.err();"mock_failed"},
            r=print_jobs(printer,&directory,&state)=>{failure=r.err();"printer_failed"},
        };
        let printer = state.into_inner();
        let manifest = directory.join("manifest.json");
        let mut report = json!({"reason":reason,"receipts":printer.jobs,"rejected_jobs":printer.rejected,
            "proxy":fault,"mock_io_errors":mock_errors,"proxy_io_errors":proxy_errors});
        if let Some(e) = &failure {
            report["error"] = json!(e.to_string());
        }
        fs::File::create_new(&manifest)?.write_all(&serde_json::to_vec_pretty(&report)?)?;
        if let Some(source) = failure {
            return Err(LabError::Service {
                reason,
                source,
                manifest,
            });
        }
        Ok(
            json!({"event":"stopped","reason":reason,"manifest":manifest,
            "receipts":printer.jobs.len(),"rejected_jobs":printer.rejected,"proxy":fault}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_sequences_are_only_recognized_in_known_data() {
        for mode in [0, 1, 48, 49] {
            let mut raw = b"\x1b@One\r\n\x1dV".to_vec();
            raw.push(mode);
            let r = inspect(&raw, 1);
            assert_eq!(r.preview, "One\r\n");
            assert!(r.complete_preview);
            assert_eq!(r.cuts, 1);
            assert_eq!(r.sha256, sim_spec::sha256(&raw));
        }
        for raw in [
            b"X\x1b".as_slice(),
            b"X\x1dV",
            b"X\x1dV\x41",
            b"X\x1dv0\x1dV\x00",
        ] {
            let r = inspect(raw, 1);
            assert!(!r.complete_preview);
            assert_eq!((r.preview.as_str(), r.cuts), ("X", 0));
        }
    }

    #[test]
    fn only_supported_bodyless_routes_are_allowed() {
        assert_eq!(
            parse(b"GET /health HTTP/1.1\r\nHost: test\r\n\r\n"),
            Ok(Route::Health)
        );
        assert_eq!(parse(b"POST /health HTTP/1.1\r\n\r\n"), Err(405));
        assert_eq!(parse(b"GET /missing HTTP/1.0\r\n\r\n"), Err(404));
        for bad in [
            "GET /health HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
            "GET /health HTTP/1.1\r\nContent-Length: 2\r\n\r\n",
            "GET /health HTTP/1.1\r\n\r\ntrailing",
            "incomplete",
        ] {
            assert_eq!(parse(bad.as_bytes()), Err(400));
        }
    }

    async fn exchange(addr: SocketAddr, msg: &[u8]) -> Vec<u8> {
        timeout(Duration::from_secs(3), async {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(msg).await.unwrap();
            stream.shutdown().await.unwrap();
            let mut bytes = vec![];
            stream.read_to_end(&mut bytes).await.unwrap();
            bytes
        })
        .await
        .expect("lab client deadline")
    }

    #[tokio::test]
    async fn independent_print_observation_scoped_loss_and_teardown() {
        let root = tempfile::tempdir().unwrap();
        let lab = Lab::bind(root.path(), true).await.unwrap();
        let ready = lab.ready().unwrap();
        let addr = |k: &str| ready[k].as_str().unwrap().parse::<SocketAddr>().unwrap();
        let (printer, mock, proxy) = (addr("printer"), addr("mock"), addr("proxy"));
        for a in [printer, mock, proxy] {
            assert_eq!(a.ip(), Ipv4Addr::LOCALHOST);
        }
        let dir = lab.directory.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let raw = b"\x1b@Table 7\n\x1dV\x00\xff";
        let client = async {
            exchange(printer, raw).await;
            exchange(printer, b"").await;
            exchange(printer, &vec![b'x'; MAX_JOB + 1]).await;
            let req = b"GET /receipts HTTP/1.1\r\nHost: local\r\n\r\n";
            let direct = exchange(mock, req).await;
            assert!(direct.starts_with(b"HTTP/1.1 200 OK"));
            let text = String::from_utf8(direct.clone()).unwrap();
            assert!(text.contains(&sim_spec::sha256(raw)));
            assert!(!text.contains("Table 7"));
            let bad = exchange(proxy, b"GET /unknown HTTP/1.0\r\n\r\n").await;
            assert!(bad.starts_with(b"HTTP/1.1 404"));
            assert!(exchange(proxy, req).await.is_empty());
            assert_eq!(exchange(proxy, req).await, direct);
            assert_eq!(exchange(mock, req).await, direct);
            let pending = TcpStream::connect(printer).await.unwrap();
            tx.send(()).unwrap();
            pending
        };
        let (done, pending) = tokio::join!(
            lab.run(15, async {
                rx.await.unwrap();
                Ok(())
            }),
            client
        );
        let result = done.unwrap();
        assert_eq!(result["reason"], "cancelled");
        assert_eq!(result["rejected_jobs"], 2);
        assert_eq!(result["receipts"], 1);
        assert_eq!(
            result["proxy"],
            json!({"enabled":true,"upstream_replies":2,"dropped":1,"forwarded":1})
        );
        drop(pending);
        for a in [printer, mock, proxy] {
            crate::assert_refused(a).await;
        }
        let manifest: Value =
            serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
        let first = &manifest["receipts"][0];
        assert_eq!(first["sha256"], sim_spec::sha256(raw));
        assert_eq!(first["complete_preview"], false);
        assert_eq!(first["cuts"], 1);
        assert_eq!(
            fs::read(dir.join(first["file"].as_str().unwrap())).unwrap(),
            raw
        );
    }

    #[tokio::test]
    async fn full_printer_rejects_overflow_without_overwriting_prior_jobs() {
        let root = tempfile::tempdir().unwrap();
        let lab = Lab::bind(root.path(), false).await.unwrap();
        let printer = lab.printer.local_addr().unwrap();
        let dir = lab.directory.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let client = async {
            exchange(printer, &vec![b'x'; MAX_JOB]).await;
            for i in 1..=MAX_JOBS {
                exchange(printer, &[i as u8]).await;
            }
            tx.send(()).unwrap();
        };
        let (done, ()) = tokio::join!(
            lab.run(15, async {
                rx.await.unwrap();
                Ok(())
            }),
            client
        );
        let done = done.unwrap();
        assert_eq!(done["receipts"], MAX_JOBS);
        assert_eq!(done["rejected_jobs"], 1);
        assert_eq!(
            fs::read(dir.join("job-001.bin")).unwrap(),
            vec![b'x'; MAX_JOB]
        );
        assert_eq!(fs::read(dir.join("job-064.bin")).unwrap(), [63]);
        assert!(!dir.join("job-065.bin").exists());
    }

    #[tokio::test]
    async fn default_proxy_forwards_and_deadline_stops_incomplete_jobs() {
        let root = tempfile::tempdir().unwrap();
        let lab = Lab::bind(root.path(), false).await.unwrap();
        let proxy = lab.proxy.local_addr().unwrap();
        let printer = lab.printer.local_addr().unwrap();
        let client = async {
            let mut pending = TcpStream::connect(printer).await.unwrap();
            pending.write_all(b"incomplete").await.unwrap();
            let reply = exchange(proxy, b"GET /health HTTP/1.0\r\n\r\n").await;
            assert!(reply.starts_with(b"HTTP/1.1 200 OK"));
            pending
        };
        let (done, _pending) = tokio::join!(lab.run(1, std::future::pending()), client);
        let result = done.unwrap();
        assert_eq!(result["reason"], "deadline");
        assert_eq!(result["receipts"], 0);
        assert_eq!(result["proxy"]["dropped"], 0);
        assert_eq!(result["proxy"]["forwarded"], 1);
    }

    #[tokio::test]
    async fn a_failed_listener_still_writes_the_manifest() {
        let root = tempfile::tempdir().unwrap();
        let lab = Lab::bind(root.path(), false).await.unwrap();
        let printer = lab.printer.local_addr().unwrap();
        let dir = lab.directory.clone();
        fs::write(dir.join("job-001.bin"), b"occupied").unwrap();
        let client = async {
            let mut job = TcpStream::connect(printer).await.unwrap();
            job.write_all(b"Table 7\n").await.unwrap();
        };
        let (done, ()) = tokio::join!(lab.run(5, std::future::pending()), client);
        let Err(LabError::Service {
            reason, manifest, ..
        }) = done
        else {
            panic!("expected a service failure, got {done:?}");
        };
        assert_eq!(reason, "printer_failed");
        let manifest: Value = serde_json::from_slice(&fs::read(manifest).unwrap()).unwrap();
        assert_eq!(manifest["reason"], "printer_failed");
        assert!(manifest["error"].as_str().unwrap().contains("exists"));
        assert_eq!(fs::read(dir.join("job-001.bin")).unwrap(), b"occupied");
    }
}
