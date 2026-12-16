//! Thin HTTP host for the Chauffeur engine.

mod audit;
mod backstop;
mod engine;
mod escalation;
mod judge;
mod judges;
mod learned;
mod lexical;
mod ranking;
mod reasoning;
mod scheduler;
mod skills;
mod sourcefed;
mod texts;
mod workers;

#[cfg(test)]
mod completion_review;

pub use engine::EngineOptions;
pub use judge::{JudgeConfig, SystemOneFactory};
pub use ranking::Ranking;
pub use scheduler::{EngineHandle, SystemTwoFactory};

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chauffeur_capability_rules::Rulebook;
use chauffeur_core::{
    DaemonRequest, DaemonResponse, Effect, METHOD_HEALTH, METHOD_RULEBOOKS, METHOD_SHUTDOWN,
    METHOD_SIGNAL, METHOD_SKILL_ACCEPT, METHOD_SKILLS, METHOD_TEXTS, Reloading, RulebooksResult,
    SignalParams, SignalResult, SkillAcceptParams, Watch,
};
pub use chauffeur_plugin_sourcefed::SourcefedConfig;
use serde_json::json;
use texts::HostTexts;

pub const DEFAULT_PORT: u16 = 18_790;

#[derive(Clone)]
struct AppState {
    engine: EngineHandle,
    token: Option<String>,
    /// The shipped rulebooks, reloaded when their folder changes; each
    /// request adds the workspace's own. `None` when rules are disabled.
    rulebooks: Option<Arc<Mutex<Reloading<Vec<Rulebook>>>>>,
    /// The wording each host shows the agent, reloaded when your file changes.
    texts: Arc<Mutex<HostTexts>>,
    skills: skills::SkillCatalog,
    /// Orders each prompt's skills by meaning before the engine judges it.
    ranker: ranking::Ranker,
    /// Raised by the `shutdown` method; the server stops once requests finish.
    shutdown: Arc<tokio::sync::Notify>,
    /// The service manager that runs this daemon, from `CHAUFFEUR_MANAGED`.
    managed: Option<String>,
}

/// The daemon's version, which the host compares with its own.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The `health` reply: the version, and the service manager that restarts this
/// daemon when it stops, so a host replacing it waits instead of starting its own.
fn health(managed: Option<&str>) -> serde_json::Value {
    let mut reply = json!({ "ok": true, "version": VERSION });

    if let Some(managed) = managed {
        reply["managed"] = json!(managed);
    }

    reply
}

/// The texts of the host named in `params.host`.
fn host_texts(state: &AppState, params: &serde_json::Value) -> Result<serde_json::Value, String> {
    let host = params["host"].as_str().ok_or("texts needs params.host")?;

    state
        .texts
        .lock()
        .map_err(|_| "texts lock poisoned".to_string())?
        .current(host)
}

/// The rulebooks offered in the request's `workspace`, or none when rules
/// are disabled.
fn offered(state: &AppState, params: &serde_json::Value) -> Result<serde_json::Value, String> {
    let Some(rulebooks) = &state.rulebooks else {
        return serde_json::to_value(RulebooksResult::default()).map_err(|error| error.to_string());
    };
    let shipped = rulebooks
        .lock()
        .map_err(|_| "rulebooks lock poisoned".to_string())?
        .current()
        .clone();
    let workspace = params["workspace"].as_str().unwrap_or_default();
    let offered = engine::rulebooks(&shipped, workspace)?;

    serde_json::to_value(offered).map_err(|error| error.to_string())
}

pub struct DaemonOptions {
    pub address: SocketAddr,
    pub token: Option<String>,
    pub config_dir: PathBuf,
    pub skills_dir: PathBuf,
    pub idle_reminders: bool,
    /// sourcefed's daemon, unless `CHAUFFEUR_SOURCEFED=off`.
    pub sourcefed: Option<SourcefedConfig>,
    /// Capability IDs left out, from `CHAUFFEUR_DISABLE=skill-exposure,rules`.
    pub disabled: Vec<String>,
    pub state_file: Option<PathBuf>,
    pub audit_file: Option<PathBuf>,
    /// How skills are ranked: `CHAUFFEUR_RANKING` is `bm25` (the default),
    /// `embeddings` (the loopback service at `CHAUFFEUR_EMBEDDINGS`,
    /// EmbeddingGemma's port by default), or `off`.
    pub ranking: Ranking,
    /// The service manager that restarts this daemon, such as `brew`, from
    /// `CHAUFFEUR_MANAGED`; `None` when a host started it.
    pub managed: Option<String>,
}

impl DaemonOptions {
    pub fn from_env(address: SocketAddr) -> Result<Self, String> {
        let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
        let state = state_dir(Path::new(&home))?;
        let config_dir = std::env::var_os("CHAUFFEUR_CONFIG_DIR").map_or_else(
            || PathBuf::from(&home).join(".config/chauffeur"),
            PathBuf::from,
        );
        // Usually a symlink to this repo's `skills/` folder.
        let skills_dir = std::env::var_os("CHAUFFEUR_SKILLS_DIR")
            .map_or_else(|| config_dir.join("skills"), PathBuf::from);

        Ok(Self {
            address,
            token: std::env::var("CHAUFFEUR_DAEMON_TOKEN").ok(),
            config_dir,
            skills_dir,
            idle_reminders: std::env::var("CHAUFFEUR_IDLE_STEERING")
                .is_ok_and(|value| value == "true"),
            sourcefed: std::env::var("CHAUFFEUR_SOURCEFED")
                .map_or(true, |value| value != "off")
                .then(SourcefedConfig::from_env),
            disabled: std::env::var("CHAUFFEUR_DISABLE")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect(),
            state_file: Some(state.join("state.json")),
            audit_file: Some(state.join("audit.jsonl")),
            ranking: ranking_from_env()?,
            managed: std::env::var("CHAUFFEUR_MANAGED")
                .ok()
                .filter(|manager| !manager.trim().is_empty()),
        })
    }
}

pub async fn serve(options: DaemonOptions) -> Result<(), String> {
    let address = options.address;
    let system_two = reasoning::factory(&options.config_dir)?;
    let mut judge = JudgeConfig::load(&options.config_dir)?;

    if let Some(profile) = judge.review_profile() {
        reasoning::require_profile(&options.config_dir, profile)?;
        judge = judge.with_review(system_two.clone());
    }

    // Without rules, no rulebook can run, so none is offered.
    let rulebooks = if options.disabled.iter().any(|id| id == "rules") {
        None
    } else {
        let folder = options.skills_dir.join("rulebooks");
        let shipped = engine::shipped_rulebooks(&options.skills_dir)?;
        let skills_dir = options.skills_dir.clone();

        Some(Arc::new(Mutex::new(Reloading::new(
            "rulebooks",
            shipped,
            Watch::new(vec![folder]),
            Box::new(move |_| engine::shipped_rulebooks(&skills_dir)),
        ))))
    };
    let texts = Arc::new(Mutex::new(HostTexts::load(&options.config_dir)?));
    let ranker = ranking::Ranker::new(
        &options.ranking,
        options
            .state_file
            .as_ref()
            .and_then(|path| path.parent())
            .map(|state| state.join("skill-vectors.json")),
    )?;
    let skill_config = options.config_dir.join("skill-sources.json");
    let skill_cache = options
        .state_file
        .as_ref()
        .and_then(|path| path.parent())
        .unwrap_or(&options.config_dir)
        .join("skill-cache");
    let engine = EngineHandle::spawn(EngineOptions {
        config_dir: options.config_dir,
        skills_dir: options.skills_dir,
        judge,
        system_two: Some(system_two),
        idle_reminders: options.idle_reminders,
        sourcefed: options.sourcefed,
        disabled: options.disabled,
        state_file: options.state_file,
        audit_file: options.audit_file,
    })
    .await?;
    let shutdown = Arc::new(tokio::sync::Notify::new());
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|error| format!("bind daemon to {address}: {error}"))?;
    let skill_worker = skills::SkillWorker::start(skill_config, skill_cache, engine.clone())?;
    let state = AppState {
        engine,
        token: options.token,
        rulebooks,
        texts,
        skills: skill_worker.catalog.clone(),
        ranker,
        shutdown: Arc::clone(&shutdown),
        managed: options.managed,
    };
    let app = Router::new()
        // A permission request quotes up to eight whole user messages.
        .route("/rpc", post(rpc).layer(DefaultBodyLimit::max(1024 * 1024)))
        .route(
            "/integrations/sourcefed",
            post(sourcefed_event).layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .with_state(state);

    let result = axum::serve(listener, app)
        .with_graceful_shutdown(async move { shutdown.notified().await })
        .await
        .map_err(|error| format!("serve daemon: {error}"));

    skill_worker.finish().await?;

    result
}

async fn rpc(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<DaemonRequest>,
) -> Response {
    if !authorized(&headers, state.token.as_deref()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let id = request.id;
    let result = match request.method.as_str() {
        METHOD_HEALTH => Ok(health(state.managed.as_deref())),
        METHOD_SHUTDOWN => {
            // A stored permit: the server stops even if it is not yet waiting.
            state.shutdown.notify_one();

            Ok(json!({ "ok": true }))
        }
        METHOD_SIGNAL => signal(&state, request.params).await,
        METHOD_RULEBOOKS => offered(&state, &request.params),
        METHOD_TEXTS => host_texts(&state, &request.params),
        METHOD_SKILLS => match state.skills.current().await {
            Ok(catalog) => {
                serde_json::to_value(catalog.as_ref()).map_err(|error| error.to_string())
            }
            Err(error) => Err(error),
        },
        METHOD_SKILL_ACCEPT => match serde_json::from_value::<SkillAcceptParams>(request.params) {
            Ok(params) => state.skills.accept(params.id).await.and_then(|accepted| {
                serde_json::to_value(accepted).map_err(|error| error.to_string())
            }),
            Err(error) => Err(format!("invalid params: {error}")),
        },
        method => Err(format!("unknown method {method}")),
    };
    let (status, response) = match result {
        Ok(value) => (
            StatusCode::OK,
            DaemonResponse {
                id,
                result: Some(value),
                error: None,
            },
        ),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            DaemonResponse {
                id,
                result: None,
                error: Some(error),
            },
        ),
    };

    (status, Json(response)).into_response()
}

/// sourcefed asks whether a monitor event reaches its session. The event also
/// informs later judgments; a failed engine delivers, as sourcefed does.
async fn sourcefed_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(event): Json<sourcefed::ForwardedEvent>,
) -> Response {
    if !authorized(&headers, state.token.as_deref()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());

    match state.engine.ingest(event.into_signal(at)).await {
        Ok(effects) => {
            let withheld = effects
                .iter()
                .any(|effect| matches!(effect, Effect::Gate { deliver: false, .. }));

            (StatusCode::OK, Json(json!({ "deliver": !withheld }))).into_response()
        }
        Err(error) => (
            StatusCode::OK,
            Json(json!({ "deliver": true, "error": error })),
        )
            .into_response(),
    }
}

/// The engine's effects, after fetching the files of any remote skill they attach.
async fn signal(state: &AppState, params: serde_json::Value) -> Result<serde_json::Value, String> {
    let effects = judge(&state.engine, &state.ranker, params).await?;

    state.skills.prepare(&effects).await;

    serde_json::to_value(SignalResult { effects }).map_err(|error| error.to_string())
}

/// The effects of the signal in `params`, its skills ranked first, judged
/// within its host budget.
async fn judge(
    engine: &EngineHandle,
    ranker: &ranking::Ranker,
    params: serde_json::Value,
) -> Result<Vec<Effect>, String> {
    let SignalParams {
        mut signal,
        deadline_ms,
        ..
    } = serde_json::from_value(params).map_err(|error| format!("invalid params: {error}"))?;

    ranker.rank(&mut signal).await;
    engine.ingest_with_deadline(signal, deadline_ms).await
}

fn authorized(headers: &HeaderMap, token: Option<&str>) -> bool {
    let Some(token) = token else {
        return true;
    };

    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == format!("Bearer {token}"))
}

/// `CHAUFFEUR_STATE_DIR`, else `$XDG_STATE_HOME/chauffeur`, else
/// `~/.local/state/chauffeur`; created if missing.
/// `CHAUFFEUR_RANKING`: `bm25` unless set; `embeddings` uses the service at
/// `CHAUFFEUR_EMBEDDINGS`, EmbeddingGemma's port by default.
fn ranking_from_env() -> Result<Ranking, String> {
    match std::env::var("CHAUFFEUR_RANKING").as_deref() {
        Err(_) | Ok("bm25") => Ok(Ranking::Bm25),
        Ok("off") => Ok(Ranking::Off),
        Ok("embeddings") => Ok(Ranking::Embeddings(
            std::env::var("CHAUFFEUR_EMBEDDINGS")
                .unwrap_or_else(|_| "http://127.0.0.1:18791".into()),
        )),
        Ok(other) => Err(format!(
            "CHAUFFEUR_RANKING is {other}; use bm25, embeddings, or off"
        )),
    }
}

fn state_dir(home: &Path) -> Result<PathBuf, String> {
    let dir = std::env::var_os("CHAUFFEUR_STATE_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("XDG_STATE_HOME").map(|base| PathBuf::from(base).join("chauffeur"))
        })
        .unwrap_or_else(|| home.join(".local/state/chauffeur"));

    std::fs::create_dir_all(&dir).map_err(|error| format!("create {}: {error}", dir.display()))?;

    Ok(dir)
}
