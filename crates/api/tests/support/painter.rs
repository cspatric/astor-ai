//! A painter that needs no graphics card, and remembers what it was asked.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use astor_protocol::{
    ErrorBody,
    painting::{PaintEvent, PaintRequest},
};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use tokio::sync::{RwLock, mpsc};
use tokio_stream::{StreamExt as _, wrappers::UnboundedReceiverStream};

/// The start of every PNG. Nobody looks at the rest.
pub const PICTURE: &[u8] = b"\x89PNG\r\n\x1a\n\0painted";

pub enum Will {
    Paint,
    Fail,
    Refuse(&'static str),
    /// It does the first step, and never the second.
    Hang,
}

#[derive(Default)]
pub struct Painter {
    pub will: Mutex<VecDeque<Will>>,
    asked: Mutex<Vec<PaintRequest>>,
    /// Taken by whoever paints, here or for another process.
    pub easel: Arc<RwLock<()>>,
}

type Shared = State<Arc<Painter>>;

impl Painter {
    pub async fn open() -> (Arc<Self>, String) {
        let painter = Arc::new(Self::default());
        let router = Router::new()
            .route("/health", get(async || "ok"))
            .route("/idle", get(async |State(painter): Shared| drop(painter.easel.read().await)))
            .route("/paint", post(paint))
            .with_state(painter.clone());
        (painter, super::serve(router).await)
    }

    /// Without being told, it paints.
    pub fn will(&self, next: Will) {
        self.will.lock().unwrap().push_back(next);
    }

    pub fn asked(&self) -> Vec<PaintRequest> {
        self.asked.lock().unwrap().clone()
    }
}

async fn paint(State(painter): Shared, Json(request): Json<PaintRequest>) -> Response {
    painter.asked.lock().unwrap().push(request);
    let next = painter.will.lock().unwrap().pop_front().unwrap_or(Will::Paint);
    if let Will::Refuse(reason) = next {
        return (StatusCode::BAD_REQUEST, Json(ErrorBody { error: reason.to_owned() })).into_response();
    }
    let easel = painter.easel.clone().try_write_owned().expect("one picture at a time");
    let (told, events) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let _easel = easel;
        let step = |done| PaintEvent::Step { done, of: 4 };
        let ending = match next {
            Will::Hang => {
                told.send(step(1)).unwrap();
                return told.closed().await;
            }
            Will::Fail => PaintEvent::Failed("out of memory".to_owned()),
            Will::Paint | Will::Refuse(_) => PaintEvent::Picture(PICTURE.to_vec()),
        };
        (0..=4).for_each(|done| drop(told.send(step(done))));
        drop(told.send(ending));
    });
    let line = |event| Ok::<_, serde_json::Error>(Bytes::from(serde_json::to_string(&event)? + "\n"));
    Body::from_stream(UnboundedReceiverStream::new(events).map(line)).into_response()
}
