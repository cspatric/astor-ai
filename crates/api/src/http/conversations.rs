use std::sync::Arc;

use astor_core::{
    conversations::{Choices, Outgoing, Place, Started},
    domain::{
        Problem,
        conversation::{Conversation, ConversationPatch, ConversationSummary, Effort, Mode},
        message::{Block, Message},
        prompt::ImageSource,
        run::RunStatus,
        transcript,
    },
};
use axum::{
    Json as Answer,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
};
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

use super::{
    App,
    error::ApiResult,
    extract::{Json, Path, Query},
};

type Shared = State<Arc<App>>;

const PAGE: u32 = 50;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Search {
    query: String,
    offset: u32,
    by: By,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum By {
    /// The conversations that have the words.
    #[default]
    Words,
    /// Those that do not have them, and still are about it.
    Meaning,
}

pub async fn list(State(app): Shared, Query(search): Query<Search>) -> ApiResult<Answer<Vec<ConversationSummary>>> {
    let Search { query, offset, by } = search;
    let query = query.trim();
    if query.is_empty() {
        return Ok(Answer(app.conversations.list(PAGE, offset).await?));
    }
    let found = app.conversations.search(query, PAGE, offset).await?;
    Ok(Answer(match by {
        By::Words => found,
        // There is plenty to look at already.
        By::Meaning if found.len() == PAGE as usize => Vec::new(),
        By::Meaning => app.recall.related(query, &found).await?,
    }))
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct New {
    model: Option<String>,
    workspace: Option<String>,
    mode: Option<Mode>,
    effort: Option<Effort>,
}

pub async fn create(State(app): Shared, Json(new): Json<New>) -> ApiResult<(StatusCode, Answer<Conversation>)> {
    let New { model, workspace, mode, effort } = new;
    let conversation = app.service.create(Choices { model, workspace, mode, effort }).await?;
    Ok((StatusCode::CREATED, Answer(conversation)))
}

#[derive(Serialize)]
pub struct Detail {
    #[serde(flatten)]
    conversation: Conversation,
    messages: Vec<Message>,
    last_status: Option<RunStatus>,
    last_error: Option<Problem>,
}

pub async fn show(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<Answer<Detail>> {
    let (conversation, messages, last) =
        tokio::try_join!(app.conversations.get(id), app.messages.all(id), app.runs.last(id))?;
    let (last_status, last_error) = last.map_or((None, None), |run| (Some(run.status), run.problem));
    Ok(Answer(Detail { conversation, messages, last_status, last_error }))
}

pub async fn update(
    State(app): Shared,
    Path(id): Path<Uuid>,
    Json(patch): Json<ConversationPatch>,
) -> ApiResult<Answer<Conversation>> {
    Ok(Answer(app.service.change(id, patch).await?))
}

pub async fn delete(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    app.service.delete(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What a page may put in a message. The rest is for the agent to write.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Input {
    Text { text: String },
    Attachment { name: String, text: String },
    Image { source: Sent },
}

/// A picture is sent once, and then goes by its id.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Sent {
    File { file_id: Uuid },
}

#[derive(Deserialize)]
pub struct SendMessage {
    content: Vec<Input>,
    /// Absent for the end of the conversation, `null` for its start.
    #[serde(default, deserialize_with = "present")]
    parent_id: Place,
    /// Said out loud, so the answer should be good to hear.
    #[serde(default)]
    spoken: bool,
    /// Pieces of the text that came from the clipboard, as they were pasted.
    #[serde(default)]
    pasted: Vec<String>,
}

fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Place, D::Error> {
    Option::deserialize(deserializer).map(Place::After)
}

#[derive(Serialize)]
pub struct Accepted {
    run_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<Message>,
}

type AcceptedAnswer = (StatusCode, Answer<Accepted>);

fn accepted(Started { run, message }: Started) -> AcceptedAnswer {
    (StatusCode::ACCEPTED, Answer(Accepted { run_id: run, message }))
}

pub async fn send(
    State(app): Shared,
    Path(id): Path<Uuid>,
    Json(body): Json<SendMessage>,
) -> ApiResult<AcceptedAnswer> {
    let content = body.content.into_iter().map(|input| match input {
        Input::Text { text } => Block::Text { text },
        Input::Attachment { name, text } => Block::Attachment { name, text },
        Input::Image { source: Sent::File { file_id } } => Block::Image { source: ImageSource::File { file_id } },
    });
    let outgoing =
        Outgoing { content: content.collect(), pasted: body.pasted, place: body.parent_id, spoken: body.spoken };
    Ok(accepted(app.service.send(id, outgoing).await?))
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct AnswerAgain {
    from_message_id: Option<Uuid>,
}

pub async fn answer_again(
    State(app): Shared,
    Path(id): Path<Uuid>,
    Json(body): Json<AnswerAgain>,
) -> ApiResult<AcceptedAnswer> {
    Ok(accepted(app.service.answer_again(id, body.from_message_id).await?))
}

pub async fn compact(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<AcceptedAnswer> {
    Ok(accepted(app.service.compact(id).await?))
}

pub async fn warm_up(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    app.service.warm_up(id).await?;
    Ok(StatusCode::ACCEPTED)
}

/// The spoken conversation is over before it had an answer.
pub async fn cool_down(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    app.service.cool_down(Some(id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The visible thread as Markdown.
pub async fn export(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<impl IntoResponse> {
    let conversation = app.conversations.get(id).await?;
    let thread = match conversation.active_leaf_id {
        Some(leaf) => app.messages.thread(leaf).await?,
        None => Vec::new(),
    };
    let user = app.settings.load().await?.user_name;
    let headers = [
        (header::CONTENT_TYPE, "text/markdown; charset=utf-8"),
        (header::CONTENT_DISPOSITION, "attachment; filename=\"conversation.md\""),
    ];
    Ok((headers, transcript::markdown(&conversation.title, &user, &thread)))
}

#[derive(Deserialize)]
pub struct Wanted {
    path: String,
}

/// A file of the folder of a conversation, as text.
#[derive(Serialize)]
pub struct FileText {
    path: String,
    text: String,
    /// Only its beginning is here.
    truncated: bool,
    /// It has no text to show.
    binary: bool,
}

const LONGEST_FILE: usize = 512 * 1024;

pub async fn file(
    State(app): Shared,
    Path(id): Path<Uuid>,
    Query(Wanted { path }): Query<Wanted>,
) -> ApiResult<Answer<FileText>> {
    let conversation = app.conversations.get(id).await?;
    let mut bytes = app.workspace.file(&conversation.workspace, &path).await?;
    let truncated = bytes.len() > LONGEST_FILE;
    bytes.truncate(LONGEST_FILE);
    let binary = bytes.contains(&0);
    // Where it was cut, there may be half a letter.
    let text = if binary { String::new() } else { String::from_utf8_lossy(&bytes).into_owned() };
    Ok(Answer(FileText { path, text, truncated, binary }))
}
