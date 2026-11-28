//! The shipped stall wiring driven through barn's real handshake and serve.
//!
//! The fake host waits for the handshake to be consumed before sending the
//! hook frame. The pipelined case is covered by barn's own fix to its
//! handshake reader, not by a second transport in Chauffeur.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "the test harness must name the exact setup step it failed"
)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use barn_luau_stall::serve::ServeError;
use chauffeur_stall::{MainError, serve_plugin};
use serde_json::{Value, json};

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
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "chauffeur-framed-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir_all(&root).expect("create plugin folder");
        std::fs::write(root.join("plugin.luau"), PLUGIN).expect("write plugin");
        std::fs::write(
            root.join("manifest.json"),
            r#"{"name":"chauffeur-triage-framed","needs":[],"tools":[]}"#,
        )
        .expect("write manifest");

        Self(root)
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
fn accept_with_deadline(listener: &UnixListener) -> UnixStream {
    let started = Instant::now();

    loop {
        match listener.accept() {
            Ok((stream, _)) => return stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    started.elapsed() <= Duration::from_secs(10),
                    "the stall did not connect"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("accept failed: {error}"),
        }
    }
}

fn read_line(reader: &mut BufReader<UnixStream>) -> String {
    let mut line = String::new();

    if let Err(error) = reader.read_line(&mut line) {
        panic!("read a framed line: {error}");
    }

    line
}

fn write_line(writer: &mut UnixStream, value: &Value) {
    let mut line = serde_json::to_vec(value).expect("encode a framed line");
    line.push(b'\n');
    writer.write_all(&line).expect("write a framed line");
}

/// One real `issue.comment` hook frame, in barn's wire shape.
fn write_hook_request(writer: &mut UnixStream) {
    write_line(
        writer,
        &json!({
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
        }),
    );
}

/// Run the shipped `serve_plugin` over barn's real handshake.
fn stall_side(
    socket: PathBuf,
    folder: PathBuf,
    ready: mpsc::Sender<()>,
) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;

    runtime.block_on(async move {
        let (reader, _) =
            barn_stall::connect(&socket, "test-token", BTreeMap::new())
                .map_err(|error| error.to_string())?;
        let stream = reader.into_inner();
        stream
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let stream = tokio::net::UnixStream::from_std(stream)
            .map_err(|error| error.to_string())?;

        let _ = ready.send(());
        serve_plugin(&folder, stream)
            .await
            .map_err(|error| error.to_string())
    })
}

#[test]
fn shipped_serve_plugin_answers_a_framed_hook() {
    let folder = PluginFolder::new();
    let socket = folder.socket();
    let listener = UnixListener::bind(&socket).expect("bind a fake barn socket");
    listener.set_nonblocking(true).expect("make accept bounded");

    let (done_tx, done_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    let client_folder = folder.path().to_path_buf();
    let client = std::thread::spawn(move || {
        let result = stall_side(socket, client_folder, ready_tx);
        let _ = done_tx.send(result);
    });

    let stream = accept_with_deadline(&listener);
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("bound each read");
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .expect("bound each write");
    let mut reader = BufReader::new(stream);

    let start: Value =
        serde_json::from_str(&read_line(&mut reader)).expect("parse stall.start");
    assert_eq!(start.get("jsonrpc"), Some(&json!("2.0")));
    assert_eq!(start.get("method"), Some(&json!("stall.start")));
    assert_eq!(start.get("id"), Some(&json!(1)));
    let params = start.get("params").expect("handshake params");
    assert_eq!(params.get("protocol"), Some(&json!(1)));
    assert_eq!(params.get("token"), Some(&json!("test-token")));

    let state = folder.path().to_str().expect("a UTF-8 plugin path");
    write_line(
        reader.get_mut(),
        &json!({ "jsonrpc": "2.0", "id": 1, "result": { "state": state } }),
    );
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the stall consumed the handshake reply");
    write_hook_request(reader.get_mut());

    let reply: Value =
        serde_json::from_str(&read_line(&mut reader)).expect("parse the hook reply");
    assert_eq!(
        reply,
        json!({
            "type": "hook",
            "id": 1,
            "outcome": {
                "annotate": {
                    "fields": {
                        "chauffeurTriaged": true,
                        "chauffeurOutcome": "allow",
                    },
                },
            },
        }),
    );

    drop(reader);
    match done_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Err(message)) => {
            assert_eq!(message, MainError::Serve(ServeError::Closed).to_string());
        }
        Ok(Ok(())) => panic!("the stall side finished without a closed peer"),
        Err(error) => panic!("the stall side did not finish: {error}"),
    }
    let _ = client.join();
}
