use astor_core::{
    domain::run::RunStatus,
    jobs::RUN_KEY,
    ports::{Cleaning, End, Health, StoreResult},
};
use async_trait::async_trait;
use uuid::Uuid;

use crate::{SqlResult as _, Store, runs::close};

#[async_trait]
impl Health for Store {
    async fn is_answering(&self) -> bool {
        sqlx::query("select 1").execute(&self.pool).await.is_ok()
    }
}

#[async_trait]
impl Cleaning for Store {
    async fn clean(&self) -> StoreResult<u64> {
        let mut touched = self.end_abandoned_runs().await?;
        for leftovers in [
            "delete from run_events using runs
             where runs.id = run_id and runs.finished_at < now() - interval '10 minutes'",
            "delete from tool_calls using runs
             where runs.id = run_id and runs.finished_at < now() - interval '10 minutes'",
            "delete from jobs where status = 'dead' and created_at < now() - interval '14 days'",
            // Work that waits for a model which is never used again.
            "delete from jobs where status = 'ready' and lane = 'background' and created_at < now() - interval '7 days'",
            // Long enough to notice that something was replaced by mistake.
            "delete from memories where replaced_by is not null and updated_at < now() - interval '180 days'",
            "delete from guardrail_events where created_at < now() - interval '90 days'",
            // Added to a message that was never sent.
            "delete from files where conversation_id is null and created_at < now() - interval '1 day'",
        ] {
            touched += sqlx::query(leftovers).execute(&self.pool).await.or_failed()?.rows_affected();
        }
        Ok(touched)
    }
}

impl Store {
    /// A run without a job would keep its conversation busy for good.
    async fn end_abandoned_runs(&self) -> StoreResult<u64> {
        let mut tx = self.pool.begin().await.or_failed()?;
        let abandoned: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "select id, conversation_id from runs
             where status in ('queued', 'running') and not exists (
                 select 1 from jobs where status <> 'dead' and payload ->> $1 = runs.id::text)
             for update skip locked",
        )
        .bind(RUN_KEY)
        .fetch_all(&mut *tx)
        .await
        .or_failed()?;
        let interrupted = End { status: RunStatus::Interrupted, problem: None };
        for (run, conversation) in &abandoned {
            let after: i32 = sqlx::query_scalar("select coalesce(max(position), 0) from run_events where run_id = $1")
                .bind(run)
                .fetch_one(&mut *tx)
                .await
                .or_failed()?;
            close(&mut tx, *run, *conversation, &interrupted, after).await?;
        }
        tx.commit().await.or_failed()?;
        Ok(abandoned.len() as u64)
    }
}
