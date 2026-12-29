use astor_core::{
    domain::{
        conversation::Conversation,
        meaning::Meaning,
        recall::{Found, Likeness, Passage, Question, words},
    },
    ports::{Passages, Place, StoreResult},
};
use async_trait::async_trait;
use futures_util::TryStreamExt as _;
use jiff_sqlx::Timestamp;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::{
    SqlResult as _, Store,
    conversations::{Row, SELECT, SummaryRow},
};

#[derive(FromRow)]
struct FoundRow {
    #[sqlx(flatten)]
    conversation: SummaryRow,
    said_at: Timestamp,
    message_id: Uuid,
    asked: String,
    said: String,
}

impl From<FoundRow> for Found {
    fn from(row: FoundRow) -> Self {
        let FoundRow { conversation, said_at, message_id, asked, said } = row;
        let passage = Passage { message_id, asked, said };
        Self { conversation: conversation.into(), said_at: said_at.to_jiff(), passage }
    }
}

#[async_trait]
impl Passages for Store {
    async fn outdated(&self) -> StoreResult<Vec<Conversation>> {
        let sql = format!(
            "{SELECT} where c.active_leaf_id is not null
                 and c.cut_as is distinct from concat_ws(' ', c.active_leaf_id, c.title)
             order by c.updated_at desc"
        );
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(sql)).fetch_all(&self.pool).await.or_failed()?;
        rows.into_iter().map(Conversation::try_from).collect()
    }

    async fn replace(&self, conversation: &Conversation, passages: &[Passage]) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        let cut = sqlx::query("update conversations set cut_as = concat_ws(' ', $2::uuid, $3::text) where id = $1")
            .bind(conversation.id)
            .bind(conversation.active_leaf_id)
            .bind(&conversation.title)
            .execute(&mut *tx)
            .await
            .or_failed()?;
        if cut.rows_affected() == 0 {
            // Somebody deleted it in the meantime.
            return Ok(());
        }
        sqlx::query(
            "with new as (
                 select * from unnest($2::uuid[], $3::text[], $4::text[], $5::text[]) as new (message_id, asked, said, words)
             ), old as (
                 select message_id, asked, said, words from passages where conversation_id = $1
             ), gone as (
                 delete from passages
                 where conversation_id = $1 and (message_id, asked, said, words) not in (select * from new)
             )
             insert into passages (conversation_id, message_id, asked, said, words)
             select $1, * from new where (message_id, asked, said, words) not in (select * from old)",
        )
        .bind(conversation.id)
        .bind(passages.iter().map(|passage| passage.message_id).collect::<Vec<_>>())
        .bind(passages.iter().map(|passage| passage.asked.as_str()).collect::<Vec<_>>())
        .bind(passages.iter().map(|passage| passage.said.as_str()).collect::<Vec<_>>())
        .bind(passages.iter().map(|passage| words(&passage.in_full(&conversation.title))).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await
        .or_failed()?;
        tx.commit().await.or_failed()
    }

    async fn unread(&self, model: &str, limit: usize) -> StoreResult<Vec<(i64, String)>> {
        let rows: Vec<(i64, String, Uuid, String, String)> = sqlx::query_as(
            "select p.id, c.title, p.message_id, p.asked, p.said
             from passages p join conversations c on c.id = p.conversation_id
             where p.vector is null or p.model <> $1
             order by p.message_id desc, p.id
             limit $2",
        )
        .bind(model)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .or_failed()?;
        let read = |(id, title, message_id, asked, said): (_, String, _, _, _)| {
            (id, Passage { message_id, asked, said }.in_full(&title))
        };
        Ok(rows.into_iter().map(read).collect())
    }

    async fn understand(&self, id: i64, meaning: &Meaning) -> StoreResult<()> {
        sqlx::query("update passages set model = $2, vector = $3 where id = $1")
            .bind(id)
            .bind(&meaning.model)
            .bind(&meaning.vector)
            .execute(&self.pool)
            .await
            .or_failed()?;
        Ok(())
    }

    async fn compare(&self, question: &Question) -> StoreResult<Vec<(Place, Likeness)>> {
        let mut rows = sqlx::query_as::<_, (i64, Uuid, Uuid, String, Option<Vec<f32>>)>(
            "select id, conversation_id, message_id, words, case when model = $1 then vector end from passages",
        )
        .bind(question.meaning.as_ref().map(|meaning| &meaning.model))
        .fetch(&self.pool);
        let mut compared = Vec::new();
        while let Some((id, conversation_id, message_id, words, vector)) = rows.try_next().await.or_failed()? {
            compared.push((Place { id, conversation_id, message_id }, question.compare(&words, vector.as_deref())));
        }
        Ok(compared)
    }

    async fn read(&self, ids: &[i64]) -> StoreResult<Vec<Found>> {
        let rows: Vec<FoundRow> = sqlx::query_as(
            "select c.id, c.title, c.workspace, c.pinned, c.updated_at, null::text as snippet,
                    exists (select 1 from runs r
                            where r.conversation_id = c.id and r.status in ('queued', 'running')) as running,
                    m.created_at as said_at, p.message_id, p.asked, p.said
             from unnest($1::bigint[]) with ordinality as wanted (id, place)
             join passages p on p.id = wanted.id
             join conversations c on c.id = p.conversation_id
             join messages m on m.id = p.message_id
             order by wanted.place",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await
        .or_failed()?;
        Ok(rows.into_iter().map(Into::into).collect())
    }
}

/// The user wants no conversation to know about the others.
pub(crate) async fn drop_all(connection: &mut PgConnection) -> StoreResult<()> {
    sqlx::query("update conversations set cut_as = null where cut_as is not null")
        .execute(&mut *connection)
        .await
        .or_failed()?;
    sqlx::query("delete from passages").execute(connection).await.or_failed()?;
    Ok(())
}
