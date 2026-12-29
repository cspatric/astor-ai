use astor_core::{
    domain::guardrails::{Event, NewEvent},
    ports::{GuardrailLog, StoreError, StoreResult},
};
use async_trait::async_trait;
use jiff_sqlx::Timestamp;
use sqlx::FromRow;
use uuid::Uuid;

use crate::{SqlResult as _, Store, text, word};

#[derive(FromRow)]
struct Row {
    id: Uuid,
    conversation_id: Option<Uuid>,
    stage: String,
    category: String,
    outcome: String,
    source: String,
    excerpt: Option<String>,
    created_at: Timestamp,
}

impl TryFrom<Row> for Event {
    type Error = StoreError;

    fn try_from(row: Row) -> StoreResult<Self> {
        let what = NewEvent {
            conversation_id: row.conversation_id,
            stage: word(&row.stage)?,
            category: word(&row.category)?,
            outcome: word(&row.outcome)?,
            source: word(&row.source)?,
            excerpt: row.excerpt,
        };
        Ok(Self { id: row.id, what, created_at: row.created_at.to_jiff() })
    }
}

#[async_trait]
impl GuardrailLog for Store {
    async fn record(&self, event: NewEvent) -> StoreResult<()> {
        // The conversation may have been deleted in the meantime.
        sqlx::query(
            "insert into guardrail_events (id, conversation_id, stage, category, outcome, source, excerpt)
             select $1, $2, $3, $4, $5, $6, $7
             where $2 is null or exists (select from conversations where id = $2)",
        )
        .bind(Uuid::now_v7())
        .bind(event.conversation_id)
        .bind(event.stage.as_str())
        .bind(event.category.as_str())
        .bind(event.outcome.as_str())
        .bind(event.source.as_str())
        .bind(event.excerpt.as_deref().map(text))
        .execute(&self.pool)
        .await
        .or_failed()?;
        Ok(())
    }

    async fn events(&self, limit: u32, before: Option<Uuid>) -> StoreResult<Vec<Event>> {
        let rows: Vec<Row> = sqlx::query_as(
            "select id, conversation_id, stage, category, outcome, source, excerpt, created_at from guardrail_events
             where $2::uuid is null or id < $2 order by id desc limit $1",
        )
        .bind(i64::from(limit))
        .bind(before)
        .fetch_all(&self.pool)
        .await
        .or_failed()?;
        rows.into_iter().map(Event::try_from).collect()
    }

    async fn forget_events(&self) -> StoreResult<()> {
        sqlx::query("delete from guardrail_events").execute(&self.pool).await.or_failed()?;
        Ok(())
    }
}
