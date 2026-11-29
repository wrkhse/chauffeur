//! Contract tests for the shipped chauffeur-triage plugin without a judge.
//!
//! A non-comment event must be annotated as skipped without touching the
//! judge callback; a comment without that capability must fail as a script
//! error, which is what makes sourcefed keep the event.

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
    fn new() -> Result<Self, String> {
        let root = std::env::temp_dir().join(format!(
            "chauffeur-triage-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir_all(&root)
            .map_err(|error| format!("create the plugin folder: {error}"))?;
        std::fs::write(root.join("plugin.luau"), PLUGIN)
            .map_err(|error| format!("write the plugin: {error}"))?;

        Ok(Self(root))
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn plugin(&self) -> PathBuf {
        self.0.join("plugin.luau")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug)]
struct NoClock;

impl Clock for NoClock {
    fn micros(&self) -> u128 {
        0
    }
}

/// Run one hook with no capabilities at all, so any judge call fails.
/// Setup failures are named panics, never EngineError::Script.
fn hook(folder: &Folder, payload: Value) -> Result<Outcome, EngineError> {
    let limits = Limits::new(16 * 1024 * 1024, 500).expect("valid limits");
    let sandbox = Sandbox::new(
        folder.path(),
        limits,
        Capabilities::default(),
        Arc::new(NoClock),
    )?;
    let invocation = Invocation {
        hook: "eventBefore".to_owned(),
        payload,
        context: json!({}),
    };

    sandbox.hook(&invocation, 500)
}

/// Line 18 of the shipped plugin is the nil judge call; barn loads the
/// plugin under its absolute path as the Luau chunk name.
fn no_judge_error(folder: &Folder) -> String {
    let plugin = folder.plugin();
    let path = plugin.display();

    format!("runtime error: {path}:18: attempt to call a nil value")
}

#[test]
fn a_non_comment_event_is_skipped_without_a_judge() -> Result<(), String> {
    let folder = Folder::new().expect("create the plugin folder");
    let outcome = hook(&folder, json!({ "kind": "timer", "body": "tick" }))
        .map_err(|error| format!("a non-comment event needs no judge: {error}"))?;
    let Outcome::Annotate { fields } = outcome else {
        return Err("expected an annotate outcome".to_owned());
    };

    let got = Value::Object(fields);
    let want = json!({ "chauffeurTriaged": true, "chauffeurOutcome": "skip" });
    if got != want {
        return Err(format!("unexpected skip outcome: {got}"));
    }

    Ok(())
}

#[test]
fn a_comment_without_a_judge_is_a_script_error() -> Result<(), String> {
    // sourcefed keeps an event whose hook fails, so the exact error is the
    // proof that a comment is never silently skipped.
    let folder = Folder::new().expect("create the plugin folder");
    let expected = no_judge_error(&folder);
    let payload = json!({
        "kind": "issue.comment",
        "author": "alice",
        "body": "ready",
    });

    match hook(&folder, payload) {
        Err(EngineError::Script(message)) if message == expected => Ok(()),
        other => Err(format!("expected {expected}, got {other:?}")),
    }
}
