//! `http.fetch` against servers of this computer.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::address::Target;
use super::super::web::{self, MAX_BLOBS, Outside};
use super::runtime;
use crate::plugins::types::{Error, Fetch, Fetched, code};

/// Answers one connection with `answer`, and hands over what was asked.
struct Server {
    address: SocketAddr,
    asked: Receiver<Vec<u8>>,
}

impl Server {
    fn new(answer: impl FnOnce(&[u8], &mut TcpStream) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (tell, asked) = channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read(&mut stream);
            answer(&request, &mut stream);
            let _ = tell.send(request);
        });
        Self { address, asked }
    }

    fn says(head: &str, body: &str) -> Self {
        let answer = format!(
            "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        Self::new(move |_, stream| {
            let _ = stream.write_all(answer.as_bytes());
        })
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    fn asked(&self) -> String {
        let asked = self.asked.recv_timeout(Duration::from_secs(10)).unwrap();
        String::from_utf8_lossy(&asked).into_owned()
    }

    /// Nobody connected.
    fn was_left_alone(&self) -> bool {
        self.asked.recv_timeout(Duration::from_millis(300)).is_err()
    }
}

fn read(stream: &mut TcpStream) -> Vec<u8> {
    let mut asked = Vec::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let text = String::from_utf8_lossy(&asked).to_ascii_lowercase();
        if let Some(head) = text.find("\r\n\r\n") {
            let length = text[..head]
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map_or(0, |length| length.parse().unwrap());
            if asked.len() >= head + 4 + length {
                return asked;
            }
        }
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return asked,
            Ok(read) => asked.extend_from_slice(&buffer[..read]),
        }
    }
}

/// Every name leads to `leads`, and a blob is a file by its path.
#[derive(Default)]
struct Here {
    leads: Vec<SocketAddr>,
    proxy: Option<SocketAddr>,
}

impl Outside for Here {
    fn proxy(&self, _: &str) -> Result<Option<reqwest::Proxy>, Error> {
        Ok(self
            .proxy
            .map(|proxy| reqwest::Proxy::all(format!("http://{proxy}")).unwrap()))
    }

    fn blob(&self, id: &str) -> Result<PathBuf, Error> {
        Ok(id.into())
    }

    async fn lookup(&self, _: &str, _: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(self.leads.clone())
    }
}

fn fetch_through(here: &Here, url: &str, lan: bool, more: Value) -> Result<Fetched, Error> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut asked = json!({ "url": { "setting": "tools" }, "method": "POST" });
    let more = more.as_object().unwrap().clone();
    asked.as_object_mut().unwrap().extend(more);
    let asked: Fetch = serde_json::from_value(asked).unwrap();
    let target = Target::typed(url, lan).unwrap();
    runtime().block_on(web::fetch(&target, asked, here, std::future::pending()))
}

fn fetch(url: &str, more: Value) -> Result<Fetched, Error> {
    fetch_through(&Here::default(), url, false, more)
}

#[test]
fn a_json_body_goes_as_it_is_and_the_answer_comes_back() {
    let server = Server::says(
        "201 Created\r\nContent-Type: application/json",
        r#"{"text":"é"}"#,
    );
    let answer = fetch(
        &server.url("/hooks/k3y"),
        json!({ "headers": { "accept": "application/json" }, "body": { "json": { "text": "Hi" } } }),
    )
    .unwrap();
    assert_eq!(answer.status, 201);
    assert_eq!(answer.content_type.as_deref(), Some("application/json"));
    assert_eq!(answer.body, r#"{"text":"é"}"#);
    let asked = server.asked();
    assert!(asked.starts_with("POST /hooks/k3y HTTP/1.1\r\n"), "{asked}");
    assert!(asked.contains("\r\nuser-agent: Parlo/"), "{asked}");
    assert!(asked.ends_with("\r\n\r\n{\"text\":\"Hi\"}"), "{asked}");
    assert!(
        !asked.contains("cookie") && !asked.contains("referer"),
        "{asked}"
    );
}

#[test]
fn a_redirect_is_an_answer_and_is_not_followed() {
    let other = Server::says("200 OK", "stolen");
    for to in [
        other.url("/"),
        "http://10.0.0.1/".into(),
        "http://169.254.169.254/latest/meta-data/".into(),
        "https://elsewhere.example/".into(),
    ] {
        let server = Server::says(
            &format!("307 Temporary Redirect\r\nLocation: {to}"),
            "Moved",
        );
        let answer = fetch(&server.url("/"), json!({ "body": { "json": 1 } })).unwrap();
        assert_eq!((answer.status, answer.body.as_str()), (307, "Moved"));
        assert!(!format!("{answer:?}").contains(&to), "{answer:?}");
    }
    assert!(other.was_left_alone());
}

#[test]
fn a_public_name_that_leads_inside_is_refused_before_a_connection() {
    let server = Server::says("200 OK", "stolen");
    for inside in ["10.0.0.1:443".parse().unwrap(), server.address] {
        let here = Here {
            leads: vec!["93.184.216.34:443".parse().unwrap(), inside],
            ..Here::default()
        };
        let error = fetch_through(&here, "https://hooks.example/k3y-of-mine", false, json!({}))
            .unwrap_err();
        assert_eq!(error.code, code::REFUSED);
        let said = format!("{error:?}");
        assert!(!said.contains("hooks") && !said.contains("k3y"), "{said}");
    }
    assert!(server.was_left_alone());

    // `localhost` is this computer whatever else is said of it.
    let server = Server::says("200 OK", "mine");
    let here = Here {
        leads: vec!["93.184.216.34:80".parse().unwrap()],
        ..Here::default()
    };
    let url = format!("http://localhost:{}/", server.address.port());
    assert_eq!(
        fetch_through(&here, &url, false, json!({})).unwrap().body,
        "mine"
    );
}

#[test]
fn the_proxy_carries_all_but_what_is_for_this_computer() {
    let proxy = Server::says("200 OK", "through the proxy");
    let here = Here {
        proxy: Some(proxy.address),
        ..Here::default()
    };
    let server = Server::says("200 OK", "directly");
    let answer = fetch_through(&here, &server.url("/"), false, json!({})).unwrap();
    assert_eq!(answer.body, "directly");
    // Its name is not looked up here: `Here` would find nothing.
    let answer = fetch_through(&here, "http://nas.lan/x", true, json!({})).unwrap();
    assert_eq!(answer.body, "through the proxy");
    assert!(proxy.asked().starts_with("POST http://nas.lan/x "));
}

#[test]
fn a_page_that_repeats_the_address_does_not_tell_it() {
    let path = "/hooks/T0k3n%2FT0k3n?room=9a8b7c6d&x=1";
    let page = concat!(
        "Cannot POST /hooks/T0k3n%2FT0k3n?room=9a8b7c6d&amp;x=1; ",
        "/hooks/T0k3n/T0k3n; \\/hooks\\/T0k3n%2FT0k3n; T0k3n%2FT0k3n; 9a8b7c6d; ",
        "HOST/hooks/T0k3n%2FT0k3n?room=9a8b7c6d&x=1"
    );
    let server = Server::new(move |asked, stream| {
        let asked = String::from_utf8_lossy(asked).into_owned();
        let host = asked
            .split("host: ")
            .nth(1)
            .unwrap()
            .lines()
            .next()
            .unwrap();
        let body = page.replace("HOST", &format!("http://{host}"));
        let _ = write!(
            stream,
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/x; at=/hooks/T0k3n%2FT0k3n\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
    });
    let answer = fetch(&server.url(path), json!({})).unwrap();
    assert_eq!(
        answer.body,
        "Cannot POST <address>; <address>; <address>; <address>; <address>; <address>"
    );
    assert_eq!(answer.content_type.as_deref(), Some("text/x; at=<address>"));
}

#[test]
fn an_answer_is_cut_where_it_was_asked_and_never_inside_the_address() {
    let page = format!("{}/hooks/T0k3nT0k3n and more", "a".repeat(20));
    // A byte at a time, so that what was read ends anywhere.
    let bytes: String = page.chars().map(|c| format!("1\r\n{c}\r\n")).collect();
    let answer = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{bytes}0\r\n\r\n");
    for most in 0..60 {
        let answer = answer.clone();
        let server = Server::new(move |_, stream| {
            let _ = stream.write_all(answer.as_bytes());
        });
        let url = server.url("/hooks/T0k3nT0k3n");
        let body = fetch(&url, json!({ "max-bytes": most })).unwrap().body;
        let whole = format!("{}<address> and more", "a".repeat(20));
        assert_eq!(body, whole[..whole.len().min(most)], "{most}");
    }

    // One byte more than the plugin takes tells it that there is more.
    let server = Server::says("200 OK", &"é".repeat(100_000));
    let body = fetch(&server.url("/"), json!({ "max-bytes": 65_537 }))
        .unwrap()
        .body;
    assert!(body.len() > 65_536 && body.len() < 65_545);
}

#[test]
fn an_answer_that_never_ends_is_closed_at_its_size_and_one_that_never_comes_at_its_time() {
    let server = Server::new(|_, stream| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        while stream.write_all(&[b'x'; 4096]).is_ok() {}
    });
    let answer = fetch(&server.url("/"), json!({ "max-bytes": 1000 })).unwrap();
    assert_eq!(answer.body.len(), 1000);
    server.asked();

    let server = Server::new(|_, stream| {
        let _ = stream.read(&mut [0]);
    });
    let began = Instant::now();
    let error = fetch(&server.url("/k3y-of-mine"), json!({ "timeout-ms": 300 })).unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.retryable),
        (code::TIMED_OUT, false)
    );
    assert!(began.elapsed() < Duration::from_secs(5));
}

#[test]
fn an_error_says_whether_it_may_have_arrived_and_not_where() {
    let nobody = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let error = fetch(&format!("http://{nobody}/k3y-of-mine"), json!({})).unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.retryable),
        (code::UNREACHABLE, true)
    );
    let said = format!("{error:?} {error}");
    assert!(
        !said.contains("k3y") && !said.contains(&nobody.port().to_string()),
        "{said}"
    );

    let server = Server::new(|_, _| {});
    let error = fetch(&server.url("/k3y-of-mine"), json!({})).unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.retryable),
        (code::FAILED, false)
    );
    assert!(!format!("{error:?}").contains("k3y"), "{error:?}");
    server.asked();
}

#[test]
fn a_request_ends_with_its_cause() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (ended, closed) = channel();
    let server = Server::new(move |_, stream| {
        // Gives nothing until the other side goes.
        let gone = stream.read(&mut [0]);
        let _ = ended.send(gone.is_err() || gone.unwrap() == 0);
    });
    let target = Target::typed(&server.url("/"), false).unwrap();
    let asked = json!({ "url": { "setting": "t" }, "method": "GET" });
    let runtime = runtime();
    let answer = runtime.block_on(web::fetch(
        &target,
        serde_json::from_value(asked).unwrap(),
        &Here::default(),
        async { tokio::time::sleep(Duration::from_millis(300)).await },
    ));
    assert_eq!(answer.unwrap_err().code, code::CANCELLED);
    assert!(closed.recv_timeout(Duration::from_secs(5)).unwrap());
}

#[test]
fn the_files_of_a_form_come_from_the_disk_and_cannot_add_a_header() {
    let folder = tempfile::tempdir().unwrap();
    let photo = folder.path().join("photo");
    std::fs::write(&photo, "bytes of a photo").unwrap();
    let server = Server::says("200 OK", "");
    let form = json!([
        { "name": "text", "text": "Hi" },
        { "name": "messages", "mime": "application/json", "text": "[]" },
        { "name": "file", "blob": photo, "file-name": "1.jpg", "mime": "image/jpeg" },
        { "name": "file", "blob": photo, "file-name": "a\"\r\nX-Evil: 1", "mime": "image/jpeg\r\nX-Evil: 1" },
    ]);
    fetch(&server.url("/"), json!({ "body": { "form": form } })).unwrap();
    let asked = server.asked();
    let parts: Vec<&str> = asked.split("\r\n--").skip(1).collect();
    let part =
        |head: &str, body: &str| format!("Content-Disposition: form-data; {head}\r\n\r\n{body}");
    let own = |index: usize| parts[index].split_once("\r\n").unwrap().1.to_owned();
    assert!(asked.contains("content-type: multipart/form-data; boundary="));
    assert!(
        own(0).ends_with(&part("name=\"text\"", "Hi")) || asked.contains("name=\"text\"\r\n\r\nHi")
    );
    assert!(
        asked.contains("name=\"messages\"\r\nContent-Type: application/json\r\n\r\n[]"),
        "{asked}"
    );
    assert!(asked.contains(
        "name=\"file\"; filename=\"1.jpg\"\r\nContent-Type: image/jpeg\r\n\r\nbytes of a photo\r\n"
    ), "{asked}");
    assert!(asked.contains("Content-Type: application/octet-stream\r\n\r\nbytes of a photo"));
    assert!(!asked.contains("\r\nX-Evil"), "{asked}");
}

#[test]
fn files_past_the_limit_and_files_that_are_gone_send_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let half = folder.path().join("half");
    // Sparse where the disk can.
    std::fs::File::create(&half)
        .unwrap()
        .set_len(MAX_BLOBS / 2 + 1)
        .unwrap();
    let server = Server::says("200 OK", "");
    let file = |path: PathBuf| json!({ "name": "file", "blob": path, "file-name": "1" });
    let body = |fields: Value| json!({ "body": { "form": fields } });
    let error = fetch(
        &server.url("/"),
        body(json!([file(half.clone()), file(half)])),
    )
    .unwrap_err();
    assert_eq!(error.code, code::TOO_LARGE);
    let gone = body(json!([file(folder.path().join("gone"))]));
    assert_eq!(fetch(&server.url("/"), gone).unwrap_err().code, code::GONE);
    assert!(server.was_left_alone());
}

#[test]
fn a_plugin_writes_no_header_that_says_where_or_who() {
    let server = Server::says("200 OK", "");
    for (name, value) in [
        ("Host", "other.example"),
        ("cookie", "a=b"),
        ("Proxy-Authorization", "x"),
        ("transfer-encoding", "chunked"),
        ("x", "a\r\nHost: other.example"),
        ("a b", "x"),
    ] {
        let error = fetch(&server.url("/"), json!({ "headers": { name: value } })).unwrap_err();
        assert_eq!(error.code, code::INVALID_PARAMS, "{name}");
    }
    let error = fetch(&server.url("/"), json!({ "method": "CONNECT" })).unwrap_err();
    assert_eq!(error.code, code::INVALID_PARAMS);
    assert!(server.was_left_alone());
}
