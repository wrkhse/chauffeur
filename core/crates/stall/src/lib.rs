//! The Chauffeur-owned judge capability for a barn Luau stall.

use std::fmt::{self, Formatter};
use std::io;
use std::path::{Path, PathBuf};

use barn_luau::{Capabilities, EngineError, Limits, Sandbox};
use barn_luau_stall::bridge::real_clock;
use barn_luau_stall::capabilities_for;
use barn_luau_stall::control::ControlBridge;
use barn_luau_stall::serve::{ServeError, serve_with_pending, trace};
use barn_stall::client::ClientError;
use chauffeur_judgment::{Engine, MAX_TEXT_BYTES, Request, RuleSet};
use serde_json::{Value, json};

/// The name the plugin calls as `ctx.judge(event)`.
pub const JUDGE: &str = "judge";

/// The memory budget of the serving sandbox.
pub const MEMORY_BYTES: usize = 16 * 1024 * 1024;

/// The call deadline, matching barn's drain budget.
pub const CALL_DEADLINE_MS: u64 = barn_stall::DRAIN_DEADLINE_MS;

/// Why the stall could not start or finish serving.
#[derive(Debug)]
pub enum MainError {
    /// No plugin folder was supplied.
    MissingFolder,
    /// The plugin folder was not an absolute path.
    RelativeFolder(PathBuf),
    /// The stall could not authenticate to barn.
    Client(ClientError),
    /// The socket could not be handed to the async runtime.
    Socket(io::Error),
    /// The engine limits were invalid.
    Limits(EngineError),
    /// The plugin manifest could not be read or was malformed.
    Manifest(EngineError),
    /// The plugin could not be loaded into a sandbox.
    Sandbox(EngineError),
    /// The frame exchange failed.
    Serve(ServeError),
}

impl fmt::Display for MainError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingFolder => {
                formatter.write_str("no plugin folder was supplied")
            }
            Self::RelativeFolder(folder) => {
                write!(
                    formatter,
                    "plugin folder is not absolute: {}",
                    folder.display()
                )
            }
            Self::Client(error) => write!(formatter, "stall start failed: {error}"),
            Self::Socket(error) => {
                write!(formatter, "preparing the socket failed: {error}")
            }
            Self::Limits(error) => {
                write!(formatter, "invalid engine limits: {error}")
            }
            Self::Manifest(error) => {
                write!(formatter, "reading the plugin manifest failed: {error}")
            }
            Self::Sandbox(error) => {
                write!(formatter, "loading the plugin failed: {error}")
            }
            Self::Serve(error) => {
                write!(formatter, "serving frames failed: {error}")
            }
        }
    }
}

impl std::error::Error for MainError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Client(error) => Some(error),
            Self::Socket(error) => Some(error),
            Self::Limits(error) | Self::Manifest(error) | Self::Sandbox(error) => {
                Some(error)
            }
            Self::Serve(error) => Some(error),
            Self::MissingFolder | Self::RelativeFolder(_) => None,
        }
    }
}

/// The needs array of a manifest, or a named error when it is absent or malformed.
fn manifest_needs(manifest: &Value) -> Result<&Value, MainError> {
    let needs = manifest.get("needs").ok_or_else(|| {
        MainError::Manifest(EngineError::InvalidResult(
            "manifest has no needs array".to_owned(),
        ))
    })?;
    if !needs.is_array() {
        return Err(MainError::Manifest(EngineError::InvalidResult(
            "manifest needs is not an array".to_owned(),
        )));
    }

    Ok(needs)
}

/// Keep only barn's manifest failure reason when mapping the helper error.
fn manifest_error(error: barn_luau_stall::MainError) -> MainError {
    match error {
        barn_luau_stall::MainError::Manifest(cause) => MainError::Manifest(cause),
        other => MainError::Manifest(EngineError::InvalidResult(other.to_string())),
    }
}

/// Load the plugin and serve one authenticated stall connection.
///
/// `pending` is what barn's handshake reader buffered past the `stall.start`
/// reply; it is served ahead of any later socket bytes. This is the shipped
/// wiring the framed test drives, so a dropped `judge`
/// registration or a changed capability set fails that proof.
///
/// # Errors
///
/// Returns a named startup or serving failure.
pub async fn serve_plugin(
    folder: &Path,
    stream: tokio::net::UnixStream,
    pending: Vec<u8>,
) -> Result<(), MainError> {
    let limits =
        Limits::new(MEMORY_BYTES, CALL_DEADLINE_MS).map_err(MainError::Limits)?;
    let (control, control_rx) = ControlBridge::new();

    // A first sandbox reads the manifest; the serving sandbox gets the
    // capabilities the plugin declared, plus Chauffeur's judge callback.
    let probe = Sandbox::new(folder, limits, Capabilities::default(), real_clock())
        .map_err(MainError::Sandbox)?;
    let manifest = probe.manifest().map_err(MainError::Manifest)?;
    let needs = manifest_needs(&manifest)?;
    let mut capabilities =
        capabilities_for(needs, control).map_err(manifest_error)?;
    register_judge(&mut capabilities);
    let sandbox = Sandbox::new(folder, limits, capabilities, real_clock())
        .map_err(MainError::Sandbox)?;

    trace(|| "chauffeur stall ready".to_owned());

    serve_with_pending(stream, pending, sandbox, control_rx)
        .await
        .map_err(MainError::Serve)
}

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

    use super::{MainError, event_request_json, manifest_needs, register_judge};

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

    #[test]
    fn manifest_needs_names_a_missing_array() {
        match manifest_needs(&json!({})) {
            Err(MainError::Manifest(EngineError::InvalidResult(reason))) => {
                assert_eq!(reason, "manifest has no needs array");
            }
            other => panic!("expected a manifest error, got {other:?}"),
        }
    }

    #[test]
    fn manifest_needs_rejects_a_non_array() {
        match manifest_needs(&json!({ "needs": "judge" })) {
            Err(MainError::Manifest(EngineError::InvalidResult(reason))) => {
                assert_eq!(reason, "manifest needs is not an array");
            }
            other => panic!("expected a manifest error, got {other:?}"),
        }
    }
}
