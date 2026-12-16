//! MCP stdio transport.

use std::process::Stdio;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use vp_protocol::types::McpServer;

use super::{McpSessionInfo, timeout, transport};

const MAX_STDIO_LINE_BYTES: usize = 2 * 1024 * 1024;

/// Read one newline-terminated JSON-RPC message while enforcing a hard byte
/// cap incrementally via `fill_buf`/`consume`. Unlike `Lines::next_line`, an
/// unterminated line stops growing as soon as the cap is crossed (RM-1),
/// and the caller closes the session because the stream is then
/// desynchronized.
async fn read_bounded_line(
    reader: &mut BufReader<ChildStdout>,
    max_bytes: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let (consume_len, found_newline) = {
            let available = reader.fill_buf().await?;
            if available.is_empty() {
                if line.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(line));
            }
            if let Some(position) = available.iter().position(|byte| *byte == b'\n') {
                if line.len().saturating_add(position + 1) > max_bytes {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("MCP response line exceeds {} bytes", max_bytes),
                    ));
                }
                line.extend_from_slice(&available[..=position]);
                (position + 1, true)
            } else {
                let length = available.len();
                if line.len().saturating_add(length) > max_bytes {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("MCP response line exceeds {} bytes", max_bytes),
                    ));
                }
                line.extend_from_slice(available);
                (length, false)
            }
        };
        reader.consume(consume_len);
        if found_newline {
            return Ok(Some(line));
        }
    }
}

/// One long-lived MCP server process speaking newline-delimited JSON-RPC.
pub(super) struct StdioSession {
    name: String,
    child: Child,
    pid: Option<u32>,
    stdin: ChildStdin,
    reader: BufReader<ChildStdout>,
    next_id: u64,
    info: McpSessionInfo,
}

impl StdioSession {
    pub(super) async fn connect(server: &McpServer) -> Result<Self> {
        if server.command.trim().is_empty() {
            bail!("MCP stdio server {} has no command", server.name);
        }
        let mut command = Command::new(&server.command);
        command
            .args(&server.args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for key in [
            "PATH", "HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "TMPDIR", "TZ",
        ] {
            if let Ok(value) = std::env::var(key) {
                command.env(key, value);
            }
        }
        for (key, value) in &server.env {
            // RM-5: credential-like values must be `${ENV_VAR}` references and
            // are expanded only at spawn from the daemon environment. Legacy
            // literal secrets fail closed instead of being inherited silently.
            if super::is_sensitive_env_key(key) && !super::is_env_reference_only(value) {
                bail!(
                    "MCP environment variable {key} looks credential-like; configure a ${{ENV_VAR}} reference instead of a literal secret"
                );
            }
            if value.contains("${") && !super::is_env_reference_only(value) {
                // Allow non-sensitive templates that reference env vars; a
                // sensitive value must be exactly one reference.
                super::validate_env_template(value).with_context(|| {
                    format!("MCP environment variable {key} has an invalid reference")
                })?;
            }
            let expanded =
                super::expand_env_template_with(value, |variable| std::env::var(variable).ok())
                    .with_context(|| format!("expanding MCP environment variable {key}"))?;
            command.env(key, &expanded);
        }
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command
            .spawn()
            .with_context(|| format!("starting MCP server {}", server.name))?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("MCP server {} has no stdin", server.name))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("MCP server {} has no stdout", server.name))?;
        let mut session = Self {
            name: server.name.clone(),
            child,
            pid,
            stdin,
            reader: BufReader::new(stdout),
            next_id: 1,
            info: McpSessionInfo::default(),
        };
        let initialized = timeout(
            "initialize",
            session.request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "VerlinPark", "version": env!("CARGO_PKG_VERSION")}
                }),
            ),
        )
        .await?;
        session.info = McpSessionInfo::from_initialize(&initialized);
        session
            .notify("notifications/initialized", json!({}))
            .await?;
        Ok(session)
    }

    pub(super) fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub(super) fn info(&self) -> McpSessionInfo {
        self.info.clone()
    }

    pub(super) async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await
        .map_err(|error| transport(format!("MCP {method} write failed: {error}")))
    }

    pub(super) async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.request_preemptible(method, params, None, None).await
    }

    pub(super) async fn request_preemptible(
        &mut self,
        method: &str,
        params: Value,
        token: Option<&vp_providers::PreemptToken>,
        handler: Option<super::elicitation::ServerRequestHandler>,
    ) -> Result<Value> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await
        .map_err(|error| transport(format!("MCP {method} write failed: {error}")))?;
        loop {
            if let Some(token) = token
                && token.is_preempted()
            {
                self.cancel_request(id, method).await;
                bail!("MCP {method} was preempted");
            }
            let read = timeout("response", async {
                match read_bounded_line(&mut self.reader, MAX_STDIO_LINE_BYTES).await {
                    Ok(line) => Ok(line),
                    Err(error) => {
                        // An over-limit line leaves the stream desynchronized;
                        // close the session/child so a partial line cannot be
                        // consumed by the next request (RM-1).
                        self.close().await;
                        Err(transport(format!("MCP {method} read failed: {error}")))
                    }
                }
            });
            let line = match token {
                Some(token) => {
                    tokio::select! {
                        _ = token.cancelled() => {
                            self.cancel_request(id, method).await;
                            bail!("MCP {method} was preempted");
                        }
                        line = read => line?,
                    }
                }
                None => read.await?,
            }
            .ok_or_else(|| transport(format!("MCP server {} closed stdout", self.name)))?;
            if line.iter().all(|byte| byte.is_ascii_whitespace()) {
                continue;
            }
            let value: Value = serde_json::from_slice(&line)
                .with_context(|| format!("parsing MCP {method} response"))?;
            if let Some(server_method) = value.get("method").and_then(Value::as_str) {
                if let Some(request_id) = value.get("id").cloned() {
                    let response = match (server_method, handler.as_ref()) {
                        ("elicitation/create", Some(handler)) => match handler(value.clone()).await
                        {
                            Ok(result) => {
                                json!({"jsonrpc": "2.0", "id": request_id, "result": result})
                            }
                            Err(error) => json!({
                                "jsonrpc": "2.0",
                                "id": request_id,
                                "error": {"code": -32603, "message": format!("{error:#}")}
                            }),
                        },
                        _ => json!({
                            "jsonrpc": "2.0",
                            "id": request_id,
                            "error": {
                                "code": -32601,
                                "message": "VerlinPark does not implement this server-initiated MCP method"
                            }
                        }),
                    };
                    self.write_message(&response).await.map_err(|error| {
                        transport(format!("MCP {method} response failed: {error}"))
                    })?;
                }
                continue;
            }
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                bail!(
                    "MCP {method} failed: {}",
                    error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown error")
                );
            }
            return value
                .get("result")
                .cloned()
                .ok_or_else(|| anyhow!("MCP {method} response has no result"));
        }
    }

    /// Best-effort protocol cancellation. The request is never replayed and a
    /// server that does not implement cancellation simply ignores the
    /// notification.
    async fn cancel_request(&mut self, id: u64, method: &str) {
        let _ = self
            .write_message(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {
                    "requestId": id,
                    "reason": format!("preempted while running {method}"),
                }
            }))
            .await;
    }

    async fn write_message(&mut self, message: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        self.stdin
            .write_all(&line)
            .await
            .map_err(|error| anyhow!("write failed: {error}"))?;
        self.stdin
            .flush()
            .await
            .map_err(|error| anyhow!("flush failed: {error}"))?;
        Ok(())
    }

    pub(super) async fn close(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl Drop for StdioSession {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid.and_then(|pid| i32::try_from(pid).ok()) {
            // SAFETY: negative pid targets the process group created above.
            // ESRCH is the expected no-op when the group already exited.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        let _ = self.child.start_kill();
    }
}
