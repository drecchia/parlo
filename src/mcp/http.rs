//! The MCP Streamable HTTP endpoint the window serves.
//!
//! One path, [`PATH`], takes `POST` for JSON-RPC requests, `GET` for the
//! server's event stream and `DELETE` to end a session, with sessions named
//! by `Mcp-Session-Id`: rmcp's `StreamableHttpService` does all of that, and
//! hyper speaks HTTP/1.1 under it. This module adds what sits in front: the
//! path, the bearer token, and which `Host` and `Origin` headers are let
//! through, so a web page cannot reach the server through DNS rebinding.
//!
//! Every session is a [`ZapfastMcp`] over the window's accounts, so the
//! tools are the stdio server's.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use http::{Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::body::{Bytes, Incoming};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use tokio::sync::oneshot;

use super::config::Config;
use super::server::{Accounts, Registry, ZapfastMcp};

/// The endpoint's path.
pub const PATH: &str = "/mcp";

/// Largest request body taken, a JSON-RPC message with its arguments.
const BODY_LIMIT: usize = 1024 * 1024;

type Body = BoxBody<Bytes, Infallible>;

/// What the endpoint serves and who may use it.
pub struct Options {
    pub registry: Registry,
    /// The account on screen, which answers when a tool names none.
    pub active: Arc<Mutex<String>>,
    pub config: Arc<Config>,
    /// Parlo's own folders, which a file send never reads from.
    pub private_dirs: Vec<PathBuf>,
    /// Whether every request must carry the token.
    pub require_token: bool,
    /// The token, once read. While none is known a request that needs one
    /// is refused.
    pub token: Arc<RwLock<Option<String>>>,
    /// The address the listener is bound to.
    pub bound: SocketAddr,
}

/// Serves MCP on `listener` until `stop` completes or its sender is dropped.
/// Ending cancels every session, and the caller's runtime ending drops every
/// connection.
pub async fn serve(
    listener: std::net::TcpListener,
    options: Options,
    stop: oneshot::Receiver<()>,
) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::from_std(listener)?;
    let config = http_config(options.bound);
    let sessions = config.cancellation_token.clone();
    let Options {
        registry,
        active,
        config: tools,
        private_dirs,
        require_token,
        token,
        bound: _,
    } = options;
    let service = StreamableHttpService::new(
        move || {
            let default = active
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let accounts = Accounts::over(Arc::clone(&registry), default);
            Ok(ZapfastMcp::new(
                Arc::new(accounts),
                Arc::clone(&tools),
                private_dirs.clone(),
            ))
        },
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let gate = Arc::new(Gate {
        require_token,
        token,
    });
    tokio::pin!(stop);
    loop {
        let stream = tokio::select! {
            _ = &mut stop => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(error) => {
                    // Out of descriptors, say: wait instead of spinning.
                    log::debug!("the MCP endpoint could not accept a connection: {error}");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
            },
        };
        let service = service.clone();
        let gate = Arc::clone(&gate);
        tokio::spawn(async move {
            let handler = hyper::service::service_fn(move |request: Request<Incoming>| {
                let service = service.clone();
                let gate = Arc::clone(&gate);
                async move { Ok::<_, Infallible>(route(&service, &gate, request).await) }
            });
            let connection = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(stream), handler);
            if let Err(error) = connection.await {
                log::debug!("MCP connection ended: {error}");
            }
        });
    }
    sessions.cancel();
    Ok(())
}

/// The token check in front of the MCP service.
struct Gate {
    require_token: bool,
    token: Arc<RwLock<Option<String>>>,
}

impl Gate {
    fn admits(&self, request: &Request<Incoming>) -> bool {
        if !self.require_token {
            return true;
        }
        let token = self.token.read().unwrap_or_else(PoisonError::into_inner);
        let Some(token) = token.as_deref() else {
            return false;
        };
        request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(bearer)
            .is_some_and(|sent| same(sent.as_bytes(), token.as_bytes()))
    }
}

async fn route(
    service: &StreamableHttpService<ZapfastMcp, LocalSessionManager>,
    gate: &Gate,
    request: Request<Incoming>,
) -> Response<Body> {
    if request.uri().path() != PATH {
        return plain(
            StatusCode::NOT_FOUND,
            "Not found. The MCP endpoint is /mcp.",
        );
    }
    if !gate.admits(&request) {
        let mut response = plain(
            StatusCode::UNAUTHORIZED,
            "Send the token from Settings, MCP as \"Authorization: Bearer <token>\".",
        );
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("Bearer"),
        );
        return response;
    }
    service.handle(request).await
}

/// The rmcp configuration for a listener on `bound`: which `Host` headers
/// name this server, and which browser origins may call it. A request
/// without an `Origin` (every non-browser client) passes the origin check.
fn http_config(bound: SocketAddr) -> StreamableHttpServerConfig {
    let port = bound.port();
    let mut origins = vec![
        format!("http://localhost:{port}"),
        format!("http://127.0.0.1:{port}"),
        format!("http://[::1]:{port}"),
    ];
    let ip = bound.ip();
    let config = StreamableHttpServerConfig::default().with_max_request_body_bytes(BODY_LIMIT);
    let config = if ip.is_unspecified() {
        // Every address of the computer reaches it, and nothing here knows
        // them all. The token, which such an address requires, stands guard.
        config.disable_allowed_hosts()
    } else if ip.is_loopback() {
        config
    } else {
        origins.push(format!("http://{bound}"));
        config.with_allowed_hosts(["localhost".to_owned(), "127.0.0.1".into(), ip.to_string()])
    };
    config.with_allowed_origins(origins)
}

/// The token of an `Authorization: Bearer <token>` header.
fn bearer(value: &str) -> Option<&str> {
    let (scheme, token) = value.trim().split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim())
        .filter(|token| !token.is_empty())
}

/// Compares in time that depends only on the lengths.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn plain(status: StatusCode, text: &'static str) -> Response<Body> {
    let mut response = Response::new(Full::new(Bytes::from_static(text.as_bytes())).boxed());
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Command, Event, LinkStatus};
    use crate::mcp::bridge::AccountHandle;
    use crate::mcp::config::Permissions;
    use crate::model::Chat;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// A server on a free loopback port with one connected account that has
    /// one chat, on a thread and runtime of its own, as the window runs it.
    struct Rig {
        address: SocketAddr,
        commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
        stop: Option<oneshot::Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            drop(self.stop.take());
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn rig(require_token: bool, permissions: Permissions) -> Rig {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, commands) = tokio::sync::mpsc::unbounded_channel();
        let handle = Arc::new(AccountHandle::shared("1", sender, Duration::from_secs(5)));
        handle.feed(&Event::Link(LinkStatus::Connected));
        handle.feed(&Event::Chats(vec![Chat::new(
            "1203@g.us".into(),
            "Team".into(),
        )]));
        let registry: Registry = Arc::default();
        registry.write().unwrap().insert("1".into(), handle);
        let options = Options {
            registry,
            active: Arc::new(Mutex::new("1".into())),
            config: Arc::new(Config {
                permissions,
                ..Config::default()
            }),
            private_dirs: Vec::new(),
            require_token,
            token: Arc::new(RwLock::new(Some(TOKEN.into()))),
            bound: address,
        };
        let (stop, stopped) = oneshot::channel();
        let thread = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(serve(listener, options, stopped))
                .unwrap();
        });
        Rig {
            address,
            commands,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    /// An HTTP/1.1 answer: the status, the headers in lower case, the body
    /// (de-chunked).
    struct Answer {
        status: u16,
        headers: Vec<(String, String)>,
        body: String,
    }

    impl Answer {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        }

        /// The JSON-RPC message in the body, plain or as the data of an SSE
        /// event.
        fn message(&self) -> serde_json::Value {
            let json = self
                .body
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(str::trim)
                .find(|data| data.starts_with('{'))
                .unwrap_or(self.body.trim());
            serde_json::from_str(json).unwrap_or_else(|_| panic!("no JSON in {:?}", self.body))
        }
    }

    fn post(
        address: SocketAddr,
        headers: &[(&str, &str)],
        path: &str,
        body: &serde_json::Value,
    ) -> Answer {
        let body = body.to_string();
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut request = format!(
            "POST {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\n\
             Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n\
             Connection: close\r\n",
            body.len()
        );
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        request.push_str(&body);
        stream.write_all(request.as_bytes()).unwrap();
        read_answer(stream)
    }

    fn read_answer(stream: TcpStream) -> Answer {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let status = line.split(' ').nth(1).unwrap().parse().unwrap();
        let mut headers = Vec::new();
        loop {
            line.clear();
            reader.read_line(&mut line).unwrap();
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
        let chunked = headers
            .iter()
            .any(|(name, value)| name == "transfer-encoding" && value.contains("chunked"));
        let length = headers
            .iter()
            .find(|(name, _)| name == "content-length")
            .map(|(_, value)| value.parse::<usize>().unwrap());
        let mut body = String::new();
        if chunked {
            // An SSE answer stays open after its message: read chunks until
            // one carries a JSON-RPC message.
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                let size = usize::from_str_radix(line.trim(), 16).unwrap();
                if size == 0 {
                    break;
                }
                let mut chunk = vec![0; size + 2];
                reader.read_exact(&mut chunk).unwrap();
                body.push_str(std::str::from_utf8(&chunk[..size]).unwrap());
                if body.contains("data:") && body.contains("\"jsonrpc\"") && body.ends_with('\n') {
                    break;
                }
            }
        } else if let Some(length) = length {
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes).unwrap();
            body = String::from_utf8(bytes).unwrap();
        } else {
            reader.read_to_string(&mut body).unwrap();
        }
        Answer {
            status,
            headers,
            body,
        }
    }

    fn initialize() -> serde_json::Value {
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "t", "version": "0"}}})
    }

    /// Initializes a session and calls `tool`, as an MCP client does.
    fn call(
        rig: &Rig,
        auth: &[(&str, &str)],
        tool: &str,
        arguments: serde_json::Value,
    ) -> serde_json::Value {
        let init = post(rig.address, auth, PATH, &initialize());
        assert_eq!(init.status, 200, "{}", init.body);
        assert_eq!(
            init.message()["result"]["serverInfo"]["name"],
            "zapfast-mcp"
        );
        let session = init
            .header("mcp-session-id")
            .expect("a session id")
            .to_owned();
        let mut headers = auth.to_vec();
        headers.push(("Mcp-Session-Id", &session));
        headers.push(("Mcp-Protocol-Version", "2025-06-18"));
        let initialized = post(
            rig.address,
            &headers,
            PATH,
            &serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        );
        assert_eq!(initialized.status, 202, "{}", initialized.body);
        let answer = post(
            rig.address,
            &headers,
            PATH,
            &serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}}),
        );
        assert_eq!(answer.status, 200, "{}", answer.body);
        let message = answer.message();
        assert_eq!(message["id"], 2);
        message["result"].clone()
    }

    #[test]
    fn a_client_lists_tools_and_reads_chats_over_http() {
        let rig = rig(true, Permissions::read_only());
        let auth = format!("Bearer {TOKEN}");
        let result = call(
            &rig,
            &[("Authorization", &auth)],
            "whatsapp_list_chats",
            serde_json::json!({}),
        );
        assert_eq!(result["isError"], false);
        assert_eq!(result["structuredContent"]["chats"][0]["name"], "Team");
    }

    #[test]
    fn a_missing_or_wrong_token_is_refused() {
        let rig = rig(true, Permissions::read_only());
        for headers in [
            vec![],
            vec![("Authorization", "Bearer nope")],
            vec![("Authorization", TOKEN)],
        ] {
            let answer = post(rig.address, &headers, PATH, &initialize());
            assert_eq!(answer.status, 401, "{headers:?}");
            assert_eq!(answer.header("www-authenticate"), Some("Bearer"));
        }
    }

    #[test]
    fn without_a_required_token_anyone_on_the_computer_may_connect() {
        let rig = rig(false, Permissions::read_only());
        let result = call(&rig, &[], "whatsapp_status", serde_json::json!({}));
        assert_eq!(result["isError"], false);
    }

    #[test]
    fn a_foreign_origin_or_host_is_refused() {
        let rig = rig(false, Permissions::read_only());
        let page = post(
            rig.address,
            &[("Origin", "http://evil.example")],
            PATH,
            &initialize(),
        );
        assert_eq!(page.status, 403, "{}", page.body);
        // A local page on the server's own port may call it.
        let origin = format!("http://localhost:{}", rig.address.port());
        let local = post(rig.address, &[("Origin", &origin)], PATH, &initialize());
        assert_eq!(local.status, 200, "{}", local.body);
        // DNS rebinding: a name that resolved to 127.0.0.1 keeps its Host.
        let mut stream = TcpStream::connect(rig.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let body = initialize().to_string();
        write!(
            stream,
            "POST /mcp HTTP/1.1\r\nHost: evil.example:{}\r\nContent-Type: application/json\r\n\
             Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            rig.address.port(),
            body.len()
        )
        .unwrap();
        assert_eq!(read_answer(stream).status, 403);
    }

    #[test]
    fn only_the_mcp_path_is_served() {
        let rig = rig(false, Permissions::read_only());
        let answer = post(rig.address, &[], "/", &initialize());
        assert_eq!(answer.status, 404);
    }

    #[test]
    fn the_permissions_decide_whether_a_send_reaches_the_backend() {
        let mut rig = rig(false, Permissions::read_only());
        let result = call(
            &rig,
            &[],
            "whatsapp_send_message",
            serde_json::json!({"chat_id": "1203@g.us", "text": "hi"}),
        );
        assert_eq!(result["isError"], true);
        assert_eq!(
            result["structuredContent"]["error_code"],
            "permission_denied"
        );
        assert!(rig.commands.try_recv().is_err());
    }

    #[test]
    fn stopping_closes_the_port() {
        let rig = rig(false, Permissions::read_only());
        let address = rig.address;
        drop(rig);
        assert!(TcpStream::connect(address).is_err());
    }

    #[test]
    fn bearer_tokens_are_read_from_the_header() {
        assert_eq!(bearer("Bearer abc"), Some("abc"));
        assert_eq!(bearer("bearer  abc "), Some("abc"));
        assert_eq!(bearer("Basic abc"), None);
        assert_eq!(bearer("Bearer "), None);
        assert_eq!(bearer("abc"), None);
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"abcd"));
    }
}
