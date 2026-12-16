//! Google's Gemini Decision models over the Decisions API, the default judge.

use std::path::PathBuf;
use std::time::Duration;

use chauffeur_core::{Answer, Question, SystemOne, SystemOneError};
pub use chauffeur_judge_http::DEFAULT_TIMEOUT;
use chauffeur_judge_http::{HttpClient, HttpConfig};

pub const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";
pub const DEFAULT_MODEL: &str = "gemini-decision-2";

#[derive(Clone)]
pub struct GeminiConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub timeout: Duration,
    pub record: Option<PathBuf>,
}

impl GeminiConfig {
    /// `GEMINI_API_KEY` is required; returns `None` when it is unset.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let api_key = std::env::var("GEMINI_API_KEY")
            .ok()
            .filter(|key| !key.is_empty())?;

        Some(Self {
            base_url: std::env::var("GEMINI_BASE_URL").unwrap_or_else(|_| DEFAULT_BASE_URL.into()),
            api_key,
            model: std::env::var("GEMINI_DEFAULT_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into()),
            timeout: DEFAULT_TIMEOUT,
            record: std::env::var_os("CHAUFFEUR_RECORD_JUDGMENTS")
                .filter(|path| !path.is_empty())
                .map(PathBuf::from),
        })
    }
}

pub struct GeminiClient(HttpClient);

impl GeminiClient {
    /// Must be built outside an async runtime.
    pub fn new(config: GeminiConfig) -> Result<Self, String> {
        HttpClient::new_gemini(HttpConfig {
            base_url: config.base_url,
            api_key: config.api_key,
            model: config.model,
            timeout: config.timeout,
            record: config.record,
        })
        .map(Self)
    }
}

impl SystemOne for GeminiClient {
    fn name(&self) -> &str {
        self.0.name()
    }

    fn ask(&mut self, state: &str, questions: &[Question]) -> Result<Vec<Answer>, SystemOneError> {
        self.0.ask(state, questions)
    }

    fn ask_by(
        &mut self,
        state: &str,
        questions: &[Question],
        deadline: std::time::Instant,
    ) -> Result<Vec<Answer>, SystemOneError> {
        self.0.ask_by(state, questions, deadline)
    }
}
