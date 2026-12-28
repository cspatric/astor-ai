//! What changed anywhere, for pages to refresh what they show.

use std::{convert::Infallible, sync::Arc, time::Duration};

use astor_core::ports::{Signal, Subscription};
use axum::{
    extract::State,
    response::sse::{Event, KeepAlive, Sse},
};
use futures_util::{Stream, StreamExt as _, stream};
use serde_json::json;

use super::App;

pub async fn feed(State(app): State<Arc<App>>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    live(changes(app.signals.subscribe()), &app)
}

/// Sends events until the page leaves or the server stops.
pub fn live<S>(events: S, app: &App) -> Sse<impl Stream<Item = Result<Event, Infallible>> + use<S>>
where
    S: Stream<Item = Event> + Send + 'static,
{
    let events = events.map(Ok).take_until(app.closing.clone().cancelled_owned());
    Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

fn changes(signals: Subscription) -> impl Stream<Item = Event> + Send {
    stream::unfold(signals, |mut signals| async move {
        loop {
            let news = match signals.next().await? {
                Signal::Conversation(id) => json!({ "type": "conversation", "id": id }),
                Signal::Memories => json!({ "type": "memories" }),
                Signal::Missed => json!({ "type": "all" }),
                Signal::Jobs | Signal::Log(_) | Signal::Control(_) | Signal::Withdrawn => continue,
            };
            return Some((Event::default().data(news.to_string()), signals));
        }
    })
}
