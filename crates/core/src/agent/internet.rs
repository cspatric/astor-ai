//! Looking things up on the internet for the model.

use astor_protocol::{
    ToolOutcome, tool,
    web::{ReadRequest, SearchRequest},
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    domain::{
        addresses,
        guardrails::{Reason, has_key},
        message::{Call, Message, ResultDetails},
        web::{self, Reading},
    },
    ports::{Web, WebError},
};

/// What is wrong with an address that nobody gave: it may be there to tell
/// something to whoever is behind it. One that was given tells them nothing new,
/// so the user can ask for a page with a key in its address.
pub(super) fn objections(call: &Call, thread: &[Message]) -> Vec<Reason> {
    let invented = address(call).filter(|asked| addresses::given(thread, asked).is_none());
    let reasons = |asked: Url| {
        let key = has_key(asked.as_str()).then_some(Reason::SendsASecret);
        [Reason::UnknownAddress].into_iter().chain(key).collect()
    };
    invented.map_or_default(reasons)
}

/// Carries out a call. `None` when it was told to stop, which leaves nothing
/// half done.
pub(super) async fn look_up(
    web: &dyn Web,
    call: &Call,
    thread: &[Message],
    max: usize,
    stop: &CancellationToken,
) -> Option<(ToolOutcome, ResultDetails)> {
    let looking = async {
        if call.name == tool::WEB_SEARCH { search(web, call, max).await } else { read(web, call, thread, max).await }
    };
    let ((content, sources), is_error) = match stop.run_until_cancelled(looking).await? {
        Ok(reading) => (reading, false),
        Err(error) => ((error.to_string(), Vec::new()), true),
    };
    Some((ToolOutcome { content, is_error, change: None }, ResultDetails { sources, ..ResultDetails::default() }))
}

async fn search(web: &dyn Web, call: &Call, max: usize) -> Result<Reading, WebError> {
    let query = call.input.get("query").and_then(Value::as_str).unwrap_or_default().to_owned();
    let found = web.search(&SearchRequest { query, language: None, limit: web::MOST_RESULTS }).await?;
    Ok(web::describe_results(&found.results, max))
}

async fn read(web: &dyn Web, call: &Call, thread: &[Message], max: usize) -> Result<Reading, WebError> {
    let asked = address(call).ok_or_else(|| {
        let reason = "that is not the address of a page. Copy a whole one from the user or from a search, such as \
                      https://example.com/page.";
        WebError::Refused(reason.to_owned())
    })?;
    let url = addresses::given(thread, &asked).unwrap_or(asked);
    let offset = call.input.get("offset").and_then(Value::as_u64).unwrap_or_default();
    let max = web::longest_part(max);
    let mut request =
        ReadRequest { url: url.to_string(), offset: usize::try_from(offset).unwrap_or(usize::MAX), max_chars: max };
    let mut page = web.read(&request).await?;
    if let Some(fewer) = web::smaller_part(&page.text, max) {
        request.max_chars = fewer;
        page = web.read(&request).await?;
    }
    Ok(web::describe_page(&page, &url, max))
}

fn address(call: &Call) -> Option<Url> {
    let url = call.input.get("url").filter(|_| call.name == tool::WEB_FETCH)?;
    addresses::parse(url.as_str()?)
}
