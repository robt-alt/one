use serde_json::Value;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};

/// Unified read error for interactive line-delimited stdio CLI protocols
/// (Codex App-Server, ACP JSON-RPC, Claude Code NDJSON control protocol).
pub enum StdioReadErr {
    Io(String),
    TimedOut,
}

/// Active execution timeout budget that pauses automatically while waiting on human interaction
/// (`RuntimeInteractionHandler::request`), so users reviewing an approval or input card never
/// trigger spurious turn timeouts.
pub struct ActiveTimeoutBudget {
    remaining: Option<Duration>,
}

impl ActiveTimeoutBudget {
    pub fn new(timeout_secs: u64) -> Self {
        Self {
            remaining: (timeout_secs > 0).then(|| Duration::from_secs(timeout_secs)),
        }
    }

    pub async fn next_line(
        &mut self,
        lines: &mut tokio::io::Lines<BufReader<ChildStdout>>,
    ) -> Result<Option<String>, StdioReadErr> {
        let Some(rem) = self.remaining else {
            return lines
                .next_line()
                .await
                .map_err(|e| StdioReadErr::Io(e.to_string()));
        };
        if rem.is_zero() {
            return Err(StdioReadErr::TimedOut);
        }
        let started = Instant::now();
        match tokio::time::timeout(rem, lines.next_line()).await {
            Ok(Ok(line)) => {
                self.remaining = Some(rem.saturating_sub(started.elapsed()));
                Ok(line)
            }
            Ok(Err(e)) => Err(StdioReadErr::Io(e.to_string())),
            Err(_) => {
                self.remaining = Some(Duration::ZERO);
                Err(StdioReadErr::TimedOut)
            }
        }
    }
}

/// Append one stdout line to a raw transcript buffer without leading blank newlines.
pub fn append_raw_line(raw_stdout: &mut String, line: &str) {
    if !raw_stdout.is_empty() {
        raw_stdout.push('\n');
    }
    raw_stdout.push_str(line);
}

/// Buffered stdout line reader enabling concurrent `tokio::select!` monitoring while awaiting
/// human interaction so subprocess EOF/crashes or server-side cancellations immediately drop
/// pending UI cards without losing any queued JSON/NDJSON frames.
pub struct BufferedLineStream {
    pub lines: tokio::io::Lines<BufReader<ChildStdout>>,
    pub queued: VecDeque<String>,
    pub eof: bool,
}

impl BufferedLineStream {
    pub fn new(lines: tokio::io::Lines<BufReader<ChildStdout>>) -> Self {
        Self {
            lines,
            queued: VecDeque::new(),
            eof: false,
        }
    }

    pub async fn next_line(
        &mut self,
        budget: &mut ActiveTimeoutBudget,
        raw_stdout: &mut String,
    ) -> Result<Option<String>, StdioReadErr> {
        if let Some(q) = self.queued.pop_front() {
            return Ok(Some(q));
        }
        if self.eof {
            return Ok(None);
        }
        match budget.next_line(&mut self.lines).await? {
            Some(line) => {
                append_raw_line(raw_stdout, &line);
                Ok(Some(line))
            }
            None => {
                self.eof = true;
                Ok(None)
            }
        }
    }
}

/// Serialize one JSON-RPC or NDJSON payload as a single newline-delimited frame and flush.
pub async fn write_json_line(stdin: &mut ChildStdin, payload: &Value) -> Result<(), String> {
    let mut encoded = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    encoded.push('\n');
    stdin
        .write_all(encoded.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())
}

/// Format a standard JSON-RPC `error` object with a protocol prefix.
pub fn format_rpc_error(protocol_label: &str, err: &Value) -> String {
    let code = err.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
    let fallback = format!("{protocol_label} JSON-RPC error");
    let msg = err
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or(&fallback);
    if code != 0 {
        format!("{protocol_label} error ({code}): {msg}")
    } else {
        msg.to_string()
    }
}
