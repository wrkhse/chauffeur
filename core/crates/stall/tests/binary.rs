//! The shipped binary's successful handshake path through a fake barn host.
//!
//! The host answers `stall.start` and pipelines a hook frame in the same
//! write, so the exact verdict proves `run()` carried the buffered bytes
//! from `from_env` through `into_parts` into the frame reader.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const MANIFEST: &str = r#"{"name":"chauffeur-triage-framed","needs":[],"tools":[]}"#;
const EXPECTED_VERDICT: &str = "{\"type\":\"hook\",\"id\":1,\"outcome\":{\"annotate\":{\"fields\":{\"chauffeurOutcome\":\"allow\",\"chauffeurTriaged\":true}}}}\n";

const PLUGIN: &str = r#"
return {
  name = 'chauffeur-triage-framed',
  tools = {},
  eventBefore = function(event, ctx)
    local judgment = ctx.judge(event)
    local verdict = judgment.verdict
    local outcome = "ask"
    if type(verdict) == "table" and verdict.outcome then
      outcome = verdict.outcome
    end
    if outcome == "deny" then return ctx.drop() end
    return ctx.annotate({
      chauffeurTriaged = true,
      chauffeurOutcome = outcome,
    })
  end,
}
"#;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct PluginFolder(PathBuf);

impl PluginFolder {
    fn new() -> Result<Self, String> {
        let root = std::env::temp_dir().join(format!(
            "chauffeur-framed-bin-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir_all(&root)
            .map_err(|error| format!("create plugin folder: {error}"))?;
        std::fs::write(root.join("plugin.luau"), PLUGIN)
            .map_err(|error| format!("write plugin: {error}"))?;
        std::fs::write(root.join("manifest.json"), MANIFEST)
            .map_err(|error| format!("write manifest: {error}"))?;

        Ok(Self(root))
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn socket(&self) -> PathBuf {
        self.0.join("barn.sock")
    }
}

impl Drop for PluginFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Kill a leftover child before its temp folder is removed.
struct Stall(Child);

impl Drop for Stall {
    fn drop(&mut self) {
        let _ = self.0.kill();
        // Drop cannot move the Child into a thread, so keep the reap bounded.
        let started = Instant::now();

        while started.elapsed() <= Duration::from_secs(5) {
            match self.0.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }
}

/// Accept with a bounded poll; a blocking helper thread could outlive a timeout.
fn accept_with_deadline(listener: &UnixListener) -> Result<UnixStream, String> {
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("make accept bounded: {error}"))?;
    let started = Instant::now();

    loop {
        match listener.accept() {
            Ok((stream, _)) => return Ok(stream),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if started.elapsed() > Duration::from_secs(10) {
                    return Err("the stall did not connect".to_owned());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(format!("accept failed: {error}")),
        }
    }
}

fn read_line(reader: &mut BufReader<UnixStream>) -> Result<String, String> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|error| format!("read a framed line: {error}"))?;

    Ok(line)
}

/// Spawn the shipped binary with only the variables barn passes to it.
fn spawn_stall(folder: &PluginFolder) -> Result<Stall, String> {
    let child = Command::new(env!("CARGO_BIN_EXE_chauffeur-stall"))
        .arg(folder.path())
        .env_clear()
        .env("BARN_SOCKET", folder.socket())
        .env("BARN_TOKEN", "test-token")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("spawn the stall binary: {error}"))?;

    Ok(Stall(child))
}

/// Check the whole `stall.start` request against barn's fixed contract.
fn check_handshake(reader: &mut BufReader<UnixStream>) -> Result<(), String> {
    let line = read_line(reader)?;
    let start: Value = serde_json::from_str(&line)
        .map_err(|error| format!("parse stall.start: {error}"))?;
    let expected = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "stall.start",
        "params": { "protocol": 1, "token": "test-token" },
    });

    if start != expected {
        return Err(format!("unexpected stall.start: {start}"));
    }

    Ok(())
}

/// Write the reply and hook frame together so the handshake reader buffers it.
fn write_pipelined(
    reader: &mut BufReader<UnixStream>,
    state: &str,
) -> Result<(), String> {
    let reply = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": { "state": state },
    });

    let mut both = serde_json::to_vec(&reply)
        .map_err(|error| format!("encode the handshake reply: {error}"))?;
    both.push(b'\n');
    let mut hook = serde_json::to_vec(&json!({
        "type": "hook",
        "id": 1,
        "version": 1,
        "hook": "eventBefore",
        "call": {
            "tool": "sourcefed",
            "name": "eventBefore",
            "input": {
                "kind": "issue.comment",
                "author": "alice",
                "body": "ready",
            },
        },
    }))
    .map_err(|error| format!("encode the hook frame: {error}"))?;
    hook.push(b'\n');
    both.extend_from_slice(&hook);
    reader
        .get_mut()
        .write_all(&both)
        .map_err(|error| format!("write the reply and hook frame together: {error}"))
}

/// Reap with a bounded poll; a blocking helper thread could outlive a timeout.
fn wait_for_stall(mut stall: Stall) -> Result<ExitStatus, String> {
    let started = Instant::now();

    loop {
        match stall.0.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if started.elapsed() > Duration::from_secs(10) => {
                return Err("the stall did not exit".to_owned());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => return Err(format!("wait for the stall: {error}")),
        }
    }
}

#[test]
fn binary_handshake_and_pipelined_hook_are_served() -> Result<(), String> {
    let folder = PluginFolder::new()?;
    let socket = folder.socket();
    let listener = UnixListener::bind(&socket)
        .map_err(|error| format!("bind a fake barn socket: {error}"))?;
    let stall = spawn_stall(&folder)?;

    let stream = accept_with_deadline(&listener)?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|error| format!("bound each read: {error}"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(|error| format!("bound each write: {error}"))?;
    let mut reader = BufReader::new(stream);
    check_handshake(&mut reader)?;

    let state = folder
        .path()
        .to_str()
        .ok_or_else(|| "a UTF-8 plugin path".to_owned())?;
    write_pipelined(&mut reader, state)?;

    let verdict = read_line(&mut reader)?;
    if verdict != EXPECTED_VERDICT {
        return Err(format!("unexpected hook reply: {verdict}"));
    }

    drop(reader);
    // A closed peer is a clean end of service: main maps ServeError::Closed
    // to a successful exit, so any other exit code is a real failure.
    let status = wait_for_stall(stall)?;
    if status.code() != Some(0) {
        return Err(format!("unexpected stall exit: {status}"));
    }

    Ok(())
}
