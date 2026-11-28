//! The Chauffeur-owned judge capability for a barn Luau stall.

use barn_luau::Capabilities;
use chauffeur_judgment::{Engine, MAX_TEXT_BYTES, Request, RuleSet};
use serde_json::{Value, json};

/// The name the plugin calls as `ctx.judge(event)`.
pub const JUDGE: &str = "judge";

/// Register the in-process judgment callback on a stall's capabilities.
pub fn register_judge(capabilities: &mut Capabilities) {
    capabilities.insert(JUDGE, |event: Value| {
        let json = event_request_json(&event)?;
        let request = Request::parse(&json).map_err(|error| error.to_string())?;
        let judgment = Engine::new(RuleSet::builtin()).judge(&request);
        serde_json::to_value(judgment).map_err(|error| error.to_string())
    });
}

/// Convert one hook event into the bounded request the contract accepts.
///
/// # Errors
///
/// Returns a named reason when the event's evidence exceeds the request
/// limit or the request cannot be serialized.
pub fn event_request_json(event: &Value) -> Result<String, String> {
    let session = event
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("sourcefed");
    let subject = json!({
        "author": event.get("author").cloned().unwrap_or(Value::Null),
        "body": event.get("body").cloned().unwrap_or(Value::Null),
        "kind": event.get("kind").cloned().unwrap_or(Value::Null),
    });
    let evidence = event.to_string();

    if evidence.len() > MAX_TEXT_BYTES {
        return Err(format!("event evidence exceeds {MAX_TEXT_BYTES} bytes"));
    }

    let request = json!({
        "session": session,
        "hook": "sourcefed.event",
        "subject": subject,
        "evidence": { "event": evidence },
    });

    serde_json::to_string(&request).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use barn_luau::Capabilities;
    use barn_luau::api::{Invocation, Outcome};
    use barn_luau::{Clock, Limits, Sandbox};
    use chauffeur_judgment::{MAX_TEXT_BYTES, Request};
    use serde_json::json;

    use super::{JUDGE, event_request_json, register_judge};

    const PLUGIN: &str = r#"
    return {
      name = 'judge-test',
      tools = {},
      eventBefore = function(event, ctx)
        local judgment = ctx.judge(event)
        local outcome = judgment.verdict and judgment.verdict.outcome
        if outcome == "deny" then return ctx.drop() end
        return ctx.annotate({ chauffeurOutcome = outcome })
      end,
    }
    "#;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(plugin: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "chauffeur-stall-{}-{id}",
                process::id(),
            ));
            fs::create_dir_all(&path).expect("create plugin folder");
            fs::write(path.join("plugin.luau"), plugin).expect("write plugin");

            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if !std::thread::panicking() {
                fs::remove_dir_all(&self.0).expect("remove plugin folder");
            }
        }
    }

    struct TestClock;

    impl Clock for TestClock {
        fn micros(&self) -> u128 {
            0
        }
    }

    #[test]
    fn converts_an_event_to_a_bounded_request() {
        let event = json!({
            "author": "dependabot[bot]",
            "body": "bump",
            "kind": "issue_comment",
            "session_id": "s1",
        });

        let json = event_request_json(&event).expect("request JSON");
        let request = Request::parse(&json).expect("parse request");

        assert_eq!(request.hook(), "sourcefed.event");
        assert_eq!(request.session(), "s1");
        assert_eq!(request.field("author"), Some(&json!("dependabot[bot]")));
        assert_eq!(request.field("body"), Some(&json!("bump")));
        assert!(request.evidence().contains_key("event"));
    }

    #[test]
    fn refuses_an_oversize_event() {
        let event = json!({ "body": "x".repeat(MAX_TEXT_BYTES) });

        assert_eq!(
            event_request_json(&event),
            Err(format!("event evidence exceeds {MAX_TEXT_BYTES} bytes")),
        );
    }

    #[test]
    fn judge_capability_drops_a_known_bot_event() {
        let fixture = Fixture::new(PLUGIN);
        let limits = Limits::new(16 * 1024 * 1024, 500).expect("limits");
        let mut capabilities = Capabilities::default();
        register_judge(&mut capabilities);

        let sandbox = Sandbox::new(
            fixture.path(),
            limits,
            capabilities,
            Arc::new(TestClock),
        )
        .expect("sandbox");
        let invocation = Invocation {
            hook: "eventBefore".to_owned(),
            payload: json!({
                "author": "dependabot[bot]",
                "body": "bump",
                "session_id": "s1",
            }),
            context: json!({}),
        };

        assert_eq!(JUDGE, "judge");
        assert!(matches!(
            sandbox.hook(&invocation, 500).expect("hook outcome"),
            Outcome::Drop
        ));
    }
}
