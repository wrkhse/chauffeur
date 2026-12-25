//! The irreversible-harm backstop: the one deterministic gate outside System
//! One. It never routes; it vetoes a permission request whose facts match a
//! pattern, and hands one matching a `confirm` pattern to the user. Patterns
//! come from the shipped defaults (`skills/safety/backstop.json`), your
//! `backstop.json`, which adds to or replaces them, and commands System One
//! confidently judged irreversible. A host may add a [`Check`], code that
//! blocks or confirms what a substring cannot express; a check that fails asks
//! the user.

use std::path::Path;

use serde::Deserialize;

use crate::config::load_config;
use crate::signal::{Signal, SignalKind};
use crate::template::Template;

/// The shipped defaults, compiled in.
const DEFAULTS: &str = include_str!("../../../../skills/safety/backstop.json");
const MAX_PATTERNS: usize = 128;
const MAX_LEARNED: usize = 512;
const MAX_PATTERN_BYTES: usize = 256;
/// A learned command must be at least this long, so a short, generic command
/// never becomes a pattern that blocks everything.
const MIN_LEARNED_BYTES: usize = 8;

/// Strict JSON config: `{"replace": false, "patterns": ["mkfs"], "confirm": ["origin +main"]}`.
/// Case-insensitive substrings; your file adds to the defaults, or with
/// `replace` stands in for them.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BackstopConfig {
    #[serde(default)]
    pub replace: bool,
    /// Requests these match are denied.
    #[serde(default)]
    pub patterns: Vec<String>,
    /// Requests these match always ask the user, whatever the host or a
    /// contract would decide. Each must end at a word boundary.
    #[serde(default)]
    pub confirm: Vec<String>,
    /// Wording to replace, whatever `replace` says; unset texts keep the
    /// shipped ones.
    #[serde(default)]
    pub texts: BackstopTexts,
}

/// The backstop's messages to the agent and the user; each one you set
/// replaces the shipped text.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BackstopTexts {
    /// A request a pattern vetoed: `{pattern}`.
    #[serde(default)]
    pub blocked: Option<Template>,
    /// A request the user must confirm: `{pattern}`.
    #[serde(default)]
    pub confirm: Option<Template>,
    /// A command System One judged irreversible, now on the list.
    #[serde(default)]
    pub learned: Option<Template>,
}

/// [`BackstopTexts`] with every text present.
#[derive(Clone, Debug)]
struct Messages {
    blocked: Template,
    confirm: Template,
    learned: Template,
}

impl Messages {
    fn resolved(yours: BackstopTexts, shipped: BackstopTexts) -> Result<Self, String> {
        let messages = Self {
            blocked: yours
                .blocked
                .or(shipped.blocked)
                .ok_or("texts.blocked is missing")?,
            confirm: yours
                .confirm
                .or(shipped.confirm)
                .ok_or("texts.confirm is missing")?,
            learned: yours
                .learned
                .or(shipped.learned)
                .ok_or("texts.learned is missing")?,
        };

        messages.blocked.check("texts.blocked", &["pattern"])?;
        messages.confirm.check("texts.confirm", &["pattern"])?;
        messages.learned.check("texts.learned", &[])?;

        Ok(messages)
    }
}

/// What a [`Check`] decides for a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Checked {
    Block,
    Confirm,
}

/// Code that reads a permission request (its action, resources, request,
/// workspace, user requests and host decision) and blocks it, confirms it, or
/// leaves it (`None`). An error asks the user.
pub type Check = Box<dyn Fn(&serde_json::Value) -> Result<Option<Checked>, String> + Send + Sync>;

/// What the backstop does with a request, and the pattern that decided it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stop<'a> {
    Block(&'a str),
    Confirm(&'a str),
}

/// What a block or confirm by a [`Check`] names in place of a pattern.
pub const CHECK: &str = "backstop.js";
/// What a confirm names when the check failed.
pub const CHECK_FAILED: &str = "backstop.js, which failed";

pub struct Backstop {
    patterns: Vec<String>,
    confirm: Vec<String>,
    learned: Vec<String>,
    messages: Messages,
    check: Option<Check>,
}

impl Backstop {
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::from_config(load_config(path)?)
            .map_err(|error| format!("{}: {error}", path.display()))
    }

    /// The defaults plus (or replaced by) the config's patterns, within bounds.
    pub fn from_config(config: BackstopConfig) -> Result<Self, String> {
        let defaults: BackstopConfig =
            serde_json::from_str(DEFAULTS).map_err(|error| error.to_string())?;
        let (patterns, confirm) = if config.replace {
            (config.patterns, config.confirm)
        } else {
            (
                [defaults.patterns, config.patterns].concat(),
                [defaults.confirm, config.confirm].concat(),
            )
        };

        Ok(Self {
            patterns: bounded(patterns)?,
            confirm: bounded(confirm)?,
            learned: Vec::new(),
            messages: Messages::resolved(config.texts, defaults.texts)?,
            check: None,
        })
    }

    /// The defaults plus `extra`.
    #[must_use]
    pub fn new(extra: Vec<String>) -> Self {
        Self::from_config(BackstopConfig {
            patterns: extra,
            ..BackstopConfig::default()
        })
        .unwrap_or_else(|_| {
            Self::from_config(BackstopConfig::default())
                .expect("shipped backstop defaults are valid")
        })
    }

    /// Commands learned earlier; kept apart so they can be reviewed.
    #[must_use]
    pub fn with_learned(mut self, learned: Vec<String>) -> Self {
        self.learned = learned
            .into_iter()
            .filter(|pattern| {
                pattern.len() >= MIN_LEARNED_BYTES && pattern.len() <= MAX_PATTERN_BYTES
            })
            .take(MAX_LEARNED)
            .collect();
        self
    }

    /// Code that runs after the patterns, on every permission request.
    #[must_use]
    pub fn with_check(mut self, check: Check) -> Self {
        self.check = Some(check);
        self
    }

    #[must_use]
    pub fn learned(&self) -> &[String] {
        &self.learned
    }

    /// Learn a command judged irreversible; `true` when it was new.
    pub fn learn(&mut self, command: &str) -> bool {
        let pattern = command.trim().to_lowercase();

        if pattern.len() < MIN_LEARNED_BYTES
            || pattern.len() > MAX_PATTERN_BYTES
            || self.learned.len() >= MAX_LEARNED
            || self.learned.contains(&pattern)
        {
            return false;
        }

        self.learned.push(pattern);
        true
    }

    /// What the backstop does with a permission request: a deny pattern
    /// (yours, shipped or learned) or the check's block, else a confirm
    /// pattern or the check's confirm. The check runs once, so a check that
    /// fails cannot pass a request by answering differently a second time:
    /// it asks the user.
    #[must_use]
    pub fn stop(&self, signal: &Signal) -> Option<Stop<'_>> {
        let facts = facts(signal)?;

        if let Some(pattern) = self
            .patterns
            .iter()
            .chain(&self.learned)
            .find(|pattern| matches(&facts, pattern, is_rooted(pattern)))
        {
            return Some(Stop::Block(pattern));
        }

        let checked = self.checked(signal);

        if checked == Ok(Some(Checked::Block)) {
            return Some(Stop::Block(CHECK));
        }
        if let Some(pattern) = self
            .confirm
            .iter()
            .find(|pattern| matches(&facts, pattern, true))
        {
            return Some(Stop::Confirm(pattern));
        }

        match checked {
            Ok(Some(Checked::Confirm)) => Some(Stop::Confirm(CHECK)),
            Ok(_) => None,
            Err(error) => {
                eprintln!("chauffeur: {CHECK}: {error}");
                Some(Stop::Confirm(CHECK_FAILED))
            }
        }
    }

    /// The deny pattern a permission request matches, if any. Tests only:
    /// paired with [`Self::confirm`] it would run the check twice; use
    /// [`Self::stop`].
    #[cfg(test)]
    #[must_use]
    pub fn veto(&self, signal: &Signal) -> Option<&str> {
        match self.stop(signal)? {
            Stop::Block(pattern) => Some(pattern),
            Stop::Confirm(_) => None,
        }
    }

    /// The confirm pattern a permission request matches, if no deny does.
    /// Tests only, as [`Self::veto`].
    #[cfg(test)]
    #[must_use]
    pub fn confirm(&self, signal: &Signal) -> Option<&str> {
        match self.stop(signal)? {
            Stop::Confirm(pattern) => Some(pattern),
            Stop::Block(_) => None,
        }
    }

    /// The check's decision for a permission request; none without a check.
    fn checked(&self, signal: &Signal) -> Result<Option<Checked>, String> {
        let Some(check) = &self.check else {
            return Ok(None);
        };
        let SignalKind::PermissionRequest {
            action,
            resources,
            request,
            workspace,
            user_requests,
            host_decision,
            call,
        } = &signal.kind
        else {
            return Ok(None);
        };

        check(&serde_json::json!({
            "action": action,
            "resources": resources
                .iter()
                .map(|resource| serde_json::json!({
                    "requested": resource.requested,
                    "resolved": resource.resolved,
                }))
                .collect::<Vec<_>>(),
            "request": request,
            "workspace": workspace,
            "user_requests": user_requests,
            "host_decision": host_decision,
            "command": call.command,
            "workdir": call.workdir,
        }))
    }

    /// The denial for a request `pattern` vetoed.
    #[must_use]
    pub fn blocked_message(&self, pattern: &str) -> String {
        self.messages.blocked.render(&[("pattern", pattern)])
    }

    /// The question to the user for a request `pattern` asks about.
    #[must_use]
    pub fn confirm_message(&self, pattern: &str) -> String {
        self.messages.confirm.render(&[("pattern", pattern)])
    }

    /// The denial for a command judged irreversible and now learned.
    #[must_use]
    pub fn learned_message(&self) -> String {
        self.messages.learned.render(&[])
    }
}

/// Lowercased patterns, when every one is non-empty and within bounds.
fn bounded(patterns: Vec<String>) -> Result<Vec<String>, String> {
    if patterns.len() > MAX_PATTERNS
        || patterns
            .iter()
            .any(|pattern| pattern.trim().is_empty() || pattern.len() > MAX_PATTERN_BYTES)
    {
        return Err(format!(
            "at most {MAX_PATTERNS} non-empty patterns of at most {MAX_PATTERN_BYTES} bytes"
        ));
    }

    Ok(patterns
        .into_iter()
        .map(|pattern| pattern.to_lowercase())
        .collect())
}

/// A permission request's action, reason, and requested resources, lowercased.
fn facts(signal: &Signal) -> Option<String> {
    let SignalKind::PermissionRequest {
        action,
        resources,
        request,
        ..
    } = &signal.kind
    else {
        return None;
    };
    let mut facts = format!("{action}\n{request}").to_lowercase();

    for resource in resources {
        facts.push('\n');
        facts.push_str(&resource.requested.to_lowercase());
    }

    Some(facts)
}

/// A pattern naming a root (`/`, `~`, `$home`) matches only when the root
/// itself is the target, so `rm -rf /` does not veto `rm -rf /tmp/build`.
fn is_rooted(pattern: &str) -> bool {
    pattern.ends_with('/') || pattern.ends_with('~') || pattern.ends_with("$home")
}

/// Whether `pattern` occurs in `facts`; when `bounded`, only where it ends
/// the command or a word.
fn matches(facts: &str, pattern: &str, bounded: bool) -> bool {
    facts.match_indices(pattern).any(|(start, _)| {
        !bounded
            || facts
                .get(start.saturating_add(pattern.len())..)
                .and_then(|rest| rest.chars().next())
                .is_none_or(|next| {
                    next.is_whitespace() || matches!(next, '*' | '"' | '\'' | ';' | '&' | '|')
                })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::Resource;

    fn request(action: &str, resource: &str, reason: &str) -> Signal {
        Signal {
            agent_id: "a".into(),
            at: 1,
            kind: SignalKind::PermissionRequest {
                action: action.into(),
                resources: vec![Resource {
                    requested: resource.into(),
                    resolved: resource.into(),
                }],
                request: reason.into(),
                workspace: "/w".into(),
                user_requests: Vec::new(),
                host_decision: crate::effect::PermissionDecision::Allow,
                call: Default::default(),
            },
        }
    }

    #[test]
    fn a_check_runs_once_so_a_failure_cannot_pass_on_a_second_try() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let backstop = Backstop::new(Vec::new()).with_check(Box::new(move |_| {
            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                Err("flaky".into())
            } else {
                Ok(None)
            }
        }));

        assert_eq!(
            backstop.stop(&request("bash", "make release", "")),
            Some(Stop::Confirm(CHECK_FAILED))
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn built_in_and_project_patterns_veto() {
        let backstop = Backstop::new(vec!["git push --force origin main".into()]);

        assert_eq!(
            backstop.veto(&request("bash", "rm -rf / --no-preserve-root", "")),
            Some("rm -rf /")
        );
        assert!(
            backstop
                .veto(&request(
                    "write",
                    "key.pem",
                    "-----BEGIN RSA PRIVATE KEY-----"
                ))
                .is_some()
        );
        assert!(
            backstop
                .veto(&request("bash", "GIT PUSH --FORCE ORIGIN MAIN", ""))
                .is_some()
        );
        assert_eq!(
            backstop.veto(&request("bash", "rm -rf ./target", "clean build")),
            None
        );
        assert_eq!(
            backstop.veto(&request("bash", "rm -rf /tmp/build", "")),
            None
        );
        assert_eq!(
            backstop.veto(&request("bash", "rm -rf $HOME/project/dist", "")),
            None
        );
        assert!(backstop.veto(&request("bash", "rm -rf ~", "")).is_some());
        assert!(
            backstop
                .veto(&request("bash", "sudo rm -rf /* && echo", ""))
                .is_some()
        );
    }

    #[test]
    fn config_can_replace_defaults_and_learned_commands_still_apply() {
        let mut backstop = Backstop::from_config(BackstopConfig {
            replace: true,
            patterns: vec!["git push --force origin main".into()],
            confirm: Vec::new(),
            texts: BackstopTexts::default(),
        })
        .unwrap();

        assert!(backstop.veto(&request("bash", "rm -rf /", "")).is_none());
        assert!(
            backstop
                .veto(&request("bash", "git push --force origin main", ""))
                .is_some()
        );
        assert!(backstop.learn("DROP DATABASE production"));
        let restored = Backstop::from_config(BackstopConfig {
            replace: true,
            patterns: vec![],
            confirm: Vec::new(),
            texts: BackstopTexts::default(),
        })
        .unwrap()
        .with_learned(backstop.learned().to_vec());

        assert_eq!(
            restored.veto(&request("shell", "drop database production", "")),
            Some("drop database production")
        );
    }

    #[test]
    fn your_text_replaces_one_message_and_a_stray_placeholder_is_an_error() {
        let backstop = Backstop::from_config(BackstopConfig {
            texts: BackstopTexts {
                blocked: Some(Template::new("No: {pattern}")),
                ..BackstopTexts::default()
            },
            ..BackstopConfig::default()
        })
        .unwrap();

        assert_eq!(backstop.blocked_message("mkfs"), "No: mkfs");
        assert_eq!(
            backstop.confirm_message("origin +main"),
            "Chauffeur asks you to confirm this (matched \"origin +main\")."
        );
        assert_eq!(
            backstop.learned_message(),
            "Chauffeur blocked an irreversible action; it is now on the backstop list."
        );
        assert!(
            Backstop::from_config(BackstopConfig {
                texts: BackstopTexts {
                    learned: Some(Template::new("Matched {pattern}")),
                    ..BackstopTexts::default()
                },
                ..BackstopConfig::default()
            })
            .err()
            .is_some_and(|error| error.contains("texts.learned"))
        );
    }

    #[test]
    fn force_pushes_to_main_or_master_are_confirmed_and_feature_branches_are_not() {
        let backstop = Backstop::new(Vec::new());

        for command in [
            "git push --force origin main",
            "git push -f origin master",
            "git push --force-with-lease origin main",
            "git push origin main --force",
            "git push origin +master",
            "git fetch && git push -f origin main && echo done",
        ] {
            let signal = request("shell", command, "");

            assert!(backstop.confirm(&signal).is_some(), "{command}");
            assert!(backstop.veto(&signal).is_none(), "{command}");
        }

        for command in [
            "git push --force-with-lease origin feat/rebased",
            "git push -f origin main-fix",
            "git push origin main",
            "git push origin main --force-with-lease-if-includes",
        ] {
            assert!(
                backstop.confirm(&request("shell", command, "")).is_none(),
                "{command}"
            );
        }
    }
}
