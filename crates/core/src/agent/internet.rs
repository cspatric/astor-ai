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
        conversation::Effort,
        guardrails::{Reason, has_key},
        message::{Call, DeadEnd, Message, ResultDetails, last_asked},
        text::is_english,
        web::{self, Moment, Reading},
    },
    ports::{Web, WebError},
};

/// Beyond this many times what is plenty, nothing else is looked up.
const FAR_TOO_MUCH: usize = 3;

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

/// How much may be looked up, and how much of it fits in one result.
#[derive(Debug, Clone, Copy)]
pub(super) struct Appetite {
    pub effort: Effort,
    pub max_bytes: usize,
}

/// Carries out a call. `None` when it was told to stop, which leaves nothing
/// half done.
pub(super) async fn look_up(
    web: &dyn Web,
    call: &Call,
    thread: &[Message],
    appetite: Appetite,
    stop: &CancellationToken,
) -> Option<(ToolOutcome, ResultDetails)> {
    let (plenty, so_far) = (appetite.effort.plenty_of_lookups(), looked_up(thread));
    let moment = Moment {
        today: jiff::ZonedDateTime::now().date(),
        is_plenty: so_far >= plenty,
        in_english: is_english(&last_asked(thread)),
    };
    let max = appetite.max_bytes;
    if so_far > FAR_TOO_MUCH * plenty {
        return Some(nothing("nothing else is looked up for this answer.", Some(DeadEnd::Enough), moment));
    }
    let looking = async {
        if call.name == tool::WEB_SEARCH {
            search(web, call, max, moment).await
        } else {
            read(web, call, thread, max, moment).await
        }
    };
    Some(match stop.run_until_cancelled(looking).await? {
        Ok((content, sources)) => {
            let details = ResultDetails { sources, ..ResultDetails::default() };
            (ToolOutcome { content, is_error: false, change: None }, details)
        }
        Err(error) => {
            let dead_end = match error {
                WebError::NoEngine(_) => Some(DeadEnd::NoEngine),
                WebError::Unreachable => Some(DeadEnd::Offline),
                WebError::Refused(_) => None,
            };
            nothing(&error.to_string(), dead_end, moment)
        }
    })
}

fn nothing(reason: &str, dead_end: Option<DeadEnd>, moment: Moment) -> (ToolOutcome, ResultDetails) {
    let content = web::describe_failure(reason, moment);
    (ToolOutcome { content, is_error: true, change: None }, ResultDetails { dead_end, ..ResultDetails::default() })
}

/// Searches and pages asked for since the user last wrote, up to this one.
fn looked_up(thread: &[Message]) -> usize {
    let answer = thread.iter().rev().take_while(|message| !message.is_request());
    answer
        .flat_map(Message::calls)
        .filter(|call| [tool::WEB_SEARCH, tool::WEB_FETCH].contains(&call.name.as_str()))
        .count()
}

async fn search(web: &dyn Web, call: &Call, max: usize, moment: Moment) -> Result<Reading, WebError> {
    let query = call.input.get("query").and_then(Value::as_str).unwrap_or_default().to_owned();
    let found = web.search(&SearchRequest { query, language: None, limit: web::MOST_RESULTS }).await?;
    Ok(web::describe_results(&found, max, moment))
}

async fn read(web: &dyn Web, call: &Call, thread: &[Message], max: usize, moment: Moment) -> Result<Reading, WebError> {
    let asked = address(call).ok_or_else(|| {
        let reason = "that is not the address of a page. Copy a whole one from the user or from a search, such as \
                      https://example.com/page.";
        WebError::Refused(reason.to_owned())
    })?;
    let url = addresses::given(thread, &asked).unwrap_or(asked);
    let offset = call.input.get("offset").and_then(Value::as_u64).unwrap_or_default();
    let offset = usize::try_from(offset).unwrap_or(usize::MAX);
    let max = web::longest_part(max);
    let mut request = ReadRequest { url: url.to_string(), offset, max_chars: max };
    let mut page = web.read(&request).await?;
    if let Some(fewer) = web::smaller_part(&page.text, max) {
        request.max_chars = fewer;
        page = web.read(&request).await?;
    }
    Ok(web::describe_page(&page, &url, offset, max, moment))
}

fn address(call: &Call) -> Option<Url> {
    let url = call.input.get("url").filter(|_| call.name == tool::WEB_FETCH)?;
    addresses::parse(url.as_str()?)
}
