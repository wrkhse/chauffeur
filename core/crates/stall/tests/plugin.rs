//! Contract tests for the shipped chauffeur-triage plugin.
//!
//! A comment is judged; every other kind is skipped without touching the
//! judge callback. A comment with no judge fails as a script error, which is
//! what makes sourcefed keep the event. All annotations are flat strings
//! within sourcefed P5's key and value bounds.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use barn_luau::api::{Invocation, Outcome};
use barn_luau::{Capabilities, Clock, EngineError, Limits, Sandbox};
use serde_json::{Value, json};

/// sourcefed P5 eventBefore annotation limits, in bytes.
const MAX_KEY_BYTES: usize = 64;
const MAX_VALUE_BYTES: usize = 512;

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

/// A setup failure is never an engine failure, so it cannot pass the judge test.
#[derive(Debug)]
enum HookError {
    Setup(String),
    Engine(EngineError),
}

impl std::fmt::Display for HookError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Setup(reason) => write!(formatter, "setup failed: {reason}"),
            Self::Engine(error) => write!(formatter, "engine failed: {error}"),
        }
    }
}

/// Run one hook with the supplied host capabilities.
fn run_hook(
    folder: &Folder,
    payload: Value,
    capabilities: Capabilities,
) -> Result<Outcome, HookError> {
    let limits = match Limits::new(16 * 1024 * 1024, 500) {
        Ok(limits) => limits,
        Err(error) => {
            return Err(HookError::Setup(format!("invalid limits: {error}")));
        }
    };
    let sandbox =
        match Sandbox::new(folder.path(), limits, capabilities, Arc::new(NoClock)) {
            Ok(sandbox) => sandbox,
            Err(error) => return Err(HookError::Engine(error)),
        };
    let invocation = Invocation {
        hook: "eventBefore".to_owned(),
        payload,
        context: json!({}),
    };

    match sandbox.hook(&invocation, 500) {
        Ok(outcome) => Ok(outcome),
        Err(error) => Err(HookError::Engine(error)),
    }
}

/// No capabilities at all, so any judge call fails.
fn hook(folder: &Folder, payload: Value) -> Result<Outcome, HookError> {
    run_hook(folder, payload, Capabilities::default())
}

/// A judge that answers every comment with a supplied outcome.
fn hook_with_judge(
    folder: &Folder,
    payload: Value,
    outcome: Value,
) -> Result<Outcome, HookError> {
    let expected_input = payload.clone();
    let mut capabilities = Capabilities::default();
    capabilities.insert("judge", move |input: Value| -> Result<Value, String> {
        if input != expected_input {
            return Err(format!(
                "judge received {input}, expected {expected_input}"
            ));
        }

        Ok(json!({ "verdict": { "outcome": outcome } }))
    });

    run_hook(folder, payload, capabilities)
}

/// A judge that returns the supplied judgment value verbatim.
fn hook_with_judgment(
    folder: &Folder,
    payload: Value,
    judgment: Value,
) -> Result<Outcome, HookError> {
    let expected_input = payload.clone();
    let mut capabilities = Capabilities::default();
    capabilities.insert("judge", move |input: Value| -> Result<Value, String> {
        if input != expected_input {
            return Err(format!(
                "judge received {input}, expected {expected_input}"
            ));
        }

        Ok(judgment.clone())
    });

    run_hook(folder, payload, capabilities)
}

/// Line 18 of the shipped plugin is the nil judge call; barn reports it
/// under a string chunk name containing the plugin's absolute path.
fn no_judge_error(folder: &Folder) -> String {
    let plugin = folder.plugin();
    let path = plugin.display();

    format!(
        "runtime error: [string \"{path}\"]:18: attempt to call a nil value\nstack traceback:\n\t[C]: in ?\n\t[string \"{path}\"]:18: in function 'eventBefore'"
    )
}

fn new_folder() -> Result<Folder, String> {
    Folder::new().map_err(|error| format!("create the plugin folder: {error}"))
}

#[test]
fn a_non_comment_event_is_skipped_without_a_judge() -> Result<(), String> {
    let folder = new_folder()?;
    let payload = json!({ "kind": "timer", "body": "tick" });
    let outcome = match hook(&folder, payload) {
        Ok(outcome) => outcome,
        Err(error) => {
            return Err(format!("a non-comment event needs no judge: {error}"));
        }
    };
    let Outcome::Annotate { fields } = outcome else {
        return Err("expected an annotate outcome".to_owned());
    };

    let got = Value::Object(fields);
    let want = json!({ "chauffeurTriaged": "true", "chauffeurOutcome": "skip" });
    if got != want {
        return Err(format!("unexpected skip outcome: {got}"));
    }

    Ok(())
}

#[test]
fn a_comment_without_a_judge_is_a_script_error() -> Result<(), String> {
    // sourcefed keeps an event whose hook fails; the exact script error,
    // including its traceback, is the proof.
    let folder = new_folder()?;
    let expected = no_judge_error(&folder);
    let payload = json!({
        "kind": "issue.comment",
        "author": "alice",
        "body": "ready",
    });

    match hook(&folder, payload) {
        Err(HookError::Engine(EngineError::Script(message))) => {
            // The expected text includes mlua's traceback as barn reports it;
            // an mlua bump must update this exact string.
            if message != expected {
                return Err(format!("expected {expected}, got {message}"));
            }

            Ok(())
        }
        other => Err(format!("expected an exact script error, got {other:?}")),
    }
}

#[test]
fn annotations_are_flat_strings_within_p5_bounds() -> Result<(), String> {
    let folder = new_folder()?;
    let cases = [
        (
            json!({ "kind": "timer", "body": "tick" }),
            json!("allow"),
            json!({ "chauffeurTriaged": "true", "chauffeurOutcome": "skip" }),
        ),
        (
            json!({ "kind": "issue.comment", "author": "alice", "body": "ready" }),
            json!("allow"),
            json!({ "chauffeurTriaged": "true", "chauffeurOutcome": "allow" }),
        ),
        (
            json!({ "kind": "issue.comment", "author": "alice", "body": "ready" }),
            json!(42),
            json!({ "chauffeurTriaged": "true", "chauffeurOutcome": "ask" }),
        ),
    ];

    for (payload, outcome, want) in cases {
        let judged = match hook_with_judge(&folder, payload, outcome) {
            Ok(judged) => judged,
            Err(error) => return Err(format!("hook failed: {error}")),
        };
        let Outcome::Annotate { fields } = judged else {
            return Err("expected an annotate outcome".to_owned());
        };
        let got = Value::Object(fields);
        if got != want {
            return Err(format!("unexpected annotation fields: {got}"));
        }

        let Value::Object(fields) = &got else {
            return Err("expected an annotation object".to_owned());
        };
        for (key, value) in fields {
            if key.len() > MAX_KEY_BYTES {
                return Err(format!(
                    "annotation key exceeds {MAX_KEY_BYTES} bytes: {key}"
                ));
            }
            let Some(text) = value.as_str() else {
                return Err(format!("annotation {key} is not a string: {value}"));
            };
            if text.len() > MAX_VALUE_BYTES {
                return Err(format!(
                    "annotation {key} exceeds {MAX_VALUE_BYTES} bytes"
                ));
            }
        }
    }

    Ok(())
}

#[test]
fn a_denied_comment_is_dropped() -> Result<(), String> {
    let folder = new_folder()?;
    let payload = json!({
        "kind": "issue.comment",
        "author": "alice",
        "body": "ready",
    });

    match hook_with_judge(&folder, payload, json!("deny")) {
        Ok(Outcome::Drop) => Ok(()),
        other => Err(format!("expected a drop outcome, got {other:?}")),
    }
}

#[test]
fn a_malformed_judgment_is_annotated_as_ask() -> Result<(), String> {
    let folder = new_folder()?;
    let want = json!({ "chauffeurTriaged": "true", "chauffeurOutcome": "ask" });

    for judgment in [json!(null), json!(7)] {
        let payload =
            json!({ "kind": "issue.comment", "author": "alice", "body": "ready" });
        let outcome = match hook_with_judgment(&folder, payload, judgment) {
            Ok(outcome) => outcome,
            Err(error) => return Err(format!("hook failed: {error}")),
        };
        let Outcome::Annotate { fields } = outcome else {
            return Err("expected an annotate outcome".to_owned());
        };
        let got = Value::Object(fields);
        if got != want {
            return Err(format!("unexpected annotation fields: {got}"));
        }
    }

    Ok(())
}
