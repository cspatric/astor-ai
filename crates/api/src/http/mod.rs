//! The API that pages and other programs use. Handlers only translate: what
//! happens is decided in `astor_core`.

mod audio;
mod changes;
mod conversations;
mod error;
mod events;
mod extract;
mod files;
mod guard;
mod guardrails;
mod health;
mod memories;
mod messages;
mod models;
mod preview;
mod runs;
mod system;

use std::sync::Arc;

use astor_core::{
    conversations::ConversationService,
    domain::tools::ToolRegistry,
    gateway::ModelGateway,
    memory::MemoryEngine,
    ports::{
        Changes, Conversations, Files, GuardrailLog, Health, Jobs, Judge, LanguageModel, Memories, Messages, Painter,
        Resources, RunLog, Runs, SettingsStore, Signals, Web, Workspace,
    },
    recall::Recall,
};
use axum::{
    Router,
    extract::{DefaultBodyLimit, MatchedPath, Request},
    http::{HeaderName, HeaderValue, Request as HttpRequest},
    middleware,
    routing::{get, patch, post},
};
use tokio_util::sync::CancellationToken;
use tower_http::{
    ServiceBuilderExt as _,
    request_id::{MakeRequestId, RequestId},
    trace::TraceLayer,
};
use tracing::{Span, field};
use uuid::Uuid;

pub use guard::AllowedHosts;

use crate::adapters::Speech;

/// As the Messages API calls it.
const REQUEST_ID: HeaderName = HeaderName::from_static("request-id");
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// What the handlers need. They read straight from the ports; whatever changes
/// something goes through `service` or `memory`, which know the rules.
pub struct App {
    pub service: ConversationService,
    pub memory: Arc<MemoryEngine>,
    pub recall: Arc<Recall>,
    pub conversations: Arc<dyn Conversations>,
    pub messages: Arc<dyn Messages>,
    pub files: Arc<dyn Files>,
    pub runs: Arc<dyn Runs>,
    pub changes: Arc<dyn Changes>,
    pub memories: Arc<dyn Memories>,
    pub settings: Arc<dyn SettingsStore>,
    pub log: Arc<dyn RunLog>,
    pub guardrail_log: Arc<dyn GuardrailLog>,
    pub jobs: Arc<dyn Jobs>,
    pub health: Arc<dyn Health>,
    pub signals: Arc<dyn Signals>,
    /// Answers, behind the guardrails, and with pictures put within its reach.
    pub model: Arc<dyn LanguageModel>,
    pub judge: Arc<dyn Judge>,
    /// Tells which models there are.
    pub gateway: Arc<ModelGateway>,
    pub tools: Arc<ToolRegistry>,
    pub workspace: Arc<dyn Workspace>,
    pub resources: Arc<dyn Resources>,
    /// Listens and speaks. Everything else works without it.
    pub speech: Option<Speech>,
    /// The internet, if there is a way to it.
    pub web: Option<Arc<dyn Web>>,
    pub painter: Option<Arc<dyn Painter>>,
    /// Ends the event streams, which would otherwise hold the shutdown.
    pub closing: CancellationToken,
}

pub fn router(app: Arc<App>, hosts: AllowedHosts) -> Router {
    let api = Router::new()
        .route("/v1/messages", post(messages::create))
        .route("/v1/messages/count_tokens", post(messages::count))
        .route("/v1/models", get(models::list))
        .route("/v1/models/unload", post(models::unload))
        // Some have a slash in the name.
        .route("/v1/models/{*id}", get(models::show))
        .route("/v1/providers", get(models::providers))
        .route("/v1/tools", get(models::tools))
        .route("/v1/conversations", get(conversations::list).post(conversations::create))
        .route("/v1/conversations/warm-up", post(conversations::warm_up_new))
        .route(
            "/v1/conversations/{id}",
            get(conversations::show).patch(conversations::update).delete(conversations::delete),
        )
        .route("/v1/conversations/{id}/messages", post(conversations::send))
        .route("/v1/conversations/{id}/runs", post(conversations::answer_again))
        .route("/v1/conversations/{id}/compact", post(conversations::compact))
        .route("/v1/conversations/{id}/warm-up", post(conversations::warm_up).delete(conversations::cool_down))
        .route("/v1/conversations/{id}/changes", get(changes::list))
        .route("/v1/conversations/{id}/file", get(conversations::file))
        .route("/v1/conversations/{id}/export", get(conversations::export))
        .route("/v1/files", post(files::upload))
        .route("/v1/files/{id}", get(files::show))
        .route("/v1/files/{id}/content", get(files::content))
        .route("/v1/runs/{id}/events", get(runs::events))
        .route("/v1/runs/{id}/cancel", post(runs::cancel))
        .route("/v1/runs/{id}/approvals/{tool_use_id}", post(runs::decide))
        .route("/v1/changes/{id}", get(changes::show))
        .route("/v1/changes/{id}/revert", post(changes::revert))
        .route("/v1/workspaces", get(system::folders))
        .route("/v1/workspaces/files", get(system::files))
        .route("/v1/settings", get(system::settings).put(system::save_settings))
        .route("/v1/guardrails", get(guardrails::show))
        .route("/v1/guardrails/events", get(guardrails::events).delete(guardrails::forget_events))
        .route("/v1/memories", get(memories::list).post(memories::create).delete(memories::forget_all))
        .route("/v1/memories/{id}", patch(memories::update).delete(memories::forget))
        .route("/v1/audio/transcriptions", post(audio::transcribe))
        .route("/v1/audio/transcribers", get(audio::transcribers))
        .route("/v1/audio/speech", post(audio::speak))
        .route("/v1/audio/voices", get(audio::voices))
        .route("/v1/audio/listen", get(audio::listen))
        .route("/v1/events", get(events::feed))
        .route("/v1/status", get(system::status))
        .route("/v1/system/resources", get(system::resources))
        .layer(middleware::from_fn(guard::same_origin));
    let router = api
        .route("/preview/stage", get(preview::stage))
        .route("/preview/{token}/{*path}", get(preview::show))
        .fallback(error::unknown_route)
        .method_not_allowed_fallback(error::wrong_method)
        .layer(middleware::from_fn_with_state(hosts, guard::known_host))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .merge(health::routes())
        .with_state(app);
    // Each request has an id, in the log and in the answer.
    let layers = tower::ServiceBuilder::new()
        .set_request_id(REQUEST_ID, NewRequestId)
        .layer(TraceLayer::new_for_http().make_span_with(span))
        .propagate_request_id(REQUEST_ID)
        .layer(middleware::from_fn(error::sign));
    router.layer(layers)
}

#[derive(Clone)]
struct NewRequestId;

impl MakeRequestId for NewRequestId {
    fn make_request_id<B>(&mut self, _: &HttpRequest<B>) -> Option<RequestId> {
        HeaderValue::try_from(format!("req_{}", Uuid::now_v7().simple())).ok().map(RequestId::new)
    }
}

fn span(request: &Request) -> Span {
    let id = request.extensions().get::<RequestId>().and_then(error::name);
    // As it was declared: the address of a preview has its secret in it.
    let route = request.extensions().get::<MatchedPath>().map(MatchedPath::as_str);
    tracing::info_span!("request", id = id.map(field::display), method = %request.method(), route)
}

/// A process that only does jobs still needs health checks.
pub fn health_router(app: Arc<App>) -> Router {
    health::routes().with_state(app)
}
