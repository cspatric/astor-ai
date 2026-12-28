use astor_core::{
    domain::{
        change::{Change, ListedChange, NewChange},
        diff::DiffStat,
        message::ChangeSummary,
    },
    ports::{Changes, StoreError, StoreResult},
};
use astor_protocol::{ChangeKind, FileChange};
use async_trait::async_trait;
use jiff_sqlx::Timestamp;
use sqlx::FromRow;
use uuid::Uuid;

use crate::{SqlResult as _, Store};

const LISTED: &str = "id, path, kind, added, removed, created_at, reverted_at";

#[derive(FromRow)]
struct ListedRow {
    id: Uuid,
    path: String,
    kind: String,
    added: i32,
    removed: i32,
    created_at: Timestamp,
    reverted_at: Option<Timestamp>,
}

#[derive(FromRow)]
struct Row {
    #[sqlx(flatten)]
    listed: ListedRow,
    workspace: String,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

impl TryFrom<ListedRow> for ListedChange {
    type Error = StoreError;

    fn try_from(row: ListedRow) -> StoreResult<Self> {
        let kind = match row.kind.as_str() {
            "create" => ChangeKind::Create,
            "update" => ChangeKind::Update,
            "delete" => ChangeKind::Delete,
            other => return Err(StoreError::Failed(format!("unknown kind of change: {other}").into())),
        };
        let stat = DiffStat { added: row.added, removed: row.removed };
        Ok(Self {
            summary: ChangeSummary { id: row.id, path: row.path, kind, stat },
            created_at: row.created_at.to_jiff(),
            reverted_at: row.reverted_at.map(Timestamp::to_jiff),
        })
    }
}

impl TryFrom<Row> for Change {
    type Error = StoreError;

    fn try_from(row: Row) -> StoreResult<Self> {
        let Row { listed, workspace, before, after } = row;
        let listed = ListedChange::try_from(listed)?;
        let file = FileChange { path: listed.summary.path.clone(), kind: listed.summary.kind, before, after };
        Ok(Self { listed, workspace, file })
    }
}

#[async_trait]
impl Changes for Store {
    async fn record(&self, change: NewChange) -> StoreResult<Uuid> {
        let id = Uuid::now_v7();
        sqlx::query(
            "insert into file_changes
                 (id, conversation_id, tool_use_id, workspace, path, kind, before, after, added, removed)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(id)
        .bind(change.conversation_id)
        .bind(change.tool_use_id)
        .bind(change.workspace)
        .bind(change.file.path)
        .bind(change.file.kind.as_str())
        .bind(change.file.before)
        .bind(change.file.after)
        .bind(change.stat.added)
        .bind(change.stat.removed)
        .execute(&self.pool)
        .await
        .or_failed()?;
        Ok(id)
    }

    async fn get(&self, id: Uuid) -> StoreResult<Change> {
        let row: Result<Row, _> =
            sqlx::query_as("select * from file_changes where id = $1").bind(id).fetch_one(&self.pool).await;
        row.or_missing("change")?.try_into()
    }

    async fn list(&self, conversation: Uuid) -> StoreResult<Vec<ListedChange>> {
        let sql = format!("select {LISTED} from file_changes where conversation_id = $1 order by created_at, id");
        let rows: Vec<ListedRow> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(conversation).fetch_all(&self.pool).await.or_failed()?;
        rows.into_iter().map(ListedChange::try_from).collect()
    }

    async fn mark_reverted(&self, id: Uuid) -> StoreResult<Change> {
        let row: Result<Row, _> =
            sqlx::query_as("update file_changes set reverted_at = now() where id = $1 returning *")
                .bind(id)
                .fetch_one(&self.pool)
                .await;
        row.or_missing("change")?.try_into()
    }
}
