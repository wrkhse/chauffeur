//! Which System One models answer, from `judge.json`'s `system_one`: its
//! `models`, the `order` they are tried in when one fails, and opt-in confidence
//! escalation. Keys stay in the environment, named by each model's `key.env`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chauffeur_core::{Answer, Question, SystemOne, SystemOneError, load_layered, validate_answers};
use chauffeur_judge_http::{DEFAULT_TIMEOUT, HttpClient, HttpConfig};
use chauffeur_judge_jev::JevConfig;
use serde::Deserialize;

use crate::escalation::{Escalate, Review};
use crate::scheduler::SystemTwoFactory;

/// The shipped models and order, in the same file as the routes and System
/// Two's profiles.
const SHIPPED: &str = include_str!("../../../skills/config/judge.json");
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// The benchmarked bar: answers under this effective confidence escalate.
const DEFAULT_ESCALATE_BELOW: f32 = 0.6;
/// A model's `timeout_ms`: long enough for a hosted call, short enough that
/// a fallback still answers inside the daemon's 15-second reply.
const TIMEOUT_MS: std::ops::RangeInclusive<u64> = 100..=10_000;
/// The variables that chose judges before `judge.json` did. Still honoured,
/// over the file, until they are removed.
const LEGACY_ENV: [&str; 5] = [
    "CHAUFFEUR_JUDGE",
    "CHAUFFEUR_JUDGE_FALLBACK",
    "CHAUFFEUR_JUDGE_ESCALATE",
    "CHAUFFEUR_JUDGE_ESCALATE_BELOW",
    "CHAUFFEUR_JUDGE_REVIEW",
];

/// Builds one System One client for each judge worker.
pub type SystemOneFactory = Arc<dyn Fn() -> Result<Box<dyn SystemOne>, String> + Send + Sync>;

/// How a model is asked.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Format {
    /// `POST /v1/systemone`, as Jev and SubQ speak it.
    Systemone,
    /// Fastino's `/v1/systemone`: `store: false` and weighted scores.
    Glide,
    /// Google's Decisions API.
    Gemini,
    /// OpenCode's `/v1/systemone`, with question IDs every model accepts.
    Opencode,
}

/// Where a model's key comes from: the environment variable holding it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeySource {
    env: String,
}

/// A model in `system_one.models`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelEntry {
    format: Format,
    endpoint: String,
    model: String,
    key: KeySource,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

/// `system_one.escalate`: the model that re-asks what the first answered
/// below `below`, and the System Two profile for what both doubt.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EscalateEntry {
    to: String,
    #[serde(default)]
    below: Option<f32>,
    #[serde(default)]
    review: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SystemOneFile {
    #[serde(default)]
    models: BTreeMap<String, ModelEntry>,
    order: Vec<String>,
    #[serde(default)]
    escalate: Option<EscalateEntry>,
}

/// Only `system_one` is read here; the routes and System Two have readers of
/// their own.
#[derive(Deserialize)]
struct JudgeFile {
    system_one: SystemOneFile,
}

#[derive(Clone)]
enum Provider {
    Http {
        name: String,
        format: Format,
        config: HttpConfig,
    },
    Custom(SystemOneFactory),
}

impl Provider {
    fn build(&self) -> Result<Box<dyn SystemOne>, String> {
        match self {
            Self::Http {
                name,
                format,
                config,
            } => Ok(Box::new(match format {
                Format::Systemone => HttpClient::new(name.clone(), config.clone())?,
                Format::Glide => HttpClient::new_glide(config.clone())?.named(name.clone()),
                Format::Gemini => HttpClient::new_gemini(config.clone())?.named(name.clone()),
                Format::Opencode => HttpClient::new_opencode(config.clone())?.named(name.clone()),
            })),
            Self::Custom(factory) => factory(),
        }
    }
}

/// Confidence escalation: a second System One model, the bar below which
/// an answer escalates, and an optional System Two profile after both.
#[derive(Clone)]
struct Escalation {
    to: Provider,
    below: f32,
    review: Option<String>,
}

#[derive(Clone)]
pub struct JudgeConfig {
    /// The models in `order`: the first answers, each next one only when the
    /// one before it fails.
    order: Vec<Provider>,
    escalation: Option<Escalation>,
    review: Option<SystemTwoFactory>,
}

impl JudgeConfig {
    /// Jev alone, as local daemon fixtures use it.
    #[must_use]
    pub fn jev(config: JevConfig) -> Self {
        Self::only(Provider::Http {
            name: "jev".into(),
            format: Format::Systemone,
            config: HttpConfig {
                base_url: config.base_url,
                api_key: config.api_key,
                model: config.model,
                timeout: config.timeout,
                record: config.record,
            },
        })
    }

    /// A judge built by `factory`, once for each worker, such as a local
    /// model or a test double.
    #[must_use]
    pub fn custom(factory: SystemOneFactory) -> Self {
        Self::only(Provider::Custom(factory))
    }

    fn only(provider: Provider) -> Self {
        Self {
            order: vec![provider],
            escalation: None,
            review: None,
        }
    }

    /// The judges `judge.json` names, shipped and overlaid by yours in
    /// `config_dir`. Only the models in `order` and `escalate.to` need their keys.
    ///
    /// # Errors
    /// An unreadable or invalid file, a name `models` does not define, a key
    /// that is not set, or an escalation bar out of range.
    pub fn load(config_dir: &Path) -> Result<Self, String> {
        let path = config_dir.join("judge.json");
        let mut file = load_layered::<JudgeFile>(SHIPPED, &path)?.system_one;
        let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());

        if LEGACY_ENV.iter().any(|name| var(name).is_some()) {
            eprintln!(
                "chauffeur: CHAUFFEUR_JUDGE* variables are deprecated and override judge.json; set system_one's order and escalate in {} instead",
                path.display()
            );
            legacy(&mut file, &var)?;
        }
        let record = std::env::var_os("CHAUFFEUR_RECORD_JUDGMENTS")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from);

        Self::from_file(&file, &var, record.as_ref())
            .map_err(|error| format!("{}: system_one: {error}", path.display()))
    }

    fn from_file(
        file: &SystemOneFile,
        key: &dyn Fn(&str) -> Option<String>,
        record: Option<&PathBuf>,
    ) -> Result<Self, String> {
        let provider = |name: &str| -> Result<Provider, String> {
            let entry = file.models.get(name).ok_or_else(|| {
                format!(
                    "{name} is not in models ({})",
                    file.models.keys().cloned().collect::<Vec<_>>().join(", ")
                )
            })?;
            for (field, value) in [
                ("endpoint", &entry.endpoint),
                ("model", &entry.model),
                ("key.env", &entry.key.env),
            ] {
                if value.trim().is_empty() {
                    return Err(format!("models.{name}.{field} is empty"));
                }
            }
            if let Some(ms) = entry.timeout_ms.filter(|ms| !TIMEOUT_MS.contains(ms)) {
                return Err(format!(
                    "models.{name}.timeout_ms is {ms}; it must be {} to {}",
                    TIMEOUT_MS.start(),
                    TIMEOUT_MS.end()
                ));
            }
            let api_key = key(&entry.key.env).ok_or_else(|| {
                format!(
                    "{} is required for the {name} judge; set it, or put another model first in order",
                    entry.key.env
                )
            })?;

            Ok(Provider::Http {
                name: name.to_string(),
                format: entry.format,
                config: HttpConfig {
                    base_url: entry.endpoint.clone(),
                    api_key,
                    model: entry.model.clone(),
                    timeout: entry
                        .timeout_ms
                        .map_or(DEFAULT_TIMEOUT, Duration::from_millis),
                    record: record.cloned(),
                },
            })
        };

        let Some(first) = file.order.first() else {
            return Err("order names no model".into());
        };
        if let Some(twice) = file
            .order
            .iter()
            .enumerate()
            .find(|(at, name)| file.order[..*at].contains(name))
        {
            return Err(format!("order names {} twice", twice.1));
        }
        let escalation = match &file.escalate {
            None => None,
            Some(escalate) if escalate.to == *first => {
                return Err(format!(
                    "escalate.to names {first}, the first model in order; escalation needs a second opinion"
                ));
            }
            Some(escalate) => Some(Escalation {
                to: provider(&escalate.to)?,
                below: match escalate.below {
                    None => DEFAULT_ESCALATE_BELOW,
                    Some(below) if below > 0.0 && below <= 1.0 => below,
                    Some(_) => return Err("escalate.below must be above 0 and at most 1".into()),
                },
                review: escalate.review.clone(),
            }),
        };

        Ok(Self {
            order: file
                .order
                .iter()
                .map(|name| provider(name))
                .collect::<Result<_, _>>()?,
            escalation,
            review: None,
        })
    }

    /// The System Two profile that reviews answers both System One judges
    /// doubt, if one is configured, or `None`.
    pub(crate) fn review_profile(&self) -> Option<&str> {
        self.escalation.as_ref()?.review.as_deref()
    }

    /// Give escalation's review step System Two's executors.
    #[must_use]
    pub(crate) fn with_review(mut self, factory: SystemTwoFactory) -> Self {
        self.review = Some(factory);
        self
    }

    /// Build on a worker thread, never inside an async runtime. Each worker
    /// builds its own, so a fallback's cooldown is per worker. Each model in
    /// `order` falls back to the rest of it.
    pub(crate) fn build(&self) -> Result<Judge, String> {
        let mut models = self.order.iter().rev();
        let last = models.next().ok_or("no System One model")?.build()?;
        let first = models.try_fold(last, |rest, model| -> Result<Box<dyn SystemOne>, String> {
            Ok(Box::new(Fallback::new(model.build()?, rest)))
        })?;
        let Some(escalation) = &self.escalation else {
            return Ok(Judge::Plain(first));
        };
        let review = match (&escalation.review, &self.review) {
            (Some(profile), Some(factory)) => Some(Review {
                executor: factory()?,
                profile: profile.clone(),
            }),
            _ => None,
        };

        Ok(Judge::Escalating(Box::new(Escalate::new(
            first,
            escalation.to.build()?,
            escalation.below,
            review,
        ))))
    }
}

/// One worker's judge, as configured.
pub(crate) enum Judge {
    Plain(Box<dyn SystemOne>),
    Escalating(Box<Escalate>),
}

/// One ask's answers, which judges gave them, and the first judge's answers
/// that escalation replaced.
pub(crate) struct Judged {
    pub(crate) result: Result<Vec<Answer>, SystemOneError>,
    pub(crate) judge: String,
    pub(crate) replaced: Vec<Answer>,
}

impl Judge {
    /// An urgent ask, a permission request holding the agent's tool call,
    /// never escalates: its unsure answers abstain, and an escalation there
    /// almost never changed the decision while it added most of a second.
    pub(crate) fn ask(
        &mut self,
        state: &str,
        questions: &[Question],
        deadline: Instant,
        urgent: bool,
    ) -> Judged {
        match self {
            Self::Plain(judge) => Judged {
                result: judge.ask_by(state, questions, deadline),
                judge: judge.name().to_string(),
                replaced: Vec::new(),
            },
            Self::Escalating(judge) => {
                let result = if urgent {
                    judge.ask_first(state, questions, deadline)
                } else {
                    judge.ask_by(state, questions, deadline)
                };

                Judged {
                    result,
                    judge: judge.name().to_string(),
                    replaced: judge.take_replaced(),
                }
            }
        }
    }
}

/// Apply the deprecated `CHAUFFEUR_JUDGE*` variables over the file.
fn legacy(file: &mut SystemOneFile, var: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
    let fallback = var("CHAUFFEUR_JUDGE_FALLBACK").filter(|name| name != "none");
    if let Some(first) = var("CHAUFFEUR_JUDGE") {
        if fallback.as_deref() == Some(first.as_str()) {
            return Err("CHAUFFEUR_JUDGE_FALLBACK must differ from CHAUFFEUR_JUDGE".into());
        }
        file.order = std::iter::once(first).chain(fallback).collect();
    } else if var("CHAUFFEUR_JUDGE_FALLBACK").is_some() {
        file.order.truncate(1);
        file.order.extend(fallback);
    }

    match var("CHAUFFEUR_JUDGE_ESCALATE").as_deref() {
        Some("none") => file.escalate = None,
        Some(to) => {
            let kept = file.escalate.take();
            file.escalate = Some(EscalateEntry {
                to: to.to_string(),
                below: kept.as_ref().and_then(|escalate| escalate.below),
                review: kept.and_then(|escalate| escalate.review),
            });
        }
        None => {}
    }
    // The bar and the review shape an escalation; with none, they are left
    // unread, as they always were, and the startup warning names them.
    let Some(escalate) = &mut file.escalate else {
        for name in ["CHAUFFEUR_JUDGE_ESCALATE_BELOW", "CHAUFFEUR_JUDGE_REVIEW"] {
            if var(name).is_some() {
                eprintln!("chauffeur: {name} is ignored: no escalation is configured");
            }
        }
        return Ok(());
    };
    if let Some(text) = var("CHAUFFEUR_JUDGE_ESCALATE_BELOW") {
        escalate.below = Some(
            text.parse::<f32>()
                .ok()
                .filter(|below| *below > 0.0 && *below <= 1.0)
                .ok_or("CHAUFFEUR_JUDGE_ESCALATE_BELOW must be a number above 0 and at most 1")?,
        );
    }
    if let Some(review) = var("CHAUFFEUR_JUDGE_REVIEW") {
        escalate.review = Some(review);
    }
    Ok(())
}

struct Fallback {
    primary: Box<dyn SystemOne>,
    fallback: Box<dyn SystemOne>,
    retry_at: Option<Instant>,
    last_used: String,
}

impl Fallback {
    fn new(primary: Box<dyn SystemOne>, fallback: Box<dyn SystemOne>) -> Self {
        let last_used = primary.name().to_string();

        Self {
            primary,
            fallback,
            retry_at: None,
            last_used,
        }
    }

    fn ask_validated(
        judge: &mut dyn SystemOne,
        state: &str,
        questions: &[Question],
        deadline: Option<Instant>,
    ) -> Result<Vec<Answer>, SystemOneError> {
        let answers = match deadline {
            Some(deadline) => judge.ask_by(state, questions, deadline)?,
            None => judge.ask(state, questions)?,
        };
        validate_answers(questions, &answers)?;

        Ok(answers)
    }
}

impl SystemOne for Fallback {
    fn name(&self) -> &str {
        &self.last_used
    }

    fn ask(&mut self, state: &str, questions: &[Question]) -> Result<Vec<Answer>, SystemOneError> {
        self.attempt(state, questions, None)
    }

    fn ask_by(
        &mut self,
        state: &str,
        questions: &[Question],
        deadline: Instant,
    ) -> Result<Vec<Answer>, SystemOneError> {
        self.attempt(state, questions, Some(deadline))
    }
}

impl Fallback {
    fn attempt(
        &mut self,
        state: &str,
        questions: &[Question],
        deadline: Option<Instant>,
    ) -> Result<Vec<Answer>, SystemOneError> {
        let mut primary_error = None;

        if self.retry_at.is_none_or(|at| Instant::now() >= at) {
            self.last_used = self.primary.name().to_string();

            match Self::ask_validated(self.primary.as_mut(), state, questions, deadline) {
                Ok(answers) => {
                    self.retry_at = None;
                    return Ok(answers);
                }
                Err(error) => {
                    primary_error = Some(error);
                    self.retry_at = Some(Instant::now() + RETRY_AFTER);
                    eprintln!(
                        "chauffeur: {} judge failed; using {} fallback (primary retry in 60s)",
                        self.primary.name(),
                        self.fallback.name()
                    );
                }
            }
        }

        self.last_used = self.fallback.name().to_string();
        Self::ask_validated(self.fallback.as_mut(), state, questions, deadline).map_err(|error| {
            SystemOneError(format!(
                "{}; {} fallback failed: {}",
                primary_error.map_or_else(
                    || format!("{} judge cooling down", self.primary.name()),
                    |error| error.0
                ),
                self.fallback.name(),
                error.0
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chauffeur_core::{AnswerValue, QuestionKind};
    use std::collections::VecDeque;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct Fake {
        name: &'static str,
        replies: VecDeque<Result<Vec<Answer>, SystemOneError>>,
        calls: Arc<AtomicUsize>,
    }

    impl SystemOne for Fake {
        fn name(&self) -> &str {
            self.name
        }
        fn ask(&mut self, state: &str, _: &[Question]) -> Result<Vec<Answer>, SystemOneError> {
            assert_eq!(state, "redacted [REDACTED]");
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.replies.pop_front().expect("unexpected judge call")
        }
    }

    fn fake(
        name: &'static str,
        replies: Vec<Result<Vec<Answer>, SystemOneError>>,
    ) -> (Box<dyn SystemOne>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Box::new(Fake {
                name,
                replies: replies.into(),
                calls: calls.clone(),
            }),
            calls,
        )
    }

    fn answer(p: f32) -> Result<Vec<Answer>, SystemOneError> {
        Ok(vec![Answer {
            id: "q".into(),
            value: AnswerValue::Noul(p),
            confidence: None,
        }])
    }

    fn ask(judge: &mut Fallback) -> Result<Vec<Answer>, SystemOneError> {
        judge.ask(
            "redacted [REDACTED]",
            &[Question {
                id: "q".into(),
                instructions: "Needed?".into(),
                kind: QuestionKind::Noul,
                facts: chauffeur_core::Facts::new(),
                second_opinion: Default::default(),
            }],
        )
    }

    #[test]
    fn valid_low_confidence_answers_never_trigger_fallback() {
        let (primary, pc) = fake("jev", vec![answer(0.5)]);
        let (fallback, fc) = fake("subq", vec![]);
        let mut judge = Fallback::new(primary, fallback);
        assert_eq!(ask(&mut judge).unwrap()[0].value, AnswerValue::Noul(0.5));
        assert_eq!(pc.load(Ordering::SeqCst), 1);
        assert_eq!(fc.load(Ordering::SeqCst), 0);
        assert_eq!(judge.name(), "jev");
    }

    #[test]
    fn failure_uses_fallback_and_skips_primary_until_recovery_probe() {
        let (primary, pc) = fake(
            "jev",
            vec![Err(SystemOneError("HTTP 503".into())), answer(0.9)],
        );
        let (fallback, fc) = fake("subq", vec![answer(0.8), answer(0.8)]);
        let mut judge = Fallback::new(primary, fallback);
        ask(&mut judge).unwrap();
        assert_eq!(judge.name(), "subq");
        ask(&mut judge).unwrap();
        assert_eq!(pc.load(Ordering::SeqCst), 1);
        assert_eq!(fc.load(Ordering::SeqCst), 2);
        judge.retry_at = Some(Instant::now());
        ask(&mut judge).unwrap();
        assert_eq!(pc.load(Ordering::SeqCst), 2);
        assert_eq!(fc.load(Ordering::SeqCst), 2);
        assert_eq!(judge.name(), "jev");
        assert!(judge.retry_at.is_none());
    }

    #[test]
    fn invalid_primary_answers_fall_back_and_invalid_fallback_fails_closed() {
        let (primary, _) = fake("jev", vec![answer(2.0)]);
        let (fallback, _) = fake("subq", vec![answer(0.9)]);
        assert!(ask(&mut Fallback::new(primary, fallback)).is_ok());
        let (primary, _) = fake("subq", vec![Err(SystemOneError("HTTP 402".into()))]);
        let (fallback, _) = fake("jev", vec![Ok(vec![])]);
        let error = ask(&mut Fallback::new(primary, fallback)).unwrap_err();
        assert!(error.0.contains("HTTP 402"));
        assert!(error.0.contains("jev fallback failed"));
    }

    fn shipped() -> SystemOneFile {
        serde_json::from_str::<JudgeFile>(SHIPPED)
            .unwrap()
            .system_one
    }

    fn keys(names: &'static [&'static str]) -> impl Fn(&str) -> Option<String> {
        move |name| names.contains(&name).then(|| "test".to_string())
    }

    fn names(config: &JudgeConfig) -> Vec<String> {
        config
            .order
            .iter()
            .map(|provider| match provider {
                Provider::Http { name, .. } => name.clone(),
                Provider::Custom(_) => "custom".into(),
            })
            .collect()
    }

    #[test]
    fn the_shipped_order_is_gemini_and_needs_only_its_key() {
        let file = shipped();
        let config = JudgeConfig::from_file(&file, &keys(&["GEMINI_API_KEY"]), None).unwrap();
        assert_eq!(names(&config), ["gemini"]);
        assert!(config.escalation.is_none());
        let Provider::Http {
            format,
            config: http,
            ..
        } = &config.order[0]
        else {
            panic!("expected an HTTP judge")
        };
        assert_eq!(*format, Format::Gemini);
        assert_eq!(http.model, "gemini-decision-2");
        assert_eq!(http.timeout, DEFAULT_TIMEOUT);

        let error = JudgeConfig::from_file(&file, &keys(&["TYPESAFE_API_KEY"]), None)
            .err()
            .unwrap();
        assert!(
            error.contains("GEMINI_API_KEY is required for the gemini judge"),
            "{error}"
        );
    }

    #[test]
    fn opencode_go_models_share_one_key_and_fall_back_to_google() {
        let mut file = shipped();
        file.order = vec!["go-gemini".into(), "gemini".into()];
        let both = keys(&["OPENCODE_API_KEY", "GEMINI_API_KEY"]);
        let config = JudgeConfig::from_file(&file, &both, None).unwrap();
        assert_eq!(names(&config), ["go-gemini", "gemini"]);
        let Provider::Http {
            format,
            config: http,
            ..
        } = &config.order[0]
        else {
            panic!("expected an HTTP judge")
        };
        assert_eq!(*format, Format::Opencode);
        assert_eq!(http.base_url, "https://opencode.ai/inference/go/systemone");
        assert_eq!(http.model, "gemini-decision-2");

        file.order = vec!["go-jev".into(), "go-luna".into()];
        assert!(JudgeConfig::from_file(&file, &keys(&["OPENCODE_API_KEY"]), None).is_ok());
    }

    #[test]
    fn order_falls_back_in_turn_and_rejects_unknown_repeated_or_no_models() {
        let mut file = shipped();
        file.order = vec!["jev".into(), "subq".into(), "glide".into()];
        let all = keys(&["TYPESAFE_API_KEY", "SUBQ_API_KEY", "FASTINO_API_KEY"]);
        assert_eq!(
            names(&JudgeConfig::from_file(&file, &all, None).unwrap()),
            ["jev", "subq", "glide"]
        );

        for (order, wanted) in [
            (vec![], "no model"),
            (vec!["jev".into(), "jev".into()], "twice"),
            (
                vec!["typo".into()],
                "typo is not in models (gemini, glide, go-gemini, go-jev, go-luna, jev, subq)",
            ),
        ] {
            file.order = order;
            let error = JudgeConfig::from_file(&file, &all, None).err().unwrap();
            assert!(error.contains(wanted), "{error}");
        }
    }

    #[test]
    fn escalation_needs_a_second_model_its_key_and_a_bar_in_range() {
        let mut file = shipped();
        let both = keys(&["GEMINI_API_KEY", "FASTINO_API_KEY"]);
        let escalate = |below: Option<f32>| {
            Some(EscalateEntry {
                to: "glide".into(),
                below,
                review: Some("system-one-review".into()),
            })
        };

        file.escalate = escalate(None);
        let config = JudgeConfig::from_file(&file, &both, None).unwrap();
        assert_eq!(
            config.escalation.as_ref().unwrap().below,
            DEFAULT_ESCALATE_BELOW
        );
        assert_eq!(config.review_profile(), Some("system-one-review"));
        assert!(JudgeConfig::from_file(&file, &keys(&["GEMINI_API_KEY"]), None).is_err());
        for bar in [0.0, 1.5, f32::NAN] {
            file.escalate = escalate(Some(bar));
            assert!(JudgeConfig::from_file(&file, &both, None).is_err(), "{bar}");
        }
        file.escalate = Some(EscalateEntry {
            to: "gemini".into(),
            below: None,
            review: None,
        });
        assert!(JudgeConfig::from_file(&file, &both, None).is_err());
    }

    #[test]
    fn a_chosen_model_needs_its_fields_and_a_timeout_in_range() {
        let both = keys(&["GEMINI_API_KEY"]);
        for (change, wanted) in [
            (
                (|entry: &mut ModelEntry| entry.endpoint = String::new()) as fn(&mut ModelEntry),
                "models.gemini.endpoint is empty",
            ),
            (
                |entry| entry.model = " ".into(),
                "models.gemini.model is empty",
            ),
            (
                |entry| entry.key.env = String::new(),
                "models.gemini.key.env is empty",
            ),
            (|entry| entry.timeout_ms = Some(0), "timeout_ms is 0"),
            (
                |entry| entry.timeout_ms = Some(600_000),
                "timeout_ms is 600000",
            ),
        ] {
            let mut file = shipped();
            change(file.models.get_mut("gemini").unwrap());
            let error = JudgeConfig::from_file(&file, &both, None).err().unwrap();
            assert!(error.contains(wanted), "{error}");
        }
    }

    #[test]
    fn the_deprecated_variables_still_choose_over_the_file() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_string())
            }
        };
        let mut file = shipped();
        legacy(
            &mut file,
            &env(&[
                ("CHAUFFEUR_JUDGE", "jev"),
                ("CHAUFFEUR_JUDGE_FALLBACK", "subq"),
            ]),
        )
        .unwrap();
        assert_eq!(file.order, ["jev", "subq"]);

        let mut file = shipped();
        legacy(&mut file, &env(&[("CHAUFFEUR_JUDGE_FALLBACK", "jev")])).unwrap();
        assert_eq!(file.order, ["gemini", "jev"]);

        let mut file = shipped();
        legacy(
            &mut file,
            &env(&[
                ("CHAUFFEUR_JUDGE_ESCALATE", "glide"),
                ("CHAUFFEUR_JUDGE_ESCALATE_BELOW", "0.8"),
                ("CHAUFFEUR_JUDGE_REVIEW", "system-one-review"),
            ]),
        )
        .unwrap();
        let escalate = file.escalate.unwrap();
        assert_eq!((escalate.to.as_str(), escalate.below), ("glide", Some(0.8)));
        assert_eq!(escalate.review.as_deref(), Some("system-one-review"));

        let mut file = shipped();
        assert!(
            legacy(
                &mut file,
                &env(&[
                    ("CHAUFFEUR_JUDGE", "jev"),
                    ("CHAUFFEUR_JUDGE_FALLBACK", "jev")
                ])
            )
            .is_err()
        );
        // Without an escalation, the bar is never read.
        assert!(
            legacy(
                &mut file,
                &env(&[("CHAUFFEUR_JUDGE_ESCALATE_BELOW", "high")])
            )
            .is_ok()
        );
        assert!(
            legacy(
                &mut file,
                &env(&[
                    ("CHAUFFEUR_JUDGE_ESCALATE", "glide"),
                    ("CHAUFFEUR_JUDGE_ESCALATE_BELOW", "high")
                ])
            )
            .is_err()
        );
        // `none` clears the file's escalation.
        let mut file = shipped();
        file.escalate = Some(EscalateEntry {
            to: "glide".into(),
            below: Some(0.8),
            review: None,
        });
        legacy(&mut file, &env(&[("CHAUFFEUR_JUDGE_ESCALATE", "none")])).unwrap();
        assert!(file.escalate.is_none());
        let mut file = shipped();
        legacy(
            &mut file,
            &env(&[
                ("CHAUFFEUR_JUDGE", "jev"),
                ("CHAUFFEUR_JUDGE_FALLBACK", "none"),
            ]),
        )
        .unwrap();
        assert_eq!(file.order, ["jev"]);
    }

    #[test]
    fn a_users_file_overlays_the_shipped_models_and_replaces_the_order() {
        let dir =
            std::env::temp_dir().join(format!("chauffeur-judge-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("judge.json"),
            r#"{ "system_one": { "models": { "local": { "format": "systemone", "endpoint": "http://127.0.0.1:9", "model": "m", "key": { "env": "PATH" }, "timeout_ms": 500 } }, "order": ["local", "gemini"] } }"#,
        )
        .unwrap();
        let file = load_layered::<JudgeFile>(SHIPPED, &dir.join("judge.json"))
            .unwrap()
            .system_one;
        assert_eq!(file.order, ["local", "gemini"]);
        assert!(file.models.contains_key("jev") && file.models.contains_key("local"));
        let config =
            JudgeConfig::from_file(&file, &keys(&["PATH", "GEMINI_API_KEY"]), None).unwrap();
        let Provider::Http { config: http, .. } = &config.order[0] else {
            panic!("expected an HTTP judge")
        };
        assert_eq!(http.timeout, Duration::from_millis(500));
    }
}
