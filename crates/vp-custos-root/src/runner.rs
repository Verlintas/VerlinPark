//! Injectable command execution for privileged installer operations.
//!
//! Every `dscl`, `plutil`, `launchctl`, `id`, and `sw_vers` call goes through
//! [`CommandRunner`]. The production [`RealRunner`] passes argv directly (no
//! shell), clears the environment, and sets a minimal PATH. Tests use
//! [`FakeRunner`] to record exact argv and inject failures without touching the
//! real machine.

use std::collections::VecDeque;
use std::io::{self, Write as _};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use thiserror::Error;

/// Minimal PATH for root maintenance commands.
pub const MINIMAL_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// One command request. `expected_exit_codes` defaults to `[0]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRequest {
    pub program: String,
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    pub expected_exit_codes: Vec<i32>,
}

impl CommandRequest {
    pub fn new(program: impl Into<String>, args: impl IntoIterator<Item = String>) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().collect(),
            stdin: None,
            expected_exit_codes: vec![0],
        }
    }

    pub fn with_stdin(mut self, stdin: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(stdin.into());
        self
    }

    pub fn with_expected_exit_codes(mut self, codes: impl IntoIterator<Item = i32>) -> Self {
        let codes: Vec<i32> = codes.into_iter().collect();
        if !codes.is_empty() {
            self.expected_exit_codes = codes;
        }
        self
    }

    pub fn command_line(&self) -> String {
        let mut out = self.program.clone();
        for arg in &self.args {
            out.push(' ');
            out.push_str(arg);
        }
        out
    }
}

/// Captured command result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    pub fn success(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            exit_code: 0,
            stdout: stdout.into(),
            stderr: Vec::new(),
        }
    }

    pub fn stdout_string(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_string(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

#[derive(Debug, Error)]
pub enum RunnerError {
    #[error("spawn {program}: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("write stdin for {program}: {source}")]
    Stdin {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("wait for {program}: {source}")]
    Wait {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error(
        "command {program} exited {exit_code} (expected {expected:?}): {stderr}",
        program = .program,
        exit_code = .exit_code,
        expected = .expected,
        stderr = .stderr
    )]
    UnexpectedExit {
        program: String,
        args: Vec<String>,
        exit_code: i32,
        expected: Vec<i32>,
        stderr: String,
    },
}

/// Privileged command surface. Callers cannot bypass this trait in installer
/// execution without supplying a different explicit implementation.
pub trait CommandRunner {
    fn run(&self, request: &CommandRequest) -> Result<CommandOutput, RunnerError>;
}

/// Production runner: argv only, no shell, cleared environment.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealRunner;

impl CommandRunner for RealRunner {
    fn run(&self, request: &CommandRequest) -> Result<CommandOutput, RunnerError> {
        let mut command = Command::new(&request.program);
        command
            .args(&request.args)
            .env_clear()
            .env("PATH", MINIMAL_PATH)
            .env("LC_ALL", "C")
            .stdin(if request.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|source| RunnerError::Spawn {
            program: request.program.clone(),
            source,
        })?;
        if let Some(stdin) = &request.stdin
            && let Some(mut pipe) = child.stdin.take()
        {
            pipe.write_all(stdin).map_err(|source| RunnerError::Stdin {
                program: request.program.clone(),
                source,
            })?;
        }
        let output = child
            .wait_with_output()
            .map_err(|source| RunnerError::Wait {
                program: request.program.clone(),
                source,
            })?;
        let exit_code = output.status.code().unwrap_or(-1);
        if !request.expected_exit_codes.contains(&exit_code) {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(RunnerError::UnexpectedExit {
                program: request.program.clone(),
                args: request.args.clone(),
                exit_code,
                expected: request.expected_exit_codes.clone(),
                stderr: stderr.chars().take(4000).collect(),
            });
        }
        Ok(CommandOutput {
            exit_code,
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

type FakeHandler = Box<dyn Fn(&CommandRequest) -> FakeResponse + Send + Sync>;

/// Test double. It records every request and can return scripted output or fail
/// a chosen step through a handler; no process is spawned.
pub struct FakeRunner {
    calls: Mutex<Vec<CommandRequest>>,
    handler: FakeHandler,
}

#[derive(Clone, Debug, Default)]
pub struct FakeResponse {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl FakeResponse {
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            exit_code: 0,
            stdout: stdout.into(),
            stderr: Vec::new(),
        }
    }

    pub fn failure(exit_code: i32, stderr: impl Into<Vec<u8>>) -> Self {
        Self {
            exit_code,
            stdout: Vec::new(),
            stderr: stderr.into(),
        }
    }
}

impl Default for FakeRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeRunner {
    pub fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(|_| FakeResponse::ok(Vec::new())),
        }
    }

    pub fn with_handler<F>(handler: F) -> Self
    where
        F: Fn(&CommandRequest) -> FakeResponse + Send + Sync + 'static,
    {
        Self {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        }
    }

    /// Build a runner that returns queued responses in call order, then
    /// succeeds with empty output.
    pub fn scripted(responses: impl IntoIterator<Item = FakeResponse>) -> Self {
        let queue = Mutex::new(responses.into_iter().collect::<VecDeque<_>>());
        Self::with_handler(move |_| {
            queue
                .lock()
                .ok()
                .and_then(|mut queue| queue.pop_front())
                .unwrap_or_else(|| FakeResponse::ok(Vec::new()))
        })
    }

    pub fn calls(&self) -> Vec<CommandRequest> {
        self.calls
            .lock()
            .map(|calls| calls.clone())
            .unwrap_or_default()
    }

    pub fn call_count(&self) -> usize {
        self.calls.lock().map(|calls| calls.len()).unwrap_or(0)
    }
}

impl CommandRunner for FakeRunner {
    fn run(&self, request: &CommandRequest) -> Result<CommandOutput, RunnerError> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(request.clone());
        }
        let response = (self.handler)(request);
        if !request.expected_exit_codes.contains(&response.exit_code) {
            return Err(RunnerError::UnexpectedExit {
                program: request.program.clone(),
                args: request.args.clone(),
                exit_code: response.exit_code,
                expected: request.expected_exit_codes.clone(),
                stderr: String::from_utf8_lossy(&response.stderr)
                    .chars()
                    .take(4000)
                    .collect(),
            });
        }
        Ok(CommandOutput {
            exit_code: response.exit_code,
            stdout: response.stdout,
            stderr: response.stderr,
        })
    }
}

/// Convenience for callers that want a command with expected non-zero cleanup
/// codes (for example bootout of a missing service).
pub fn tolerate_exit_codes(program: impl Into<String>, args: Vec<String>) -> CommandRequest {
    CommandRequest::new(program, args).with_expected_exit_codes([0, 3, 113])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_records_argv_and_honors_expected_codes() {
        let runner = FakeRunner::scripted([FakeResponse::ok(b"0\n".to_vec())]);
        let request = CommandRequest::new("/usr/bin/id", vec!["-u".to_string()]);
        let output = runner.run(&request).expect("id succeeds");
        assert_eq!(output.stdout_string(), "0\n");
        assert_eq!(runner.calls(), vec![request]);

        let failing = CommandRequest::new(
            "/bin/launchctl",
            vec!["bootstrap".to_string(), "system".to_string()],
        );
        let runner = FakeRunner::with_handler(|_| FakeResponse::failure(1, b"denied".to_vec()));
        let error = runner.run(&failing).expect_err("non-zero fails");
        assert!(matches!(
            error,
            RunnerError::UnexpectedExit { exit_code: 1, .. }
        ));
    }
}
