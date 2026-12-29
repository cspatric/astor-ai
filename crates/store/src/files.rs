use astor_core::{
    domain::{
        file::{Contents, File, NewFile},
        message::Block,
        prompt::ImageSource,
    },
    ports::{Files, StoreError, StoreResult},
};
use async_trait::async_trait;
use jiff_sqlx::Timestamp;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::{SqlResult as _, Store, text};

const COLUMNS: &str = "id, filename, mime_type, octet_length(data) as size_bytes, created_at";

#[derive(FromRow)]
struct Row {
    id: Uuid,
    filename: String,
    mime_type: String,
    size_bytes: i32,
    created_at: Timestamp,
}

impl From<Row> for File {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            filename: row.filename,
            mime_type: row.mime_type,
            size_bytes: u64::try_from(row.size_bytes).unwrap_or_default(),
            created_at: row.created_at.to_jiff(),
        }
    }
}

#[async_trait]
impl Files for Store {
    async fn keep(&self, new: NewFile) -> StoreResult<File> {
        let sql =
            format!("insert into files (id, filename, mime_type, data) values ($1, $2, $3, $4) returning {COLUMNS}");
        let row: Result<Row, _> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(Uuid::now_v7())
            .bind(text(&new.filename))
            .bind(new.kind.as_str())
            .bind(new.data)
            .fetch_one(&self.pool)
            .await;
        Ok(row.or_failed()?.into())
    }

    async fn file(&self, id: Uuid) -> StoreResult<File> {
        let sql = format!("select {COLUMNS} from files where id = $1");
        let row: Result<Row, _> = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(id).fetch_one(&self.pool).await;
        Ok(row.or_missing("file")?.into())
    }

    async fn contents(&self, id: Uuid) -> StoreResult<Contents> {
        let (mime_type, data, description) =
            sqlx::query_as("select mime_type, data, description from files where id = $1")
                .bind(id)
                .fetch_one(&self.pool)
                .await
                .or_missing("file")?;
        Ok(Contents { mime_type, data, description })
    }

    async fn describe(&self, id: Uuid, description: &str) -> StoreResult<()> {
        sqlx::query("update files set description = $2 where id = $1")
            .bind(id)
            .bind(text(description))
            .execute(&self.pool)
            .await
            .or_failed()?;
        Ok(())
    }
}

/// Makes the files that a message shows a part of its conversation. The ones of
/// another conversation are as good as missing, because they go away with it.
pub async fn attach(tx: &mut PgConnection, conversation: Uuid, content: &[Block]) -> StoreResult<()> {
    let mut wanted: Vec<Uuid> = content
        .iter()
        .filter_map(|block| match block {
            Block::Image { source: ImageSource::File { file_id } } => Some(*file_id),
            _ => None,
        })
        .collect();
    wanted.sort_unstable();
    wanted.dedup();
    if wanted.is_empty() {
        return Ok(());
    }
    let found = sqlx::query(
        "update files set conversation_id = $1
         where id = any($2) and (conversation_id is null or conversation_id = $1)",
    )
    .bind(conversation)
    .bind(&wanted)
    .execute(tx)
    .await
    .or_failed()?
    .rows_affected();
    if found == wanted.len() as u64 { Ok(()) } else { Err(StoreError::NotFound("file")) }
}
