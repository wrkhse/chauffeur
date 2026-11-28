//! A real handshake and framed hook request through the stall binary.
//!
//! The harness drives a real subprocess and socket. A failed setup step
//! cannot continue, so it uses expect/panic to name the failing step.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "the test harness must name the exact setup step it failed"
)]
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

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

static NEXT: AtomicU64 = AtomicU64::new(0);

struct PluginFolder(PathBuf);

impl PluginFolder {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "chauffeur-framed-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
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

fn read_line(reader: &mut BufReader<UnixStream>, stderr: &Path) -> String {
    let mut line = String::new();

    if let Err(error) = reader.read_line(&mut line) {
        let diagnostic = std::fs::read_to_string(stderr).unwrap_or_default();
        panic!("read a framed line: {error}; child stderr: {diagnostic}");
    }

    line
}

fn write_line(writer: &mut UnixStream, value: &Value) {
    let mut line = serde_json::to_vec(value).expect("encode a framed line");
    line.push(b'\n');
    writer.write_all(&line).expect("write a framed line");
}

/// Find the binary from any target layout, including nextest's build dirs.
fn binary_path() -> PathBuf {
    let test_binary = std::env::current_exe().expect("the current test executable");

    for directory in test_binary.ancestors().skip(1) {
        let candidate = directory.join("chauffeur-stall");
        if candidate.is_file() {
            return candidate;
        }
    }

    panic!("could not find the chauffeur-stall binary");
}
/// Spawn the stall from the binary beside the test's target tree.
fn spawn_stall(folder: &PluginFolder) -> (Stall, PathBuf) {
    let stderr = folder.path().join("child.stderr");
    let binary = binary_path();
    let child = Command::new(binary)
        .arg(folder.path())
        .env("BARN_SOCKET", folder.socket())
        .env("BARN_TOKEN", "test-token")
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            std::fs::File::create(&stderr).expect("create the child stderr file"),
        ))
        .spawn()
        .expect("spawn the stall binary");

    (Stall(child), stderr)
}

#[test]
fn handshake_and_framed_hook_through_the_binary() {
    let folder = PluginFolder::new();
    let socket = folder.socket();
    let listener = UnixListener::bind(&socket).expect("bind a fake barn socket");
    listener.set_nonblocking(true).expect("make accept bounded");

    let (_stall, stderr) = spawn_stall(&folder);

    let stream = accept_with_deadline(&listener);
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("bound each read");
    stream
        .set_write_timeout(Some(Duration::from_secs(30)))
        .expect("bound each write");
    let mut reader = BufReader::new(stream);

    let start: Value = serde_json::from_str(&read_line(&mut reader, &stderr))
        .expect("parse stall.start");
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

    write_line(
        reader.get_mut(),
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

    let reply: Value = serde_json::from_str(&read_line(&mut reader, &stderr))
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
}
