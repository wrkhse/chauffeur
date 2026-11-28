//! Contract tests for the shipped chauffeur-triage plugin without a judge.
//!
//! A non-comment event must be annotated as skipped without touching
//! `ctx.judge`; a comment without that capability must fail as a script
//! error, which is what makes sourcefed keep the event.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "the test harness must name the exact setup step it failed"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use barn_luau::api::{Invocation, Outcome};
use barn_luau::{Capabilities, Clock, EngineError, Limits, Sandbox};
use serde_json::{Value, json};

/// The plugin under test, read from the repository at compile time.
const PLUGIN: &str =
    include_str!("../../../../plugins/chauffeur-triage/plugin.luau");

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "chauffeur-triage-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir_all(&root).expect("create the plugin folder");
        std::fs::write(root.join("plugin.luau"), PLUGIN).expect("write the plugin");

        Self(root)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

struct NoClock;

impl Clock for NoClock {
    fn micros(&self) -> u128 {
        0
    }
}

/// Run one hook with no capabilities at all, so any judge call fails.
fn hook(payload: Value) -> Result<Outcome, EngineError> {
    let folder = Folder::new();
    let limits = Limits::new(16 * 1024 * 1024, 500).expect("limits");
    let sandbox = Sandbox::new(
        folder.path(),
        limits,
        Capabilities::default(),
        Arc::new(NoClock),
    )
    .expect("sandbox");
    let invocation = Invocation {
        hook: "eventBefore".to_owned(),
        payload,
        context: json!({}),
    };

    sandbox.hook(&invocation, 500)
}

#[test]
fn a_non_comment_event_is_skipped_without_a_judge() {
    let outcome = hook(json!({ "kind": "timer", "body": "tick" }))
        .expect("a non-comment event needs no judge");
    let Outcome::Annotate { fields } = outcome else {
        panic!("expected an annotate outcome");
    };

    assert_eq!(
        Value::Object(fields),
        json!({ "chauffeurTriaged": true, "chauffeurOutcome": "skip" }),
    );
}

#[test]
fn a_comment_without_a_judge_is_a_script_error() {
    // sourcefed keeps an event whose hook fails, so the error is the proof
    // that a comment is never silently skipped.
    let payload = json!({
        "kind": "issue.comment",
        "author": "alice",
        "body": "ready",
    });

    assert!(matches!(hook(payload), Err(EngineError::Script(_))));
}
