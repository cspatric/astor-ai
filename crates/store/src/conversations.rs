use astor_core::{
    domain::{
        conversation::{Compaction, Conversation, ConversationPatch, ConversationSummary, NewConversation},
        text::fold,
    },
    jobs::CONVERSATION_KEY,
    ports::{Conversations, Signal, StoreError, StoreResult},
};
use async_trait::async_trait;
use jiff_sqlx::Timestamp;
use sqlx::{FromRow, PgConnection, types::Json};
use uuid::Uuid;

use crate::{SqlResult as _, Store, memories, messages::storable, signals::notify, text, word};

pub(crate) const SELECT: &str = "select c.*,
        (select r.id from runs r where r.conversation_id = c.id and r.status in ('queued', 'running')) as run_id
     from conversations c";

#[derive(FromRow)]
pub(crate) struct Row {
    id: Uuid,
    title: String,
    titled_by_user: bool,
    model: String,
    workspace: String,
    mode: String,
    effort: String,
    allowed_commands: Json<Vec<String>>,
    active_leaf_id: Option<Uuid>,
    compaction: Option<Json<Compaction>>,
    preview_token: Uuid,
    pinned: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
    run_id: Option<Uuid>,
}

impl TryFrom<Row> for Conversation {
    type Error = StoreError;

    fn try_from(row: Row) -> StoreResult<Self> {
        Ok(Self {
            id: row.id,
            title: row.title,
            titled_by_user: row.titled_by_user,
            model: row.model,
            workspace: row.workspace,
            mode: word(&row.mode)?,
            effort: word(&row.effort)?,
            allowed_commands: row.allowed_commands.0,
            active_leaf_id: row.active_leaf_id,
            compaction: row.compaction.map(|json| json.0),
            preview_token: row.preview_token,
            pinned: row.pinned,
            created_at: row.created_at.to_jiff(),
            updated_at: row.updated_at.to_jiff(),
            run_id: row.run_id,
        })
    }
}

#[derive(FromRow)]
pub(crate) struct SummaryRow {
    id: Uuid,
    title: String,
    workspace: String,
    pinned: bool,
    updated_at: Timestamp,
    running: bool,
    snippet: Option<String>,
}

impl From<SummaryRow> for ConversationSummary {
    fn from(row: SummaryRow) -> Self {
        let SummaryRow { id, title, workspace, pinned, updated_at, running, snippet } = row;
        Self { id, title, workspace, pinned, updated_at: updated_at.to_jiff(), running, snippet }
    }
}

#[async_trait]
impl Conversations for Store {
    async fn create(&self, new: NewConversation) -> StoreResult<Conversation> {
        let id = Uuid::now_v7();
        let mut tx = self.pool.begin().await.or_failed()?;
        sqlx::query(
            "insert into conversations (id, title, search_title, model, workspace, mode, effort, preview_token)
             values ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(id)
        .bind(text(&new.title))
        .bind(fold(&text(&new.title)))
        .bind(new.model)
        .bind(new.workspace)
        .bind(new.mode.as_str())
        .bind(new.effort.as_str())
        .bind(Uuid::new_v4())
        .execute(&mut *tx)
        .await
        .or_failed()?;
        notify(&mut tx, Signal::Conversation(id)).await?;
        tx.commit().await.or_failed()?;
        Conversations::get(self, id).await
    }

    async fn get(&self, id: Uuid) -> StoreResult<Conversation> {
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} where c.id = $1")))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .or_missing("conversation")?;
        row.try_into()
    }

    async fn by_preview_token(&self, token: Uuid) -> StoreResult<Conversation> {
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} where c.preview_token = $1")))
            .bind(token)
            .fetch_one(&self.pool)
            .await
            .or_missing("conversation")?;
        row.try_into()
    }

    async fn list(&self, limit: u32, offset: u32) -> StoreResult<Vec<ConversationSummary>> {
        let rows: Vec<SummaryRow> = sqlx::query_as(
            "select c.id, c.title, c.workspace, c.pinned, c.updated_at, null::text as snippet,
                    exists (select 1 from runs r
                            where r.conversation_id = c.id and r.status in ('queued', 'running')) as running
             from conversations c
             order by c.pinned desc, c.updated_at desc, c.id
             limit $1 offset $2",
        )
        .bind(i64::from(limit))
        .bind(i64::from(offset))
        .fetch_all(&self.pool)
        .await
        .or_failed()?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn search(&self, query: &str, limit: u32, offset: u32) -> StoreResult<Vec<ConversationSummary>> {
        let needle = fold(&text(query));
        let pattern = format!("%{}%", needle.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let rows: Vec<SummaryRow> = sqlx::query_as(
            "select c.id, c.title, c.workspace, c.pinned, c.updated_at, hit.snippet,
                    exists (select 1 from runs r
                            where r.conversation_id = c.id and r.status in ('queued', 'running')) as running
             from conversations c
             left join lateral (
                 select substr(m.search_text, greatest(strpos(m.search_text, $2) - 40, 1), 140) as snippet
                 from messages m
                 where m.conversation_id = c.id and m.search_text like $1
                 order by m.id desc limit 1
             ) hit on true
             where c.search_title like $1 or hit.snippet is not null
             order by c.updated_at desc, c.id
             limit $3 offset $4",
        )
        .bind(pattern)
        .bind(needle)
        .bind(i64::from(limit))
        .bind(i64::from(offset))
        .fetch_all(&self.pool)
        .await
        .or_failed()?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn update(&self, id: Uuid, patch: ConversationPatch) -> StoreResult<Conversation> {
        let title = patch.title.as_deref().map(text);
        let mut tx = self.pool.begin().await.or_failed()?;
        if let Some(leaf) = patch.active_leaf_id {
            sqlx::query("select from messages where id = $1 and conversation_id = $2")
                .bind(leaf)
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .or_missing("message")?;
        }
        sqlx::query(
            "update conversations set
                 title = coalesce($2, title),
                 search_title = coalesce($3, search_title),
                 titled_by_user = titled_by_user or $2 is not null,
                 model = coalesce($4, model),
                 workspace = coalesce($5, workspace),
                 mode = coalesce($6, mode),
                 -- The same command does something else in another folder, and
                 -- whoever asks to be asked again means all of them.
                 allowed_commands = case when $5 <> workspace or $6 in ('ask', 'plan') then '[]' else allowed_commands end,
                 pinned = coalesce($7, pinned),
                 effort = coalesce($8, effort),
                 active_leaf_id = coalesce($9, active_leaf_id)
             where id = $1",
        )
        .bind(id)
        .bind(title.as_deref())
        .bind(title.as_deref().map(fold))
        .bind(patch.model)
        .bind(patch.workspace)
        .bind(patch.mode.map(astor_core::domain::conversation::Mode::as_str))
        .bind(patch.pinned)
        .bind(patch.effort.map(astor_core::domain::conversation::Effort::as_str))
        .bind(patch.active_leaf_id)
        .execute(&mut *tx)
        .await
        .or_failed()?;
        notify(&mut tx, Signal::Conversation(id)).await?;
        tx.commit().await.or_failed()?;
        Conversations::get(self, id).await
    }

    async fn suggest_title(&self, id: Uuid, title: &str) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        suggest_title(&mut tx, id, title).await?;
        notify(&mut tx, Signal::Conversation(id)).await?;
        tx.commit().await.or_failed()
    }

    async fn set_compaction(&self, id: Uuid, compaction: &Compaction) -> StoreResult<()> {
        sqlx::query("update conversations set compaction = $2 where id = $1")
            .bind(id)
            .bind(storable(compaction)?)
            .execute(&self.pool)
            .await
            .or_failed()?;
        Ok(())
    }

    async fn allow_command(&self, id: Uuid, command: &str) -> StoreResult<()> {
        sqlx::query(
            "update conversations set allowed_commands = allowed_commands || to_jsonb($2::text)
             where id = $1 and not allowed_commands ? $2",
        )
        .bind(id)
        .bind(command)
        .execute(&self.pool)
        .await
        .or_failed()?;
        Ok(())
    }

    async fn delete(&self, id: Uuid) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        // In the order that everybody follows: see the top of `lib.rs`.
        sqlx::query("select from runs where conversation_id = $1 and status in ('queued', 'running') for update")
            .bind(id)
            .execute(&mut *tx)
            .await
            .or_failed()?;
        sqlx::query("select from conversations where id = $1 for update")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .or_missing("conversation")?;
        memories::drop_evidence(&mut tx, id).await?;
        sqlx::query("delete from jobs where payload ->> $2 = $1::text and status <> 'running'")
            .bind(id)
            .bind(CONVERSATION_KEY)
            .execute(&mut *tx)
            .await
            .or_failed()?;
        sqlx::query("delete from conversations where id = $1").bind(id).execute(&mut *tx).await.or_failed()?;
        notify(&mut tx, Signal::Conversation(id)).await?;
        tx.commit().await.or_failed()
    }
}

/// Sets a title unless the user has chosen one.
pub(crate) async fn suggest_title(connection: &mut PgConnection, id: Uuid, title: &str) -> StoreResult<()> {
    let title = text(title);
    sqlx::query("update conversations set title = $2, search_title = $3 where id = $1 and not titled_by_user")
        .bind(id)
        .bind(&title)
        .bind(fold(&title))
        .execute(connection)
        .await
        .or_failed()?;
    Ok(())
}
