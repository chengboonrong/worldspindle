//! Reads JSON rows from a backend already running on this host (ADR 0011).
//! GET only, and only to the loopback interface: a world cannot name a host,
//! so it cannot reach a production one, and nothing is ever written.
use serde_json::Value;
use sim_spec::{HttpJson, Query};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const MAX_REPLY: usize = 1 << 20;

/// Errors name the query, never the reply, which may hold customer data.
pub(crate) type Result<T> = std::result::Result<T, String>;

pub(crate) struct Backend {
    config: HttpJson,
    headers: Vec<(String, String)>,
}
impl Backend {
    pub fn new(config: HttpJson, headers: Vec<(String, String)>) -> Self {
        Self { config, headers }
    }

    /// The query's rows. Dropping the future closes the connection.
    pub async fn read(&self, name: &str) -> Result<Vec<Value>> {
        let query = &self.config.queries[name];
        self.fetch(query)
            .await
            .map_err(|e| format!("query {name}: {e}"))
    }

    async fn fetch(&self, query: &Query) -> Result<Vec<Value>> {
        let port = self.config.port;
        // Some development servers listen on only one of the two.
        let addrs: [SocketAddr; 2] = [
            (Ipv4Addr::LOCALHOST, port).into(),
            (Ipv6Addr::LOCALHOST, port).into(),
        ];
        let mut stream = TcpStream::connect(&addrs[..])
            .await
            .map_err(|e| format!("cannot connect to port {port}: {e}"))?;
        let mut request = format!(
            "GET {} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n",
            query.path
        );
        if !(self.headers.iter()).any(|(k, _)| k.eq_ignore_ascii_case("accept")) {
            request += "Accept: application/json\r\n";
        }
        for (name, value) in &self.headers {
            request += &format!("{name}: {value}\r\n");
        }
        request += "\r\n";
        let io = |e: std::io::Error| format!("connection failed: {e}");
        stream.write_all(request.as_bytes()).await.map_err(io)?;
        let mut reply = Vec::new();
        let (status, body) = loop {
            let ended = stream.read_buf(&mut reply).await.map_err(io)? == 0;
            if reply.len() > MAX_REPLY {
                return Err("the reply is larger than 1 MiB".into());
            }
            if let Some(parsed) = parse(&reply, ended)? {
                break parsed;
            }
        };
        // A redirect could leave this host, so it is an error like any other.
        if status != 200 {
            return Err(format!("HTTP status {status}, expected 200"));
        }
        let mut body: Value =
            serde_json::from_slice(&body).map_err(|_| "the reply is not JSON".to_owned())?;
        if let Some(path) = &query.rows {
            body = (path.split('.'))
                .try_fold(&mut body, |v, key| v.get_mut(key))
                .ok_or_else(|| format!("the reply has no {path}"))?
                .take();
        }
        match body {
            Value::Array(mut rows) => {
                rows.iter_mut().for_each(whole);
                Ok(rows)
            }
            _ => Err("the rows are not an array".into()),
        }
    }
}

/// Turns `2450.00`, as a decimal database column is sent, into the integer it
/// equals, since scenarios compare integers only.
fn whole(v: &mut Value) {
    match v {
        Value::Number(n) => {
            // Integers up to 2^53 are exact in a float.
            if let Some(f) = n.as_f64().filter(|_| n.is_f64())
                && f.fract() == 0.0
                && f.abs() <= 9_007_199_254_740_992.0
            {
                *v = Value::from(f as i64);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(whole),
        Value::Object(map) => map.values_mut().for_each(whole),
        _ => {}
    }
}

/// Status and body once the reply is complete, or an error if it cannot be.
fn parse(reply: &[u8], ended: bool) -> Result<Option<(u16, Vec<u8>)>> {
    let bad = || "malformed HTTP reply".to_owned();
    let more = |ended| {
        if ended {
            Err("the reply was cut short".into())
        } else {
            Ok(None)
        }
    };
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut head = httparse::Response::new(&mut headers);
    let httparse::Status::Complete(start) = head.parse(reply).map_err(|_| bad())? else {
        return more(ended);
    };
    let status = head.code.ok_or_else(bad)?;
    let header = |name: &str| {
        (head.headers.iter())
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| std::str::from_utf8(h.value).unwrap_or("").trim())
    };
    let mut rest = &reply[start..];
    if let Some(coding) = header("transfer-encoding") {
        if !coding.eq_ignore_ascii_case("chunked") {
            return Err("unsupported transfer encoding".into());
        }
        let mut body = Vec::new();
        loop {
            // httparse reads a line without digits as size 0, the end.
            if rest.first().is_some_and(|c| !c.is_ascii_hexdigit()) {
                return Err(bad());
            }
            let (skip, size) = match httparse::parse_chunk_size(rest).map_err(|_| bad())? {
                httparse::Status::Complete(chunk) => chunk,
                httparse::Status::Partial => return more(ended),
            };
            if size == 0 {
                return Ok(Some((status, body)));
            }
            let size = usize::try_from(size).ok().filter(|s| *s <= MAX_REPLY);
            let size = size.ok_or("the reply is larger than 1 MiB")?;
            // The chunk and its line end.
            let Some(chunk) = rest.get(skip..skip + size + 2) else {
                return more(ended);
            };
            body.extend_from_slice(chunk.strip_suffix(b"\r\n").ok_or_else(bad)?);
            rest = &rest[skip + size + 2..];
        }
    }
    if let Some(length) = header("content-length") {
        let mut lengths =
            (head.headers.iter()).filter(|h| h.name.eq_ignore_ascii_case("content-length"));
        if lengths.any(|h| h.value.trim_ascii() != length.as_bytes()) {
            return Err(bad());
        }
        let length: usize = length.parse().map_err(|_| bad())?;
        return match rest.get(..length) {
            Some(body) => Ok(Some((status, body.to_vec()))),
            None => more(ended),
        };
    }
    Ok(ended.then(|| (status, rest.to_vec())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::net::TcpListener;

    /// One reply, then the request the server saw.
    async fn ask(rows: Option<&str>, reply: &str) -> (Result<Vec<Value>>, String) {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = HttpJson {
            port: server.local_addr().unwrap().port(),
            headers: Default::default(),
            queries: [(
                "orders".into(),
                Query {
                    path: "/v1/orders?day=1".into(),
                    rows: rows.map(Into::into),
                },
            )]
            .into(),
        };
        let backend = Backend::new(config, vec![("apikey".into(), "k-123".into())]);
        let serve = async {
            let (mut s, _) = server.accept().await.unwrap();
            let mut seen = vec![0; 4096];
            let n = s.read(&mut seen).await.unwrap();
            // Split, so a reply also arrives in parts.
            let (a, b) = reply.as_bytes().split_at(reply.len() / 2);
            s.write_all(a).await.unwrap();
            s.flush().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            let _ = s.write_all(b).await;
            String::from_utf8(seen[..n].to_vec()).unwrap()
        };
        tokio::join!(backend.read("orders"), serve)
    }

    #[tokio::test]
    async fn reads_rows_from_every_body_framing() {
        let rows = vec![json!({"id": 1}), json!({"id": 2})];
        for reply in [
            "HTTP/1.1 200 OK\r\nContent-Length: 19\r\n\r\n[{\"id\":1},{\"id\":2}]",
            "HTTP/1.1 200 OK\r\n\r\n[{\"id\":1},{\"id\":2}]",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n9\r\n[{\"id\":1}\r\nA\r\n,{\"id\":2}]\r\n0\r\n\r\n",
        ] {
            let (got, request) = ask(None, reply).await;
            assert_eq!(got.unwrap(), rows, "{reply}");
            assert!(request.starts_with("GET /v1/orders?day=1 HTTP/1.1\r\n"));
            assert!(request.contains("\r\napikey: k-123\r\n"), "{request}");
        }
        let nested = "HTTP/1.1 200 OK\r\n\r\n{\"data\":{\"items\":[{\"id\":1}]}}";
        let (got, _) = ask(Some("data.items"), nested).await;
        assert_eq!(got.unwrap(), [json!({"id": 1})]);
    }

    #[tokio::test]
    async fn whole_decimals_are_integers() {
        let reply = "HTTP/1.1 200 OK\r\n\r\n[{\"a\":2450.00,\"b\":[24.5,1e300]}]";
        let (got, _) = ask(None, reply).await;
        assert_eq!(got.unwrap(), [json!({"a": 2450, "b": [24.5, 1e300]})]);
    }

    #[tokio::test]
    async fn anything_but_complete_json_rows_is_an_error_without_the_body() {
        for (rows, reply, why) in [
            (
                None,
                "HTTP/1.1 401 No\r\n\r\n{\"who\":\"Ada\"}",
                "status 401",
            ),
            (
                None,
                "HTTP/1.1 302 Go\r\nLocation: http://example.com/\r\n\r\n",
                "status 302",
            ),
            (None, "HTTP/1.1 200 OK\r\n\r\n<p>Ada</p>", "not JSON"),
            (
                None,
                "HTTP/1.1 200 OK\r\n\r\n{\"who\":\"Ada\"}",
                "not an array",
            ),
            (
                Some("data"),
                "HTTP/1.1 200 OK\r\n\r\n{\"who\":\"Ada\"}",
                "no data",
            ),
            (
                None,
                "HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\n[]",
                "cut short",
            ),
            (
                None,
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n[]\r\n",
                "cut short",
            ),
            (
                None,
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFFFFFFFFFF\r\n[]",
                "larger",
            ),
            (
                None,
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n[]",
                "transfer encoding",
            ),
            (
                None,
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n[]\r\n\r\nAda",
                "malformed",
            ),
            (
                None,
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 10\r\n\r\n[]",
                "malformed",
            ),
            (None, "SMTP ready\r\n\r\n", "malformed"),
        ] {
            let err = ask(rows, reply).await.0.unwrap_err();
            assert!(err.contains(why) && !err.contains("Ada"), "{reply}: {err}");
        }
        let big = format!("HTTP/1.1 200 OK\r\n\r\n[{}]", " ".repeat(MAX_REPLY));
        let err = ask(None, &big).await.0.unwrap_err();
        assert!(err.contains("larger than 1 MiB"), "{err}");
    }
}
