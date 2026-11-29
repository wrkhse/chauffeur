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
        #[expect(
            clippy::expect_used,
            reason = "the harness must name the exact step it failed"
        )]
        std::fs::create_dir_all(&root).expect("create plugin folder");
        #[expect(
            clippy::expect_used,
            reason = "the harness must name the exact step it failed"
        )]
        std::fs::write(root.join("plugin.luau"), PLUGIN).expect("write plugin");
        #[expect(
            clippy::expect_used,
            reason = "the harness must name the exact step it failed"
        )]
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
            Err(error) => {
                #[expect(
                    clippy::panic,
                    reason = "the harness must name the exact step it failed"
                )]
                panic!("accept failed: {error}")
            }
        }
    }
}

fn read_line(reader: &mut BufReader<UnixStream>) -> String {
    let mut line = String::new();

    if let Err(error) = reader.read_line(&mut line) {
        #[expect(
            clippy::panic,
            reason = "the harness must name the exact step it failed"
        )]
        panic!("read a framed line: {error}");
    }

    line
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
fn shipped_serve_plugin_serves_a_hook_frame_pipelined_with_the_reply() {
    let folder = PluginFolder::new();
    let socket = folder.socket();
    #[expect(
        clippy::expect_used,
        reason = "the harness must name the exact step it failed"
    )]
    let listener = UnixListener::bind(&socket).expect("bind a fake barn socket");
    #[expect(
        clippy::expect_used,
        reason = "the harness must name the exact step it failed"
    )]
    listener.set_nonblocking(true).expect("make accept bounded");

    let (done_tx, done_rx) = mpsc::channel();
    let client_folder = folder.path().to_path_buf();
    let client = std::thread::spawn(move || {
        let result = stall_side(socket, client_folder);
        let _ = done_tx.send(result);
    });

    let stream = accept_with_deadline(&listener);
    #[expect(
        clippy::expect_used,
        reason = "the harness must name the exact step it failed"
    )]
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("bound each read");
    #[expect(
        clippy::expect_used,
        reason = "the harness must name the exact step it failed"
    )]
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .expect("bound each write");
    let mut reader = BufReader::new(stream);

    #[expect(
        clippy::expect_used,
        reason = "the harness must name the exact step it failed"
    )]
    let start: Value =
        serde_json::from_str(&read_line(&mut reader)).expect("parse stall.start");
    assert_eq!(start.get("jsonrpc"), Some(&json!("2.0")));
    assert_eq!(start.get("method"), Some(&json!("stall.start")));
    assert_eq!(start.get("id"), Some(&json!(1)));
    #[expect(
        clippy::expect_used,
        reason = "the harness must name the exact step it failed"
    )]
    let params = start.get("params").expect("handshake params");
    assert_eq!(params.get("protocol"), Some(&json!(1)));
    assert_eq!(params.get("token"), Some(&json!("test-token")));

    #[expect(
        clippy::expect_used,
        reason = "the harness must name the exact step it failed"
    )]
    let state = folder.path().to_str().expect("a UTF-8 plugin path");
    let reply = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": { "state": state },
    });

    // One write: the handshake reply and the first hook frame. A reader that
    // keeps only its reply drops the frame; barn's into_parts hands the
    // buffered remainder to serve.
    #[expect(
        clippy::expect_used,
        reason = "the harness must name the exact step it failed"
    )]
    let mut both = serde_json::to_vec(&reply).expect("encode the handshake reply");
    both.push(b'\n');
    #[expect(
        clippy::expect_used,
        reason = "the harness must name the exact step it failed"
    )]
    let mut hook =
        serde_json::to_vec(&hook_request()).expect("encode the hook frame");
    hook.push(b'\n');
    both.extend_from_slice(&hook);
    #[expect(
        clippy::expect_used,
        reason = "the harness must name the exact step it failed"
    )]
    reader
        .get_mut()
        .write_all(&both)
        .expect("write the reply and hook frame together");

    let mut verdict = String::new();
    if let Err(error) = reader.read_line(&mut verdict) {
        #[expect(
            clippy::panic,
            reason = "the harness must name the exact step it failed"
        )]
        panic!("read the hook reply: {error}");
    }
    assert_eq!(
        verdict,
        "{\"type\":\"hook\",\"id\":1,\"outcome\":{\"annotate\":{\"fields\":{\"chauffeurOutcome\":\"allow\",\"chauffeurTriaged\":true}}}}\n",
    );

    drop(reader);
    match done_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Err(message)) => {
            assert_eq!(message, MainError::Serve(ServeError::Closed).to_string());
        }
        Ok(Ok(())) => {
            #[expect(
                clippy::panic,
                reason = "the harness must name the exact step it failed"
            )]
            panic!("the stall side finished without a closed peer")
        }
        Err(error) => {
            #[expect(
                clippy::panic,
                reason = "the harness must name the exact step it failed"
            )]
            panic!("the stall side did not finish: {error}")
        }
    }
    let _ = client.join();
}
