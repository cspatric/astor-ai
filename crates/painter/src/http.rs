use std::sync::Arc;

use astor_protocol::{
    ErrorBody,
    painting::{Canvas, PaintEvent, PaintRequest, Shape},
};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use tokio::{sync::Mutex, sync::mpsc, task::spawn_blocking};
use tokio_stream::{StreamExt as _, wrappers::UnboundedReceiverStream};

use crate::engine::{Engine, Order};

/// The largest file that the runner gives, once it is written as text.
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

struct Studio {
    engine: Engine,
    /// Taken for as long as something is painted, and until its memory is free.
    easel: Mutex<()>,
}

type Shared = State<Arc<Studio>>;

pub fn router(engine: Engine) -> Router {
    Router::new()
        .route("/paint", post(paint))
        .route("/idle", get(idle))
        .route("/health", get(health))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(Arc::new(Studio { engine, easel: Mutex::default() }))
}

/// Why nothing is going to be painted, in words for the model that asked.
struct Refusal(StatusCode, String);

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (self.0, Json(ErrorBody { error: self.1 })).into_response()
    }
}

impl Studio {
    fn has_what_it_takes(&self, canvas: &Canvas) -> Result<(), Refusal> {
        let Some(file) = self.engine.missing(canvas) else { return Ok(()) };
        let reason = format!(
            "this cannot be painted on this computer, because {file} is missing. Do not try again: tell the user that \
             the files of the painter have to be downloaded."
        );
        Err(Refusal(StatusCode::SERVICE_UNAVAILABLE, reason))
    }

    /// Whoever leaves stops the work, and the next one waits for the memory.
    async fn paint(&self, order: &Order, told: &mpsc::UnboundedSender<PaintEvent>) {
        let _easel = self.easel.lock().await;
        let on_step = |done, of| drop(told.send(PaintEvent::Step { done, of }));
        let ending = match self.engine.paint(order, told.closed(), on_step).await {
            Ok(Some(picture)) => PaintEvent::Picture(picture),
            Ok(None) => return,
            Err(error) => {
                tracing::error!("the painting failed: {error:#}");
                PaintEvent::Failed(error.to_string())
            }
        };
        drop(told.send(ending));
    }
}

async fn paint(State(studio): Shared, Json(request): Json<PaintRequest>) -> Result<Response, Refusal> {
    studio.has_what_it_takes(&request.canvas)?;
    let order = spawn_blocking(|| Order::new(request)).await;
    let order = order.map_err(|error| Refusal(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let order = order.map_err(|reason| Refusal(StatusCode::BAD_REQUEST, reason.to_owned()))?;
    let (told, events) = mpsc::unbounded_channel();
    tokio::spawn(async move { studio.paint(&order, &told).await });
    let lines = UnboundedReceiverStream::new(events).map(|event| {
        serde_json::to_vec(&event).map(|mut line| {
            line.push(b'\n');
            line
        })
    });
    Ok(([(header::CONTENT_TYPE, "application/x-ndjson")], Body::from_stream(lines)).into_response())
}

/// Answers once nothing is being painted, and all the memory is free.
async fn idle(State(studio): Shared) -> StatusCode {
    drop(studio.easel.lock().await);
    StatusCode::NO_CONTENT
}

async fn health(State(studio): Shared) -> Result<&'static str, Refusal> {
    studio.has_what_it_takes(&Canvas::Blank(Shape::Square)).map(|()| "ok")
}

#[cfg(test)]
mod tests {
    use std::{path::Path, time::Duration};

    use axum::http::Request;
    use http_body_util::BodyExt as _;
    use tempfile::TempDir;
    use tokio::time::timeout;
    use tower::ServiceExt as _;

    use super::*;

    /// Everything but the program that paints.
    fn service() -> (Router, TempDir) {
        let models = tempfile::tempdir().unwrap();
        for file in ["create.gguf", "create-in-4-steps.safetensors", "encoder.gguf", "vae.safetensors", "edit.gguf"] {
            std::fs::write(models.path().join(file), "").unwrap();
        }
        let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pretend.sh");
        (router(Engine::new(program, models.path().to_owned())), models)
    }

    async fn ask(app: &Router, prompt: &str, canvas: Canvas) -> Response {
        let body = serde_json::to_vec(&PaintRequest { prompt: prompt.to_owned(), canvas }).unwrap();
        let request = Request::post("/paint").header(header::CONTENT_TYPE, "application/json");
        app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap()
    }

    async fn events(answer: Response) -> Vec<PaintEvent> {
        let body = answer.into_body().collect().await.unwrap().to_bytes();
        let lines = body.split(|byte| *byte == b'\n').filter(|line| !line.is_empty());
        lines.map(|line| serde_json::from_slice(line).unwrap()).collect()
    }

    async fn refusal(answer: Response) -> (StatusCode, String) {
        let status = answer.status();
        let body: ErrorBody = serde_json::from_slice(&answer.into_body().collect().await.unwrap().to_bytes()).unwrap();
        (status, body.error)
    }

    #[tokio::test]
    async fn a_picture_comes_after_its_steps() {
        let (app, _models) = service();
        let mut events = events(ask(&app, "A <lora:other:9> cat", Canvas::Blank(Shape::Wide)).await).await;
        let Some(PaintEvent::Picture(told)) = events.pop() else { panic!("{events:?}") };
        let told = String::from_utf8(told).unwrap();
        assert!(told.contains("/create.gguf") && told.contains("-W 1344 -H 768"), "{told}");
        assert!(told.ends_with("\nA  lora:other:9  cat <lora:create-in-4-steps:1>"), "{told}");
        assert!(!told.starts_with("A ") && told.matches("cat").count() == 1, "an argument is there for all to read");
        let steps = events.iter().map(|event| match event {
            PaintEvent::Step { done, of: 4 } => *done,
            other => panic!("{other:?}"),
        });
        let steps: Vec<u32> = steps.collect();
        assert!(steps.is_sorted() && steps.first() == Some(&0) && steps.last() == Some(&4), "{steps:?}");
    }

    #[tokio::test]
    async fn a_picture_is_changed_by_another_model() {
        let (app, models) = service();
        for file in ["edit-in-4-steps.safetensors", "encoder-vision.gguf"] {
            std::fs::write(models.path().join(file), "").unwrap();
        }
        let mut file = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(40, 30).write_to(&mut file, image::ImageFormat::Png).unwrap();
        let mut events = events(ask(&app, "Make it pink", Canvas::Picture(file.into_inner())).await).await;
        let Some(PaintEvent::Picture(told)) = events.pop() else { panic!("{events:?}") };
        let told = String::from_utf8(told).unwrap();
        for part in ["/edit.gguf", "--ref-image", "-W 1184 -H 880", "<lora:edit-in-4-steps:1>"] {
            assert!(told.contains(part), "{part}: {told}");
        }
    }

    #[tokio::test]
    async fn there_is_room_for_others_once_it_is_done_or_nobody_wants_it() {
        let (app, _models) = service();
        let idle = async |patience| {
            let request = Request::get("/idle").body(Body::empty()).unwrap();
            timeout(patience, app.clone().oneshot(request)).await.is_ok()
        };
        let mut painting = ask(&app, "slow", Canvas::Blank(Shape::Square)).await.into_body();
        assert!(painting.frame().await.is_some());
        assert!(!idle(Duration::from_millis(200)).await);
        drop(painting);
        assert!(idle(Duration::from_secs(10)).await, "it would go on for a minute");
    }

    #[tokio::test]
    async fn it_says_why_there_is_no_picture() {
        let (app, models) = service();
        let failed = events(ask(&app, "fail", Canvas::Blank(Shape::Tall)).await).await;
        assert!(matches!(failed.as_slice(), [PaintEvent::Step { done: 0, .. }, PaintEvent::Failed(_)]), "{failed:?}");
        let change = || ask(&app, "Make it pink", Canvas::Picture(b"<svg/>".to_vec()));
        let (status, reason) = refusal(change().await).await;
        assert!(status == StatusCode::SERVICE_UNAVAILABLE && reason.contains("edit-in-4-steps.safetensors is missing"));
        for file in ["edit-in-4-steps.safetensors", "encoder-vision.gguf"] {
            std::fs::write(models.path().join(file), "").unwrap();
        }
        assert_eq!(refusal(change().await).await.0, StatusCode::BAD_REQUEST);
    }
}
