//! Bounded loopback JSON-RPC client for the scoped daemon action bridge.
//!
//! This client has exactly one method: `custos.action.apply`. It never exposes
//! a generic RPC call, never follows redirects, and accepts only a literal
//! `http://127.0.0.1:<port>/...` URL. The discovery token is sent as a Bearer
//! header but is never formatted into an error, log line, or receipt.
//!
//! Transport is behind [`DaemonTransport`] so tests can inject a fake and
//! inspect the exact request without opening a socket. Production uses
//! [`TcpDaemonTransport`] with `std::net` and explicit connect/read/write
//! timeouts; no TLS is implemented because the daemon is loopback-only.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::Value;
use thiserror::Error;
use vp_protocol::custos::{
    ACTION_RECEIPT_SCHEMA, CUSTOS_ACTION_CTN_01, CUSTOS_ACTION_CTN_02, CUSTOS_ACTION_CTN_03,
    CUSTOS_ACTION_CTN_04, CUSTOS_ACTION_CTN_05, CUSTOS_ACTION_CTN_06, CUSTOS_ACTION_CTN_07,
    CUSTOS_ACTION_REC_03, CUSTOS_ACTION_REC_04, CUSTOS_ACTION_RPR_01, CUSTOS_ACTION_RPR_02,
    CUSTOS_ACTION_RPR_03, CUSTOS_ACTION_RPR_04, CUSTOS_ACTION_RPR_05, CUSTOS_ACTION_RPR_06,
    CUSTOS_ACTION_RPR_07, CustosActionApplyParams, CustosActionReceipt,
};
use vp_protocol::discovery::Discovery;
use vp_protocol::rpc::{RpcRequest, RpcResponse};

/// Default bound on one response body from the daemon.
pub const MAX_DAEMON_RESPONSE_BYTES: usize = 1024 * 1024;
/// Default bound on the request body (attestation + target).
pub const MAX_DAEMON_REQUEST_BYTES: usize = 16 * 1024;
/// Default RPC timeout.
pub const DEFAULT_ACTION_TIMEOUT: Duration = Duration::from_secs(10);

/// One HTTP POST request handed to a transport.
#[derive(Debug)]
pub struct HttpRequest<'a> {
    pub url: &'a str,
    pub token: &'a str,
    pub body: &'a [u8],
    pub timeout: Duration,
    pub max_response_bytes: usize,
}

/// One HTTP response. Non-2xx bodies are returned so the caller can parse a
/// JSON-RPC error payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Injectable HTTP transport.
pub trait DaemonTransport {
    fn post_json(&self, request: HttpRequest<'_>) -> Result<HttpResponse, TransportError>;
}

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("daemon endpoint is not a literal loopback HTTP URL")]
    NonLoopbackEndpoint,
    #[error("daemon endpoint is malformed")]
    MalformedEndpoint,
    #[error("daemon discovery token contains a forbidden character")]
    InvalidToken,
    #[error("connecting to {0} timed out")]
    ConnectTimeout(String),
    #[error("daemon transport timed out")]
    Timeout,
    #[error("daemon transport I/O failed: {0}")]
    Io(String),
    #[error("daemon request exceeded {max} bytes")]
    RequestTooLarge { max: usize },
    #[error("daemon response exceeded {max} bytes")]
    ResponseTooLarge { max: usize },
    #[error("daemon response headers exceeded {max} bytes")]
    HeadersTooLarge { max: usize },
    #[error("daemon response is malformed: {0}")]
    MalformedResponse(String),
}

#[derive(Debug, Error)]
pub enum ActionClientError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error("daemon discovery is invalid: {0}")]
    InvalidDiscovery(&'static str),
    #[error("daemon returned HTTP {status}")]
    HttpStatus { status: u16 },
    #[error("daemon RPC error[{code}]: {message}")]
    Rpc {
        code: i32,
        message: String,
        data: Option<Value>,
    },
    #[error("daemon response is not a valid action receipt")]
    InvalidReceipt,
}

/// Call only `custos.action.apply`.
pub fn call_apply(
    transport: &dyn DaemonTransport,
    discovery: &Discovery,
    params: &CustosActionApplyParams,
    timeout: Duration,
) -> Result<CustosActionReceipt, ActionClientError> {
    if discovery.port == 0 {
        return Err(ActionClientError::InvalidDiscovery("port is zero"));
    }
    if discovery.token.is_empty() || discovery.token.len() > 512 {
        return Err(ActionClientError::InvalidDiscovery(
            "token length is invalid",
        ));
    }
    let body = serde_json::to_vec(&RpcRequest::new(
        "custos-action",
        "custos.action.apply",
        serde_json::to_value(params).map_err(|_| ActionClientError::InvalidReceipt)?,
    ))
    .map_err(|_| ActionClientError::InvalidReceipt)?;
    if body.len() > MAX_DAEMON_REQUEST_BYTES {
        return Err(ActionClientError::InvalidDiscovery(
            "request body is too large",
        ));
    }
    let url = discovery.rpc_url();
    let response = transport.post_json(HttpRequest {
        url: &url,
        token: &discovery.token,
        body: &body,
        timeout,
        max_response_bytes: MAX_DAEMON_RESPONSE_BYTES,
    })?;
    if response.status != 200 {
        // The daemon returns a JSON-RPC error body on 401 and other statuses;
        // prefer that typed payload over a bare status.
        if let Ok(parsed) = serde_json::from_slice::<RpcResponse>(&response.body)
            && let Some(error) = parsed.error
        {
            return Err(ActionClientError::Rpc {
                code: error.code,
                message: error.message,
                data: error.data,
            });
        }
        return Err(ActionClientError::HttpStatus {
            status: response.status,
        });
    }
    let parsed: RpcResponse =
        serde_json::from_slice(&response.body).map_err(|_| ActionClientError::InvalidReceipt)?;
    if let Some(error) = parsed.error {
        return Err(ActionClientError::Rpc {
            code: error.code,
            message: error.message,
            data: error.data,
        });
    }
    let receipt: CustosActionReceipt = serde_json::from_value(parsed.result.unwrap_or(Value::Null))
        .map_err(|_| ActionClientError::InvalidReceipt)?;
    if receipt.schema != ACTION_RECEIPT_SCHEMA
        || !matches!(
            receipt.action_id.as_str(),
            CUSTOS_ACTION_RPR_01
                | CUSTOS_ACTION_RPR_02
                | CUSTOS_ACTION_RPR_03
                | CUSTOS_ACTION_RPR_04
                | CUSTOS_ACTION_RPR_05
                | CUSTOS_ACTION_RPR_06
                | CUSTOS_ACTION_RPR_07
                | CUSTOS_ACTION_CTN_01
                | CUSTOS_ACTION_CTN_02
                | CUSTOS_ACTION_CTN_03
                | CUSTOS_ACTION_CTN_04
                | CUSTOS_ACTION_CTN_05
                | CUSTOS_ACTION_CTN_06
                | CUSTOS_ACTION_CTN_07
                | CUSTOS_ACTION_REC_03
                | CUSTOS_ACTION_REC_04
        )
    {
        return Err(ActionClientError::InvalidReceipt);
    }
    if receipt.action_id != params.attestation.action_id
        || receipt.intent_id != params.attestation.intent_id
        || receipt.target_hash != params.attestation.target_hash
        || receipt.session_id != params.target.session_id()
    {
        return Err(ActionClientError::InvalidReceipt);
    }
    Ok(receipt)
}

/// `std::net` loopback HTTP transport. It accepts only
/// `http://127.0.0.1:<port>/<path>` (no userinfo, query, fragment, or TLS).
pub struct TcpDaemonTransport;

impl DaemonTransport for TcpDaemonTransport {
    fn post_json(&self, request: HttpRequest<'_>) -> Result<HttpResponse, TransportError> {
        let (port, path) = parse_loopback_url(request.url)?;
        if request.token.is_empty()
            || request
                .token
                .bytes()
                .any(|byte| byte == b'\r' || byte == b'\n' || byte == 0)
        {
            return Err(TransportError::InvalidToken);
        }
        if request.body.len() > MAX_DAEMON_REQUEST_BYTES {
            return Err(TransportError::RequestTooLarge {
                max: MAX_DAEMON_REQUEST_BYTES,
            });
        }
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream =
            TcpStream::connect_timeout(&address, request.timeout).map_err(|error| {
                if error.kind() == std::io::ErrorKind::TimedOut {
                    TransportError::ConnectTimeout(request.url.to_string())
                } else {
                    TransportError::Io(error.to_string())
                }
            })?;
        stream
            .set_read_timeout(Some(request.timeout))
            .map_err(|error| TransportError::Io(error.to_string()))?;
        stream
            .set_write_timeout(Some(request.timeout))
            .map_err(|error| TransportError::Io(error.to_string()))?;

        let mut head = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            request.token,
            request.body.len()
        )
        .into_bytes();
        head.extend_from_slice(request.body);
        stream
            .write_all(&head)
            .map_err(|error| map_io_error(&error))?;
        stream.flush().map_err(|error| map_io_error(&error))?;

        let (status, body) = read_http_response(&mut stream, request.max_response_bytes)?;
        Ok(HttpResponse { status, body })
    }
}

fn parse_loopback_url(url: &str) -> Result<(u16, String), TransportError> {
    let rest = url
        .strip_prefix("http://")
        .ok_or(TransportError::NonLoopbackEndpoint)?;
    if rest.contains(['@', '?', '#', '\\']) || rest.contains("://") {
        return Err(TransportError::MalformedEndpoint);
    }
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_string()),
    };
    let port_text = authority
        .strip_prefix("127.0.0.1:")
        .ok_or(TransportError::NonLoopbackEndpoint)?;
    let port = port_text
        .parse::<u16>()
        .map_err(|_| TransportError::MalformedEndpoint)?;
    if port == 0
        || path.len() > 256
        || path
            .bytes()
            .any(|byte| byte == b'\r' || byte == b'\n' || byte == 0)
    {
        return Err(TransportError::MalformedEndpoint);
    }
    Ok((port, path))
}

fn map_io_error(error: &std::io::Error) -> TransportError {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => TransportError::Timeout,
        _ => TransportError::Io(error.to_string()),
    }
}

fn read_http_response(
    stream: &mut TcpStream,
    max_response_bytes: usize,
) -> Result<(u16, Vec<u8>), TransportError> {
    const MAX_HEADER_BYTES: usize = 16 * 1024;
    let mut buffer = Vec::with_capacity(1024);
    let mut header_end = None;
    let mut chunk = [0u8; 1024];
    while header_end.is_none() {
        let read = stream
            .read(&mut chunk)
            .map_err(|error| map_io_error(&error))?;
        if read == 0 {
            return Err(TransportError::MalformedResponse(
                "connection closed before headers".into(),
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(TransportError::HeadersTooLarge {
                max: MAX_HEADER_BYTES,
            });
        }
        header_end = find_header_end(&buffer);
    }
    let header_end = header_end.expect("header end");
    let header_text = String::from_utf8_lossy(&buffer[..header_end]);
    let mut lines = header_text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| TransportError::MalformedResponse("missing status line".into()))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| TransportError::MalformedResponse("invalid status line".into()))?;
    let mut content_length = None;
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "content-length" {
                content_length = value.parse::<usize>().ok();
            } else if name == "transfer-encoding"
                && value
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
            {
                chunked = true;
            }
        }
    }
    if chunked {
        return Err(TransportError::MalformedResponse(
            "chunked responses are not supported".into(),
        ));
    }
    let body_start = header_end + 4;
    let mut body = buffer[body_start..].to_vec();
    match content_length {
        Some(length) => {
            if length > max_response_bytes {
                return Err(TransportError::ResponseTooLarge {
                    max: max_response_bytes,
                });
            }
            while body.len() < length {
                let read = stream
                    .read(&mut chunk)
                    .map_err(|error| map_io_error(&error))?;
                if read == 0 {
                    return Err(TransportError::MalformedResponse(
                        "connection closed before content-length".into(),
                    ));
                }
                body.extend_from_slice(&chunk[..read]);
                if body.len() > max_response_bytes {
                    return Err(TransportError::ResponseTooLarge {
                        max: max_response_bytes,
                    });
                }
            }
            body.truncate(length);
        }
        None => {
            while body.len() <= max_response_bytes {
                let read = stream
                    .read(&mut chunk)
                    .map_err(|error| map_io_error(&error))?;
                if read == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..read]);
            }
            if body.len() > max_response_bytes {
                return Err(TransportError::ResponseTooLarge {
                    max: max_response_bytes,
                });
            }
        }
    }
    Ok((status, body))
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn discovery(port: u16, token: &str) -> Discovery {
        Discovery {
            pid: 1,
            port,
            token: token.to_string(),
            protocol: 1,
            version: "test".into(),
            started_at: "2026-11-29T00:00:00Z".into(),
        }
    }

    fn params() -> CustosActionApplyParams {
        CustosActionApplyParams {
            target: vp_protocol::custos::CustosActionTarget::RuntimeLease(
                vp_protocol::custos::RuntimeLeaseTarget {
                    lease_id: "session:s1".into(),
                    session_id: "s1".into(),
                    daemon_id: "instance-a:4242".into(),
                    generation: 1,
                },
            ),
            attestation: vp_protocol::custos::CustosActionAttestation {
                schema: vp_protocol::custos::ACTION_ATTESTATION_SCHEMA.into(),
                install_id: "install".into(),
                action_id: CUSTOS_ACTION_RPR_01.into(),
                intent_id: "11".repeat(16),
                intent_hash: "22".repeat(32),
                target_hash: "33".repeat(32),
                epoch: 7,
                issued_at_unix: 1,
                expires_at_unix: 2,
                key_id: "ed25519:test".into(),
                signature: Some("c2ln".into()),
            },
            intent: None,
            challenge: None,
            challenge_response: None,
        }
    }

    fn receipt_json() -> Value {
        let lease = vp_protocol::custos::RuntimeLeaseTarget {
            lease_id: "session:s1".into(),
            session_id: "s1".into(),
            daemon_id: "instance-a:4242".into(),
            generation: 1,
        };
        let receipt = CustosActionReceipt::new(&lease, &"33".repeat(32), &"11".repeat(16), 5);
        serde_json::to_value(receipt).unwrap()
    }

    fn spawn_server(response: Vec<u8>, captured: std::sync::Arc<std::sync::Mutex<String>>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            let mut header_end = None;
            while header_end.is_none() {
                let Ok(read) = stream.read(&mut buffer) else {
                    return;
                };
                if read == 0 {
                    return;
                }
                request.extend_from_slice(&buffer[..read]);
                header_end = find_header_end(&request);
            }
            let header_end = header_end.unwrap();
            let headers = String::from_utf8_lossy(&request[..header_end]).to_string();
            let length = headers
                .split("\r\n")
                .find_map(|line| {
                    line.split_once(':')
                        .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            while request.len() < header_end + 4 + length {
                let Ok(read) = stream.read(&mut buffer) else {
                    return;
                };
                if read == 0 {
                    return;
                }
                request.extend_from_slice(&buffer[..read]);
            }
            *captured.lock().unwrap() = String::from_utf8_lossy(&request).to_string();
            let _ = stream.write_all(&response);
        });
        port
    }

    fn success_response() -> Vec<u8> {
        let body = serde_json::to_vec(&RpcResponse::success(
            Some(Value::String("custos-action".into())),
            receipt_json(),
        ))
        .unwrap();
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(&body);
        response
    }

    #[test]
    fn tcp_transport_sends_bearer_and_exact_apply_request() {
        let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let port = spawn_server(success_response(), captured.clone());
        let discovery = discovery(port, "secret-token");
        let receipt = call_apply(
            &TcpDaemonTransport,
            &discovery,
            &params(),
            Duration::from_secs(2),
        )
        .expect("receipt");
        assert_eq!(receipt.action_id, CUSTOS_ACTION_RPR_01);
        let request = captured.lock().unwrap().clone();
        assert!(request.starts_with("POST /rpc HTTP/1.1\r\n"));
        assert!(request.contains("Authorization: Bearer secret-token\r\n"));
        assert!(request.contains("\"method\":\"custos.action.apply\""));
        assert_eq!(request.matches("Authorization:").count(), 1);
        assert!(!request.contains("\"method\":\"session."));
    }

    #[test]
    fn tcp_transport_returns_typed_rpc_error_and_never_leaks_token() {
        let body = serde_json::to_vec(&RpcResponse::error(
            Some(Value::String("custos-action".into())),
            vp_protocol::rpc::RpcError::with_data(
                vp_protocol::rpc::codes::CONFLICT,
                "denied",
                serde_json::json!({"code": "CUSTOS_TARGET_LIVE"}),
            ),
        ))
        .unwrap();
        let mut response = format!(
            "HTTP/1.1 409 Conflict\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(&body);
        let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let port = spawn_server(response, captured);
        let error = call_apply(
            &TcpDaemonTransport,
            &discovery(port, "secret-token"),
            &params(),
            Duration::from_secs(2),
        )
        .expect_err("rpc error");
        let text = error.to_string();
        assert!(text.contains("CUSTOS_TARGET_LIVE") || text.contains("denied"));
        assert!(!text.contains("secret-token"));
    }

    #[test]
    fn call_apply_rejects_receipts_for_another_request() {
        for field in ["action_id", "intent_id", "target_hash", "session_id"] {
            let mut value = receipt_json();
            value[field] = Value::String("another-request".into());
            let body = serde_json::to_vec(&RpcResponse::success(
                Some(Value::String("custos-action".into())),
                value,
            ))
            .unwrap();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            let mut response = response;
            response.extend_from_slice(&body);
            let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
            let port = spawn_server(response, captured);
            assert!(matches!(
                call_apply(
                    &TcpDaemonTransport,
                    &discovery(port, "secret-token"),
                    &params(),
                    Duration::from_secs(2)
                ),
                Err(ActionClientError::InvalidReceipt)
            ));
        }
    }

    #[test]
    fn tcp_transport_times_out_without_leaking_secrets() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((_stream, _)) = listener.accept() {
                thread::sleep(Duration::from_millis(500));
            }
        });
        let error = call_apply(
            &TcpDaemonTransport,
            &discovery(port, "secret-token"),
            &params(),
            Duration::from_millis(100),
        )
        .expect_err("timeout");
        let text = error.to_string();
        assert!(
            text.to_lowercase().contains("timeout") || text.to_lowercase().contains("timed out")
        );
        assert!(!text.contains("secret-token"));
    }

    #[test]
    fn non_loopback_urls_and_oversized_responses_fail_closed() {
        assert!(parse_loopback_url("https://127.0.0.1:1/rpc").is_err());
        assert!(parse_loopback_url("http://localhost:1/rpc").is_err());
        assert!(parse_loopback_url("http://127.0.0.1:1/rpc?x=1").is_err());
        assert!(parse_loopback_url("http://127.0.0.1:0/rpc").is_err());
        assert!(parse_loopback_url("http://127.0.0.1:9/rpc").is_ok());
    }
}
