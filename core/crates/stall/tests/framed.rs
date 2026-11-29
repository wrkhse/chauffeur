//! The shipped stall wiring driven through barn's real handshake and serve.
//!
//! The fake host writes the `stall.start` reply and a hook frame in one
//! write, so the frame lands in the handshake reader's buffer. The shipped
//! `serve_plugin` must carry those bytes into barn's frame reader.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use barn_luau_stall::serve::ServeError;
use barn_stall::into_parts;
use chauffeur_stall::{MainError, serve_plugin};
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

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct PluginFolder(PathBuf);

impl PluginFolder {
    fn new() -> Result<Self, String> {
        let root = std::env::temp_dir().join(format!(
            "chauffeur-framed-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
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

/// One real `issue.comment` hook frame, in barn's wire shape.
fn hook_request() -> Value {
    json!({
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
    })
}

/// Check the real `stall.start` request the stall wrote.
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
    let mut hook = serde_json::to_vec(&hook_request())
        .map_err(|error| format!("encode the hook frame: {error}"))?;
    hook.push(b'\n');
    both.extend_from_slice(&hook);
    reader
        .get_mut()
        .write_all(&both)
        .map_err(|error| format!("write the reply and hook frame together: {error}"))
}

/// Run the shipped `serve_plugin` over barn's real handshake.
fn stall_side(socket: PathBuf, folder: PathBuf) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;

    runtime.block_on(async move {
        let (reader, _) =
            barn_stall::connect(&socket, "test-token", BTreeMap::new())
                .map_err(|error| error.to_string())?;
        let (stream, pending) = into_parts(reader);
        stream
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let stream = tokio::net::UnixStream::from_std(stream)
            .map_err(|error| error.to_string())?;

        serve_plugin(&folder, stream, pending)
            .await
            .map_err(|error| error.to_string())
    })
}

#[test]
fn shipped_serve_plugin_serves_a_hook_frame_pipelined_with_the_reply()
-> Result<(), String> {
    let folder = PluginFolder::new()?;
    let socket = folder.socket();
    let listener = UnixListener::bind(&socket)
        .map_err(|error| format!("bind a fake barn socket: {error}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("make accept bounded: {error}"))?;

    let (done_tx, done_rx) = mpsc::channel();
    let client_folder = folder.path().to_path_buf();
    let client = std::thread::spawn(move || {
        let result = stall_side(socket, client_folder);
        let _ = done_tx.send(result);
    });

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
    match done_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Err(message)) => {
            let expected = MainError::Serve(ServeError::Closed).to_string();
            if message != expected {
                return Err(format!("unexpected stall result: {message}"));
            }
        }
        Ok(Ok(())) => {
            return Err("the stall side finished without a closed peer".to_owned());
        }
        Err(error) => return Err(format!("the stall side did not finish: {error}")),
    }
    let _ = client.join();

    Ok(())
}
