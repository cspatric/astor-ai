use astor_core::{
    domain::{
        message::{Block, Message, NewMessage, visible_text},
        prompt::{Refusal, StopReason},
        text::fold,
    },
    ports::{Messages, StoreError, StoreResult},
};
use async_trait::async_trait;
use jiff_sqlx::Timestamp;
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, PgConnection, types::Json};
use uuid::Uuid;

use crate::{SqlResult as _, Store, text, word};

const COLUMNS: &str = "id, parent_id, run_id, role, content, raw, context, pasted, model, stop_reason,
     stop_details, input_tokens, cached_tokens, output_tokens, duration_ms, created_at";

#[derive(FromRow)]
struct Row {
    id: Uuid,
    parent_id: Option<Uuid>,
    run_id: Option<Uuid>,
    role: String,
    content: Json<Vec<Block>>,
    raw: Option<String>,
    context: Option<String>,
    pasted: Json<Vec<String>>,
    model: Option<String>,
    stop_reason: Option<String>,
    stop_details: Option<Json<Refusal>>,
    input_tokens: Option<i32>,
    cached_tokens: Option<i32>,
    output_tokens: Option<i32>,
    duration_ms: Option<i32>,
    created_at: Timestamp,
}

impl TryFrom<Row> for Message {
    type Error = StoreError;

    fn try_from(row: Row) -> StoreResult<Self> {
        let count = |n: Option<i32>| n.and_then(|n| u32::try_from(n).ok());
        Ok(Self {
            id: row.id,
            parent_id: row.parent_id,
            run_id: row.run_id,
            role: word(&row.role)?,
            content: row.content.0,
            raw: row.raw,
            notes: row.context,
            pasted: row.pasted.0,
            model: row.model,
            stop_reason: row.stop_reason.as_deref().map(word).transpose()?,
            stop_details: row.stop_details.map(|details| details.0),
            input_tokens: count(row.input_tokens),
            cached_tokens: count(row.cached_tokens),
            output_tokens: count(row.output_tokens),
            duration_ms: count(row.duration_ms),
            created_at: row.created_at.to_jiff(),
        })
    }
}

fn messages(rows: Vec<Row>) -> StoreResult<Vec<Message>> {
    rows.into_iter().map(Message::try_from).collect()
}

#[async_trait]
impl Messages for Store {
    async fn all(&self, conversation: Uuid) -> StoreResult<Vec<Message>> {
        let sql = format!("select {COLUMNS} from messages where conversation_id = $1 order by id");
        let rows = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(conversation).fetch_all(&self.pool).await;
        messages(rows.or_failed()?)
    }

    async fn thread(&self, leaf: Uuid) -> StoreResult<Vec<Message>> {
        let sql = format!(
            "with recursive thread as (
                 select m.*, 0 as depth from messages m where m.id = $1
                 union all
                 select m.*, t.depth + 1 from messages m join thread t on m.id = t.parent_id
             )
             select {COLUMNS} from thread order by depth desc"
        );
        let rows = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(leaf).fetch_all(&self.pool).await;
        messages(rows.or_failed()?)
    }

    async fn get(&self, conversation: Uuid, id: Uuid) -> StoreResult<Message> {
        let sql = format!("select {COLUMNS} from messages where conversation_id = $1 and id = $2");
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(conversation)
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .or_missing("message")?;
        row.try_into()
    }
}

/// Adds a message and makes it the end of the visible thread.
pub(crate) async fn insert(
    connection: &mut PgConnection,
    conversation: Uuid,
    run: Option<Uuid>,
    new: NewMessage,
) -> StoreResult<Message> {
    let count = |n: u32| i32::try_from(n).unwrap_or(i32::MAX);
    let sql = format!(
        "insert into messages (id, conversation_id, parent_id, run_id, role, content, raw, context, pasted, search_text,
             model, stop_reason, stop_details, input_tokens, cached_tokens, output_tokens, duration_ms)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
         returning {COLUMNS}"
    );
    let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(Uuid::now_v7())
        .bind(conversation)
        .bind(new.parent_id)
        .bind(run)
        .bind(new.role.as_str())
        .bind(storable(&new.content)?)
        .bind(new.raw.as_deref().map(text))
        .bind(new.notes.as_deref().map(text))
        .bind(storable(&new.pasted)?)
        .bind(fold(&text(&visible_text(&new.content))))
        .bind(new.model)
        .bind(new.stop_reason.map(StopReason::as_str))
        .bind(new.stop_details.as_ref().map(storable).transpose()?)
        .bind(new.usage.map(|usage| count(usage.input_tokens)))
        .bind(new.usage.map(|usage| count(usage.cached_tokens)))
        .bind(new.usage.map(|usage| count(usage.output_tokens)))
        .bind(new.duration_ms.map(count))
        .fetch_one(&mut *connection)
        .await
        .or_failed()?;
    let message = Message::try_from(row)?;
    show(connection, conversation, message.id).await?;
    Ok(message)
}

/// Makes a message the end of the visible thread.
pub(crate) async fn show(connection: &mut PgConnection, conversation: Uuid, leaf: Uuid) -> StoreResult<()> {
    sqlx::query("update conversations set active_leaf_id = $2, updated_at = now() where id = $1")
        .bind(conversation)
        .bind(leaf)
        .execute(connection)
        .await
        .or_failed()?;
    Ok(())
}

/// As JSON for the database, with every text in it made acceptable: see [`text`].
pub(crate) fn storable(data: &impl Serialize) -> StoreResult<Value> {
    let json = serde_json::to_value(data).map_err(|error| StoreError::Failed(error.into()))?;
    Ok(without_nul(json))
}

fn without_nul(json: Value) -> Value {
    match json {
        Value::String(string) => Value::String(text(&string).into_owned()),
        Value::Array(items) => items.into_iter().map(without_nul).collect(),
        Value::Object(fields) => {
            fields.into_iter().map(|(name, value)| (text(&name).into_owned(), without_nul(value))).collect()
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_a_real_nul_is_dropped() {
        let call = |line: &str| Block::ToolUse {
            id: "1".into(),
            name: "write_file".into(),
            input: json!({ "content": [line] }),
            defect: None,
        };
        let written = |line: &str| storable(&call(line)).unwrap()["input"]["content"][0].take();
        for code in [r"s.replace(/\u0000/g, '')", r#"clean("foo\u0000bar")"#, r"'\u0000\u0000'", "\\u0000\n"] {
            assert_eq!(written(code), code);
        }
        assert_eq!(written("a\0b\\u0000"), "ab\\u0000");
        assert_eq!(storable(&json!({ "a\0": 1 })).unwrap(), json!({ "a": 1 }));
    }
}
