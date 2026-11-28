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
/// sourcefed's eventBefore call has no session, so every judgment uses the
/// literal `sourcefed` session. A caller-supplied `session_id` is ignored:
/// accepting it would let a crafted event select another session.
///
/// # Errors
///
/// Returns a named reason when the event's evidence exceeds the request
/// limit or the request cannot be serialized.
pub fn event_request_json(event: &Value) -> Result<String, String> {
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
        "session": "sourcefed",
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

    use barn_luau::api::{Invocation, Outcome};
    use barn_luau::{Capabilities, Clock, EngineError, Limits, Sandbox};
    use chauffeur_judgment::{MAX_TEXT_BYTES, Request};
    use serde_json::{Value, json};

    use super::{event_request_json, register_judge};

    const PLUGIN: &str = r#"
    return {
      name = 'judge-test',
      tools = {},
      eventBefore = function(event, ctx)
        local judgment = ctx.judge(event)
        local outcome = "ask"
        if type(judgment.verdict) == "table" and judgment.verdict.outcome then
          outcome = judgment.verdict.outcome
        end
        if outcome == "deny" then return ctx.drop() end
        return ctx.annotate({
          chauffeurTriaged = true,
          chauffeurOutcome = outcome,
        })
      end,
    }
    "#;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir()
                .join(format!("chauffeur-stall-{}-{id}", process::id()));
            fs::create_dir_all(&path).expect("create plugin folder");
            fs::write(path.join("plugin.luau"), PLUGIN).expect("write plugin");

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

    #[derive(Debug)]
    struct TestClock;

    impl Clock for TestClock {
        fn micros(&self) -> u128 {
            0
        }
    }

    fn event(author: Option<&str>, body: Option<&str>) -> Value {
        let mut value = json!({ "kind": "issue_comment" });

        if let Some(author) = author {
            value["author"] = json!(author);
        }
        if let Some(body) = body {
            value["body"] = json!(body);
        }

        value
    }

    fn hook(payload: Value) -> Result<Outcome, EngineError> {
        let fixture = Fixture::new();
        let limits = Limits::new(16 * 1024 * 1024, 500).expect("limits");
        let mut capabilities = Capabilities::default();
        register_judge(&mut capabilities);

        let sandbox =
            Sandbox::new(fixture.path(), limits, capabilities, Arc::new(TestClock))
                .expect("sandbox");
        let invocation = Invocation {
            hook: "eventBefore".to_owned(),
            payload,
            context: json!({}),
        };

        sandbox.hook(&invocation, 500)
    }

    fn annotated(payload: Value) -> Value {
        let outcome = hook(payload).expect("hook outcome");
        let Outcome::Annotate { fields } = outcome else {
            panic!("expected annotate");
        };

        Value::Object(fields)
    }

    #[test]
    fn converts_an_event_to_a_bounded_request() {
        let mut event = event(Some("dependabot[bot]"), Some("bump"));
        event["session_id"] = json!("other");

        let json = event_request_json(&event).expect("request JSON");
        let request = Request::parse(&json).expect("parse request");

        assert_eq!(request.hook(), "sourcefed.event");
        assert_eq!(request.session(), "sourcefed");
        assert_eq!(request.field("author"), Some(&json!("dependabot[bot]")));
        assert_eq!(request.field("body"), Some(&json!("bump")));
        assert_eq!(request.field("kind"), Some(&json!("issue_comment")));
        assert_eq!(request.evidence().get("event"), Some(&event.to_string()),);
    }

    #[test]
    fn accepts_the_exact_evidence_limit() {
        let base = json!({ "body": "" }).to_string().len();
        let exact = json!({ "body": "x".repeat(MAX_TEXT_BYTES - base) });
        let over = json!({ "body": "x".repeat(MAX_TEXT_BYTES - base + 1) });

        assert_eq!(exact.to_string().len(), MAX_TEXT_BYTES);
        assert!(event_request_json(&exact).is_ok());
        assert_eq!(
            event_request_json(&over),
            Err(format!("event evidence exceeds {MAX_TEXT_BYTES} bytes")),
        );
    }

    #[test]
    fn judges_an_event_at_the_exact_evidence_limit() {
        let base = json!({ "body": "" }).to_string().len();
        let payload = json!({ "body": "x".repeat(MAX_TEXT_BYTES - base) });

        assert_eq!(payload.to_string().len(), MAX_TEXT_BYTES);
        assert_eq!(
            annotated(payload),
            json!({
                "chauffeurTriaged": true,
                "chauffeurOutcome": "ask",
            }),
        );
    }

    #[test]
    fn drops_a_known_bot_event() {
        let payload = event(Some("dependabot[bot]"), Some("bump"));

        assert!(matches!(hook(payload), Ok(Outcome::Drop)));
    }

    #[test]
    fn annotates_a_person_event() {
        let payload = event(Some("alice"), Some("ready"));

        assert_eq!(
            annotated(payload),
            json!({
                "chauffeurTriaged": true,
                "chauffeurOutcome": "allow",
            }),
        );
    }

    #[test]
    fn annotates_an_ambiguous_author_for_review() {
        let missing = event(None, Some("ready"));
        let non_string = json!({ "author": 7, "body": "ready" });

        for payload in [missing, non_string] {
            assert_eq!(annotated(payload)["chauffeurOutcome"], json!("ask"),);
        }
    }

    #[test]
    fn annotates_a_missing_body_for_review() {
        let payload = event(Some("alice"), None);

        assert_eq!(annotated(payload)["chauffeurOutcome"], json!("ask"));
    }

    #[test]
    fn refuses_an_oversize_event_with_a_named_error() {
        let payload = json!({ "body": "x".repeat(MAX_TEXT_BYTES) });

        let Err(EngineError::Capability { name, reason }) = hook(payload) else {
            panic!("expected a capability error");
        };
        assert_eq!(name, "judge");
        assert_eq!(
            reason,
            format!("event evidence exceeds {MAX_TEXT_BYTES} bytes")
        );
    }
}
