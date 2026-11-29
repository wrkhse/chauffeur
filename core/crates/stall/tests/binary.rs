//! The shipped binary's successful handshake path through a fake barn host.
//!
//! The host answers `stall.start` and pipelines a hook frame in the same
//! write, so the exact verdict proves `run()` carried the buffered bytes
//! from `from_env` through `into_parts` into the frame reader.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const MANIFEST: &str = r#"{"name":"chauffeur-triage-framed","needs":[],"tools":[]}"#;
const EXPECTED_VERDICT: &str = "{\"type\":\"hook\",\"id\":1,\"outcome\":{\"annotate\":{\"fields\":{\"chauffeurOutcome\":\"allow\",\"chauffeurTriaged\":true}}}}}\n";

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
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// Kill a leftover child before its temp folder is removed.
struct Stall(Child);

impl Drop for Stall {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let started = Instant::now();

        while started.elapsed() <= Duration::from_secs(5) {
            match self.0.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }
}

/// Accept with a deadline so a missing handshake fails with a name.
fn accept_with_deadline(listener: &UnixListener) -> Result<UnixStream, String> {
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

/// Find the binary from any target layout, including nextest's build dirs.
fn binary_path() -> Result<PathBuf, String> {
    let test_binary = std::env::current_exe()
        .map_err(|error| format!("the test executable: {error}"))?;

    for directory in test_binary.ancestors().skip(1) {
        let candidate = directory.join("chauffeur-stall");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    Err("could not find the chauffeur-stall binary".to_owned())
}

/// Spawn the shipped binary with the fake barn's socket and token.
fn spawn_stall(folder: &PluginFolder) -> Result<Stall, String> {
    let binary = binary_path()?;
    let child = Command::new(binary)
        .arg(folder.path())
        .env("BARN_SOCKET", folder.socket())
        .env("BARN_TOKEN", "test-token")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("spawn the stall binary: {error}"))?;

    Ok(Stall(child))
}

/// Check the real `stall.start` request the binary wrote.
fn check_handshake(reader: &mut BufReader<UnixStream>) -> Result<(), String> {
    let line = read_line(reader)?;
    let start: Value = serde_json::from_str(&line)
        .map_err(|error| format!("parse stall.start: {error}"))?;

    if start.get("jsonrpc") != Some(&json!("2.0")) {
        return Err(format!("unexpected jsonrpc: {start}"));
    }
    if start.get("method") != Some(&json!("stall.start")) {
        return Err(format!("unexpected method: {start}"));
    }
    if start.get("id") != Some(&json!(1)) {
        return Err(format!("unexpected id: {start}"));
    }

    let params = start
        .get("params")
        .ok_or_else(|| format!("missing handshake params: {start}"))?;
    if params.get("protocol") != Some(&json!(1)) {
        return Err(format!("unexpected protocol: {params}"));
    }
    if params.get("token") != Some(&json!("test-token")) {
        return Err(format!("unexpected token: {params}"));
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

/// Wait for the binary to exit after the fake host closes its socket.
fn wait_for_stall(stall: &mut Stall) -> Result<std::process::ExitStatus, String> {
    let started = Instant::now();

    loop {
        match stall.0.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if started.elapsed() > Duration::from_secs(10) => {
                return Err(
                    "the stall did not exit after the host closed".to_owned()
                );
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
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("make accept bounded: {error}"))?;
    let mut stall = spawn_stall(&folder)?;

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
    let status = wait_for_stall(&mut stall)?;
    if !status.success() {
        return Err(format!("the stall exited with {status}"));
    }

    Ok(())
}
