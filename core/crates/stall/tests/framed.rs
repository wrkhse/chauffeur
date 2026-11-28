//! A real handshake and framed hook request over a fake barn socket.
//!
//! The stall side uses barn's own handshake and serve loop with Chauffeur's
//! judge capability; no helper process or compile-time binary path is needed.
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

use barn_luau::{Capabilities, Limits, Sandbox};
use barn_luau_stall::bridge::real_clock;
use barn_luau_stall::capabilities_for;
use barn_luau_stall::control::ControlBridge;
use barn_luau_stall::serve::serve;
use chauffeur_stall::register_judge;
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

/// The stall-side error, when the worker already reported one.
fn stall_cause(done: &mpsc::Receiver<Result<(), String>>) -> String {
    match done.try_recv() {
        Ok(Err(message)) => format!("stall side: {message}"),
        _ => String::new(),
    }
}

fn read_line(
    reader: &mut BufReader<UnixStream>,
    done: &mpsc::Receiver<Result<(), String>>,
) -> String {
    let mut line = String::new();

    match reader.read_line(&mut line) {
        Ok(0) => panic!("the stall closed the connection; {}", stall_cause(done)),
        Err(error) => panic!("read a framed line: {error}; {}", stall_cause(done)),
        Ok(_) => line,
    }
}

fn write_line(writer: &mut UnixStream, value: &Value) {
    let mut line = serde_json::to_vec(value).expect("encode a framed line");
    line.push(b'\n');
    writer.write_all(&line).expect("write a framed line");
}

/// Run the stall side: barn's handshake, then its serve loop with judge.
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

        let limits =
            Limits::new(16 * 1024 * 1024, 500).map_err(|error| error.to_string())?;
        let probe =
            Sandbox::new(&folder, limits, Capabilities::default(), real_clock())
                .map_err(|error| error.to_string())?;
        let manifest = probe.manifest().map_err(|error| error.to_string())?;
        let needs = manifest
            .get("needs")
            .ok_or_else(|| "manifest has no needs array".to_owned())?;
        let (bridge, control_rx) = ControlBridge::new();
        let mut capabilities =
            capabilities_for(needs, bridge).map_err(|error| error.to_string())?;
        register_judge(&mut capabilities);
        let sandbox = Sandbox::new(&folder, limits, capabilities, real_clock())
            .map_err(|error| error.to_string())?;

        let _ = ready.send(());
        let _ = serve(stream, sandbox, control_rx).await;

        Ok(())
    })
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

/// Answer `stall.start`, then wait until the stall consumed that reply.
///
/// The handshake reads through a `BufReader`; writing the hook frame before
/// it is consumed can buffer the frame into that reader, and `into_inner()`
/// would drop it before `serve` sees it.
fn answer_handshake(
    writer: &mut UnixStream,
    state: &str,
    ready: &mpsc::Receiver<()>,
    done: &mpsc::Receiver<Result<(), String>>,
) {
    write_line(
        writer,
        &json!({ "jsonrpc": "2.0", "id": 1, "result": { "state": state } }),
    );

    assert!(
        ready.recv_timeout(Duration::from_secs(10)).is_ok(),
        "the stall side did not finish the handshake; {}",
        stall_cause(done),
    );
}

#[test]
fn handshake_and_framed_hook_through_the_stall() {
    let folder = PluginFolder::new();
    let socket = folder.socket();
    let listener = UnixListener::bind(&socket).expect("bind a fake barn socket");
    listener.set_nonblocking(true).expect("make accept bounded");

    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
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

    let start: Value = serde_json::from_str(&read_line(&mut reader, &done_rx))
        .expect("parse stall.start");
    assert_eq!(start.get("jsonrpc"), Some(&json!("2.0")));
    assert_eq!(start.get("method"), Some(&json!("stall.start")));
    assert_eq!(start.get("id"), Some(&json!(1)));
    let params = start.get("params").expect("handshake params");
    assert_eq!(params.get("protocol"), Some(&json!(1)));
    assert_eq!(params.get("token"), Some(&json!("test-token")));

    let state = folder.path().to_str().expect("a UTF-8 plugin path");
    answer_handshake(reader.get_mut(), state, &ready_rx, &done_rx);

    write_hook_request(reader.get_mut());

    let reply: Value = serde_json::from_str(&read_line(&mut reader, &done_rx))
        .expect("parse the hook reply");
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
        Ok(Ok(())) => {}
        Ok(Err(message)) => panic!("stall side failed: {message}"),
        Err(error) => panic!("the stall side did not finish: {error}"),
    }
    let _ = client.join();
}
