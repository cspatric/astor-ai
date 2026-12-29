use std::collections::BTreeMap;

use astor_core::{
    domain::{
        meaning::{Meaning, closeness},
        memory::{MOST, Memory, MemoryChanges, MemoryKind, MemoryPatch, NewMemory, Origin, SECTION, line, signature},
    },
    jobs::LEARN,
    ports::{Added, Job, Memories, Signal, StoreError, StoreResult},
};
use async_trait::async_trait;
use jiff_sqlx::Timestamp;
use sqlx::{FromRow, PgConnection, error::ErrorKind};
use uuid::Uuid;

use crate::{SqlResult as _, Store, signals::notify, text, word};

/// The active ones, each with the latest that it took the place of.
const ACTIVE: &str = "
    select m.id, m.kind, m.text, m.origin, m.evidence, m.conversation_id, m.created_at, m.updated_at,
        (select old.text from memories old where old.replaced_by = m.id order by old.updated_at desc limit 1) as replaced
    from memories m where m.replaced_by is null";

#[derive(FromRow)]
struct Row {
    id: Uuid,
    kind: String,
    text: String,
    origin: String,
    evidence: Option<String>,
    conversation_id: Option<Uuid>,
    replaced: Option<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl TryFrom<Row> for Memory {
    type Error = StoreError;

    fn try_from(row: Row) -> StoreResult<Self> {
        Ok(Self {
            id: row.id,
            kind: word(&row.kind)?,
            text: row.text,
            origin: word(&row.origin)?,
            evidence: row.evidence,
            conversation_id: row.conversation_id,
            replaced: row.replaced,
            created_at: row.created_at.to_jiff(),
            updated_at: row.updated_at.to_jiff(),
        })
    }
}

async fn get(connection: &mut PgConnection, id: Uuid) -> StoreResult<Memory> {
    let sql = format!("{ACTIVE} and m.id = $1");
    let row: Result<Row, _> = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(id).fetch_one(connection).await;
    row.or_missing("memory")?.try_into()
}

/// Lets one transaction at a time write here, so that whoever forgets something
/// can be sure that nobody is about to bring it back.
async fn hold(connection: &mut PgConnection) -> StoreResult<()> {
    sqlx::query("lock table memories in share row exclusive mode").execute(connection).await.or_failed()?;
    Ok(())
}

async fn add(connection: &mut PgConnection, new: NewMemory) -> StoreResult<Added> {
    let said = text(&new.text);
    let (is_known, is_full): (bool, bool) = sqlx::query_as(
        "select coalesce(bool_or(signature = $1), false), count(*) >= $2 from memories where replaced_by is null",
    )
    .bind(signature(&said))
    .bind(i64::try_from(MOST).unwrap_or(i64::MAX))
    .fetch_one(&mut *connection)
    .await
    .or_failed()?;
    if is_known {
        return Ok(Added::KnownAlready);
    }
    if is_full {
        return Ok(Added::Full);
    }
    sqlx::query(
        "insert into memories (id, kind, text, signature, origin, evidence, conversation_id)
         values ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(new.id)
    .bind(new.kind.as_str())
    .bind(&said)
    .bind(signature(&said))
    .bind(new.origin.as_str())
    .bind(new.evidence.as_deref().map(text))
    .bind(new.conversation_id)
    .execute(&mut *connection)
    .await
    .or_failed()?;
    Ok(Added::Kept(get(connection, new.id).await?))
}

/// Only between active ones: in a circle, all of them would disappear.
async fn replace(connection: &mut PgConnection, old: Uuid, new: Uuid) -> StoreResult<()> {
    sqlx::query(
        "update memories set replaced_by = $2, updated_at = now()
         where id = $1 and replaced_by is null
           and exists (select 1 from memories where id = $2 and replaced_by is null)",
    )
    .bind(old)
    .bind(new)
    .execute(connection)
    .await
    .or_failed()?;
    Ok(())
}

/// Forgets a memory and all that it had replaced. Tells whether it was there.
async fn forget(connection: &mut PgConnection, id: Uuid) -> StoreResult<bool> {
    let gone: Vec<(String, Timestamp)> = sqlx::query_as(
        "with recursive gone as (
             select id, text, created_at from memories where id = $1
             union all
             select old.id, old.text, old.created_at from memories old join gone on old.replaced_by = gone.id
         )
         select text, created_at from gone",
    )
    .bind(id)
    .fetch_all(&mut *connection)
    .await
    .or_failed()?;
    for (text, since) in &gone {
        retell(connection, &line(text, since.to_jiff()), "").await?;
    }
    sqlx::query("delete from memories where id = $1").bind(id).execute(connection).await.or_failed()?;
    Ok(!gone.is_empty())
}

/// Drops what is still to be learned, even if somebody is working on it: it
/// could bring back what was forgotten.
async fn unlearn(connection: &mut PgConnection) -> StoreResult<()> {
    sqlx::query("delete from jobs where kind = $1").bind(LEARN).execute(connection).await.or_failed()?;
    Ok(())
}

/// Changes what past conversations were told.
async fn retell(connection: &mut PgConnection, old: &str, new: &str) -> StoreResult<()> {
    sqlx::query("update messages set context = replace(context, $1, $2) where strpos(context, $1) > 0")
        .bind(old)
        .bind(new)
        .execute(connection)
        .await
        .or_failed()?;
    Ok(())
}

/// Does what a message asks, in the transaction that saves it.
pub(crate) async fn change(connection: &mut PgConnection, changes: MemoryChanges) -> StoreResult<()> {
    if changes.is_empty() {
        return Ok(());
    }
    hold(connection).await?;
    if changes.unlearn {
        unlearn(connection).await?;
    }
    for id in changes.forget {
        forget(connection, id).await?;
    }
    for new in changes.keep {
        add(connection, new).await?;
    }
    notify(connection, Signal::Memories).await
}

/// Learning was turned off, and what has not been learned yet never will be.
pub(crate) async fn stop_learning(connection: &mut PgConnection) -> StoreResult<()> {
    hold(connection).await?;
    unlearn(connection).await
}

/// What becomes a memory has a life of its own, but the words around it belong to
/// the conversation, and go away with it.
pub(crate) async fn drop_evidence(connection: &mut PgConnection, conversation: Uuid) -> StoreResult<()> {
    hold(connection).await?;
    sqlx::query("update memories set evidence = null where conversation_id = $1")
        .bind(conversation)
        .execute(connection)
        .await
        .or_failed()?;
    Ok(())
}

#[async_trait]
impl Memories for Store {
    async fn list(&self) -> StoreResult<Vec<Memory>> {
        let sql = format!("{ACTIVE} order by m.created_at desc, m.id desc");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(sql)).fetch_all(&self.pool).await.or_failed()?;
        rows.into_iter().map(Memory::try_from).collect()
    }

    async fn add(&self, new: NewMemory) -> StoreResult<Added> {
        let mut tx = self.pool.begin().await.or_failed()?;
        hold(&mut tx).await?;
        let added = add(&mut tx, new).await?;
        notify(&mut tx, Signal::Memories).await?;
        tx.commit().await.or_failed()?;
        Ok(added)
    }

    async fn learn(&self, job: &Job, new: NewMemory, instead_of: Option<Uuid>) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        sqlx::query("select from conversations where id = $1 for key share")
            .bind(new.conversation_id)
            .fetch_one(&mut *tx)
            .await
            .or_missing("conversation")?;
        hold(&mut tx).await?;
        sqlx::query("select from jobs where id = $1 and attempt = $2 and status = 'running'")
            .bind(job.id)
            .bind(job.attempt)
            .fetch_optional(&mut *tx)
            .await
            .or_failed()?
            .ok_or(StoreError::Superseded)?;
        if let (Added::Kept(new), Some(old)) = (add(&mut tx, new).await?, instead_of) {
            replace(&mut tx, old, new.id).await?;
        }
        notify(&mut tx, Signal::Memories).await?;
        tx.commit().await.or_failed()
    }

    async fn replace(&self, old: Uuid, new: Uuid) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        hold(&mut tx).await?;
        replace(&mut tx, old, new).await?;
        notify(&mut tx, Signal::Memories).await?;
        tx.commit().await.or_failed()
    }

    async fn edit(&self, id: Uuid, patch: &MemoryPatch) -> StoreResult<Option<Memory>> {
        let said = patch.text.as_deref().map(text);
        let mut tx = self.pool.begin().await.or_failed()?;
        hold(&mut tx).await?;
        let old = get(&mut tx, id).await?;
        let edited = sqlx::query(
            "update memories set
                 kind = coalesce($2, kind),
                 text = coalesce($3, text),
                 signature = coalesce($4, signature),
                 origin = case when $3 is null or $3 = text then origin else $5 end,
                 evidence = case when $3 is null or $3 = text then evidence end,
                 vector = case when $3 is null or $3 = text then vector end,
                 model = case when $3 is null or $3 = text then model end,
                 updated_at = now()
             where id = $1",
        )
        .bind(id)
        .bind(patch.kind.map(MemoryKind::as_str))
        .bind(said.as_deref())
        .bind(said.as_deref().map(signature))
        .bind(Origin::Told.as_str())
        .execute(&mut *tx)
        .await;
        match edited {
            Err(sqlx::Error::Database(error)) if error.kind() == ErrorKind::UniqueViolation => return Ok(None),
            edited => edited.or_failed()?,
        };
        let new = get(&mut tx, id).await?;
        if new.text != old.text {
            unlearn(&mut tx).await?;
            retell(&mut tx, &line(&old.text, old.created_at), &line(&new.text, new.created_at)).await?;
        }
        notify(&mut tx, Signal::Memories).await?;
        tx.commit().await.or_failed()?;
        Ok(Some(new))
    }

    async fn unread(&self, model: &str, limit: usize) -> StoreResult<Vec<(Uuid, String)>> {
        sqlx::query_as(
            "select id, text from memories where replaced_by is null and (vector is null or model <> $1) limit $2",
        )
        .bind(model)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .or_failed()
    }

    async fn understand(&self, id: Uuid, text: &str, meaning: &Meaning) -> StoreResult<()> {
        sqlx::query("update memories set model = $3, vector = $4 where id = $1 and text = $2")
            .bind(id)
            .bind(text)
            .bind(&meaning.model)
            .bind(&meaning.vector)
            .execute(&self.pool)
            .await
            .or_failed()?;
        Ok(())
    }

    async fn compare(&self, meaning: &Meaning) -> StoreResult<BTreeMap<Uuid, f32>> {
        let sql = "select id, vector from memories where replaced_by is null and model = $1";
        let read: Vec<(Uuid, Vec<f32>)> =
            sqlx::query_as(sql).bind(&meaning.model).fetch_all(&self.pool).await.or_failed()?;
        Ok(read.into_iter().map(|(id, vector)| (id, closeness(&meaning.vector, &vector))).collect())
    }

    async fn forget(&self, id: Uuid) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        hold(&mut tx).await?;
        unlearn(&mut tx).await?;
        if !forget(&mut tx, id).await? {
            return Err(StoreError::NotFound("memory"));
        }
        notify(&mut tx, Signal::Memories).await?;
        tx.commit().await.or_failed()
    }

    async fn forget_all(&self) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        hold(&mut tx).await?;
        unlearn(&mut tx).await?;
        sqlx::query("delete from memories").execute(&mut *tx).await.or_failed()?;
        sqlx::query(
            r"update messages set context = nullif(btrim(regexp_replace(context, $1, ''), E'\n'), '')
              where strpos(context, $2) > 0",
        )
        .bind(format!("<{SECTION}>.*?</{SECTION}>"))
        .bind(format!("<{SECTION}>"))
        .execute(&mut *tx)
        .await
        .or_failed()?;
        notify(&mut tx, Signal::Memories).await?;
        tx.commit().await.or_failed()
    }
}
