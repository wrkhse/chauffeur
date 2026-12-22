//! Shared `/v1/systemone` transport for hosted decision judges, and Google's
//! Decisions API, which asks the same questions in another envelope.
//!
//! The engine redacts state and questions before calling a judge. Providers
//! supply only their name, endpoint, credentials and model defaults.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chauffeur_core::{
    Answer, AnswerValue, Question, QuestionKind, SystemOne, SystemOneError, validate_answers,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_RESPONSE_BYTES: usize = 262_144;

#[derive(Clone)]
pub struct HttpConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub timeout: Duration,
    /// Append every request and reply to this JSONL file, for replaying the
    /// same judgments against other System One models.
    pub record: Option<PathBuf>,
}

pub struct HttpClient {
    glide: bool,
    gemini: bool,
    plain_ids: bool,
    name: String,
    http: reqwest::blocking::Client,
    endpoint: String,
    api_key: String,
    model: String,
    record: Option<PathBuf>,
}

impl HttpClient {
    /// Build the blocking HTTP client. Must not run inside an async runtime.
    pub fn new(name: impl Into<String>, config: HttpConfig) -> Result<Self, String> {
        let name = name.into();
        let http = reqwest::blocking::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|error| format!("build {name} HTTP client: {error}"))?;

        Ok(Self {
            glide: false,
            gemini: false,
            plain_ids: false,
            name,
            http,
            endpoint: format!("{}/v1/systemone", config.base_url.trim_end_matches('/')),
            api_key: config.api_key,
            model: config.model,
            record: config.record,
        })
    }

    /// Fastino's System One dialect: no provider storage and weighted Score
    /// values read from `expected_level`, never the winning index `score`.
    pub fn new_glide(config: HttpConfig) -> Result<Self, String> {
        let mut client = Self::new("glide", config)?;
        client.glide = true;
        Ok(client)
    }

    /// Google's Decisions API: `POST /v1beta/decisions` with the state as `input`
    /// and an `x-goog-api-key` header. Its question IDs must match
    /// `[A-Za-z0-9_-]{1,64}`, so each is sent as `q0`, `q1`, … and named back.
    pub fn new_gemini(config: HttpConfig) -> Result<Self, String> {
        let base_url = config.base_url.trim_end_matches('/').to_string();
        let mut client = Self::new("gemini", config)?;
        client.gemini = true;
        client.endpoint = format!("{base_url}/v1beta/decisions");
        Ok(client)
    }

    /// OpenCode's `/v1/systemone`, which serves several providers' models. Its
    /// Gemini ones refuse the question IDs Google does, so they are sent as
    /// `q0`, `q1`, … and named back.
    pub fn new_opencode(config: HttpConfig) -> Result<Self, String> {
        let mut client = Self::new("opencode", config)?;
        client.plain_ids = true;
        Ok(client)
    }

    /// The same client under another name, as its errors and recordings say.
    #[must_use]
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn call(&self, body: &Value, timeout: Option<Duration>) -> Result<Vec<Answer>, SystemOneError> {
        let mut request = self.http.post(&self.endpoint);
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        request = if self.gemini {
            request.header("x-goog-api-key", &self.api_key)
        } else {
            request.bearer_auth(&self.api_key)
        };
        let response = request
            .json(body)
            .send()
            .map_err(|error| SystemOneError(format!("{} request: {error}", self.name)))?;
        let status = response.status();
        let mut bytes = Vec::new();
        response
            .take((MAX_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| SystemOneError(format!("{} response: {error}", self.name)))?;

        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(SystemOneError(format!(
                "{} response exceeds {MAX_RESPONSE_BYTES} bytes",
                self.name
            )));
        }
        if !status.is_success() {
            return Err(SystemOneError(format!(
                "{} returned HTTP {status}{}",
                self.name,
                error_type(&bytes)
            )));
        }

        parse_answers(&self.name, &bytes, self.glide)
    }
}

/// Append one judgment to `path` as a JSONL line. Best effort: a recording that
/// cannot be written never fails a judgment.
fn record(
    path: Option<&Path>,
    provider: &str,
    body: &Value,
    result: &Result<Vec<Answer>, SystemOneError>,
    elapsed: Duration,
) {
    let Some(path) = path else { return };
    let outcome = match result {
        Ok(answers) => json!({ "answers": answers_json(answers) }),
        Err(error) => json!({ "error": error.0 }),
    };
    let line = json!({
        "provider": provider,
        "at_ms": SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis()),
        "elapsed_ms": elapsed.as_millis(),
        "request": body,
        "reply": outcome,
    });
    let written = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()));

    if let Err(error) = written {
        eprintln!("chauffeur: record judgment to {}: {error}", path.display());
    }
}

/// The provider's own reason, when it names one this file knows: `: 400 Bad
/// Request: max_tokens_exceeded`. The list is an allowlist read off a live
/// API, because a reply is never echoed otherwise: its text carries the
/// context that was judged. Add a name here once a provider is seen to send it.
fn error_type(bytes: &[u8]) -> String {
    const KNOWN: &[&str] = &[
        "max_tokens_exceeded",
        "context_length_exceeded",
        // Google's canonical statuses, in `{"error": {"status": ...}}`.
        "INVALID_ARGUMENT",
        "UNAUTHENTICATED",
        "PERMISSION_DENIED",
        "RESOURCE_EXHAUSTED",
        "UNAVAILABLE",
        // OpenCode's, in `{"error": {"type": ...}}`.
        "authentication_error",
        "EntitlementError",
        "invalid_request_error",
    ];

    let body = serde_json::from_slice::<Value>(bytes).ok();
    let named = body
        .as_ref()
        .and_then(|body| {
            body.get("detail")
                .and_then(|detail| detail.get("error_type"))
                .or_else(|| body.get("error_type"))
                .or_else(|| body.get("error").and_then(|error| error.get("status")))
                .or_else(|| body.get("error").and_then(|error| error.get("type")))
                .and_then(Value::as_str)
        })
        .filter(|reason| KNOWN.contains(reason));

    named.map_or_else(String::new, |reason| format!(": {reason}"))
}

fn answers_json(answers: &[Answer]) -> Value {
    let answers: Map<String, Value> = answers
        .iter()
        .map(|answer| {
            let mut wire = match &answer.value {
                AnswerValue::Choice(choice) => json!({ "type": "choice", "choice": choice }),
                AnswerValue::Score(score) => json!({ "type": "score", "score": score }),
                AnswerValue::Noul(probability) => json!({ "type": "noul", "noul": probability }),
            };
            if let Some(confidence) = answer.confidence {
                wire["confidence"] = json!(confidence);
            }
            (answer.id.clone(), wire)
        })
        .collect();

    Value::Object(answers)
}

impl SystemOne for HttpClient {
    fn name(&self) -> &str {
        &self.name
    }

    fn ask(&mut self, state: &str, questions: &[Question]) -> Result<Vec<Answer>, SystemOneError> {
        self.ask_within(state, questions, None)
    }

    fn ask_by(
        &mut self,
        state: &str,
        questions: &[Question],
        deadline: Instant,
    ) -> Result<Vec<Answer>, SystemOneError> {
        let remaining = deadline.saturating_duration_since(Instant::now());

        if remaining.is_zero() {
            return Err(SystemOneError(format!("{} deadline passed", self.name)));
        }
        self.ask_within(state, questions, Some(remaining))
    }
}

impl HttpClient {
    /// The client's own timeout still applies; `timeout` can only shorten it.
    fn ask_within(
        &self,
        state: &str,
        questions: &[Question],
        timeout: Option<Duration>,
    ) -> Result<Vec<Answer>, SystemOneError> {
        let mut body = request_body(&self.model, state, questions);
        if self.glide {
            body["store"] = json!(false);
        }
        let started = Instant::now();
        let result = if self.gemini {
            self.call(&gemini_body(&body, questions), timeout)
                .map(|answers| named_back(answers, questions))
        } else if self.plain_ids {
            self.call(&opencode_body(&body, questions), timeout)
                .map(|answers| named_back(answers, questions))
        } else {
            self.call(&body, timeout)
        }
        .and_then(|answers| {
            validate_answers(questions, &answers)?;
            Ok(answers)
        });

        record(
            self.record.as_deref(),
            &self.name,
            &body,
            &result,
            started.elapsed(),
        );

        result
    }
}

/// The Decisions API's body: `input` for `state`, and each question renamed `q{index}`.
fn gemini_body(body: &Value, questions: &[Question]) -> Value {
    json!({ "model": body["model"], "input": body["state"], "questions": renamed(body, questions) })
}

/// The `/v1/systemone` body with each question renamed `q{index}`.
fn opencode_body(body: &Value, questions: &[Question]) -> Value {
    json!({ "model": body["model"], "state": body["state"], "questions": renamed(body, questions) })
}

fn renamed(body: &Value, questions: &[Question]) -> Map<String, Value> {
    questions
        .iter()
        .enumerate()
        .map(|(index, question)| (format!("q{index}"), body["questions"][&question.id].clone()))
        .collect()
}

/// Give each `q{index}` answer its question's own ID; unknown IDs stay as sent,
/// so validation rejects them.
fn named_back(answers: Vec<Answer>, questions: &[Question]) -> Vec<Answer> {
    answers
        .into_iter()
        .map(|mut answer| {
            let original = answer
                .id
                .strip_prefix('q')
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| questions.get(index));
            if let Some(question) = original {
                answer.id.clone_from(&question.id);
            }
            answer
        })
        .collect()
}

/// The `/v1/systemone` request: the model, the state and the typed questions.
fn request_body(model: &str, state: &str, questions: &[Question]) -> Value {
    let questions: Map<String, Value> = questions
        .iter()
        .map(|question| (question.id.clone(), question_json(question)))
        .collect();

    json!({ "model": model, "state": state, "questions": questions })
}

fn question_json(question: &Question) -> Value {
    match &question.kind {
        QuestionKind::Choice { options } => {
            let criteria: Map<String, Value> = options
                .iter()
                .map(|option| {
                    (
                        option.value.clone(),
                        Value::String(option.description.clone()),
                    )
                })
                .collect();

            json!({ "type": "choice", "instructions": question.instructions, "criteria": criteria })
        }
        QuestionKind::Score { levels } => {
            json!({ "type": "score", "instructions": question.instructions, "criteria": levels })
        }
        QuestionKind::Noul => json!({ "type": "noul", "instructions": question.instructions }),
    }
}

#[derive(Deserialize)]
struct Response {
    answers: HashMap<String, WireAnswer>,
}

#[derive(Deserialize)]
struct WireAnswer {
    #[serde(rename = "type")]
    kind: String,
    choice: Option<String>,
    score: Option<f32>,
    expected_level: Option<f32>,
    noul: Option<f32>,
    confidence: Option<f32>,
}

/// Read a `{"answers": {...}}` reply. GLiDE's Score answers are its
/// `expected_level`.
///
/// # Errors
/// A reply that does not decode, or an answer missing its typed value.
fn parse_answers(name: &str, bytes: &[u8], glide: bool) -> Result<Vec<Answer>, SystemOneError> {
    let response: Response = serde_json::from_slice(bytes)
        .map_err(|error| SystemOneError(format!("decode {name} response: {error}")))?;

    response
        .answers
        .into_iter()
        .map(|(id, wire)| {
            let score = if glide && wire.kind == "score" {
                wire.expected_level
            } else {
                wire.score
            };
            let value = match (wire.kind.as_str(), wire.choice, score, wire.noul) {
                ("choice", Some(choice), None, None) => AnswerValue::Choice(choice),
                ("score", None, Some(score), None) => AnswerValue::Score(score),
                ("noul", None, None, Some(probability)) => AnswerValue::Noul(probability),
                (kind, ..) => {
                    return Err(SystemOneError(format!(
                        "{name} answer {id}: malformed {kind} value"
                    )));
                }
            };

            Ok(Answer {
                id,
                value,
                confidence: wire.confidence,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chauffeur_core::Facts;

    fn question(id: &str) -> Question {
        Question {
            id: id.into(),
            instructions: "Needed?".into(),
            kind: QuestionKind::Noul,
            facts: Facts::new(),
            second_opinion: Default::default(),
        }
    }

    #[test]
    fn gemini_gets_input_and_plain_question_ids_and_answers_are_named_back() {
        let questions = [question("skill-exposure/twitter-cli"), question("rules/x")];
        let body = gemini_body(
            &request_body("gemini-decision-2", "state", &questions),
            &questions,
        );

        assert_eq!(body["input"], "state");
        assert!(body.get("state").is_none());
        assert_eq!(body["model"], "gemini-decision-2");
        assert_eq!(body["questions"]["q0"]["type"], "noul");
        assert_eq!(body["questions"].as_object().unwrap().len(), 2);

        let reply = br#"{"answers":{"q1":{"type":"noul","noul":0.1},"q0":{"type":"noul","noul":0.9,"confidence":0.9}},"usage":{"total_tokens":10}}"#;
        let answers = named_back(parse_answers("gemini", reply, false).unwrap(), &questions);
        let mut ids: Vec<_> = answers.iter().map(|answer| answer.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["rules/x", "skill-exposure/twitter-cli"]);
        assert!(validate_answers(&questions, &answers).is_ok());

        let stray = named_back(
            parse_answers(
                "gemini",
                br#"{"answers":{"q7":{"type":"noul","noul":0.9}}}"#,
                false,
            )
            .unwrap(),
            &questions,
        );
        assert_eq!(stray[0].id, "q7");
    }

    #[test]
    fn opencode_gets_state_and_plain_question_ids() {
        let questions = [question("event-gate/show")];
        let body = opencode_body(
            &request_body("gemini-decision-2", "state", &questions),
            &questions,
        );

        assert_eq!(body["state"], "state");
        assert_eq!(body["model"], "gemini-decision-2");
        assert_eq!(body["questions"]["q0"]["type"], "noul");
        assert_eq!(body["questions"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn google_statuses_are_named_and_nothing_else_is_echoed() {
        let body = br#"{"error":{"code":429,"message":"quota for user text","status":"RESOURCE_EXHAUSTED"}}"#;
        assert_eq!(error_type(body), ": RESOURCE_EXHAUSTED");
        assert_eq!(error_type(br#"{"error":{"status":"the judged text"}}"#), "");
    }

    #[test]
    fn opencode_go_says_a_bad_key_from_a_missing_subscription() {
        let bad_key =
            br#"{"error":{"type":"authentication_error","message":"Invalid credential"}}"#;
        assert_eq!(error_type(bad_key), ": authentication_error");
        let no_plan = br#"{"type":"error","error":{"type":"EntitlementError","message":"OpenCode Go subscription required."}}"#;
        assert_eq!(error_type(no_plan), ": EntitlementError");
        assert_eq!(error_type(br#"{"error":{"type":"the judged text"}}"#), "");
    }
}
