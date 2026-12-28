use std::time::Duration;

use astor_core::ports::{Claim, Job, Jobs, Lane, NewJob, QueueStats, Signal, StoreResult};
use async_trait::async_trait;
use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::{SqlResult as _, Store, messages::storable, seconds, signals::notify, text};

/// Processes that do jobs start their name with this.
pub const WORKER: &str = "astor worker";

#[derive(FromRow)]
struct Row {
    id: Uuid,
    kind: String,
    payload: Value,
    attempt: i32,
    failures: i32,
    max_failures: i32,
    idle: f64,
}

impl From<Row> for Job {
    fn from(row: Row) -> Self {
        let Row { id, kind, payload, attempt, failures, max_failures, idle } = row;
        let idle_for = Duration::from_secs_f64(idle.max(0.0));
        Self { id, kind, payload, attempt, failures, max_failures, idle_for }
    }
}

/// Joins whatever transaction is open, so that a job exists if and only if what
/// it is about exists too.
pub(crate) async fn enqueue(connection: &mut PgConnection, job: NewJob) -> StoreResult<()> {
    sqlx::query(
        "insert into jobs (id, kind, lane, payload, available_at, max_failures, unique_key)
         values ($1, $2, $3, $4, now() + make_interval(secs => $5), $6, $7)
         on conflict (unique_key) where status = 'ready' do update
             set payload = excluded.payload, available_at = excluded.available_at",
    )
    .bind(Uuid::now_v7())
    .bind(job.kind)
    .bind(job.lane.as_str())
    .bind(storable(&job.payload)?)
    .bind(seconds(job.delay))
    .bind(job.max_failures)
    .bind(job.unique_key)
    .execute(&mut *connection)
    .await
    .or_failed()?;
    notify(connection, Signal::Jobs).await
}

/// Like [`enqueue`], but it also takes the place of one that somebody is working
/// on. They find out as soon as they renew it or use it to write.
pub(crate) async fn enqueue_instead(connection: &mut PgConnection, job: NewJob) -> StoreResult<()> {
    sqlx::query("delete from jobs where unique_key = $1 and status = 'running'")
        .bind(&job.unique_key)
        .execute(&mut *connection)
        .await
        .or_failed()?;
    enqueue(connection, job).await
}

#[async_trait]
impl Jobs for Store {
    async fn enqueue(&self, job: NewJob) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        enqueue(&mut tx, job).await?;
        tx.commit().await.or_failed()
    }

    async fn claim(&self, lane: Lane, worker: &str, held: &[Uuid], lease: Duration) -> StoreResult<Claim> {
        let taken: Option<Row> = sqlx::query_as(
            "with next as (
                 select id, status = 'running' as orphan,
                        extract(epoch from now() - case status when 'running' then seen_at else available_at end)::float8
                            as idle
                 from jobs
                 where lane = $1 and status <> 'dead' and available_at <= now() and id <> all($4)
                 order by available_at, id
                 limit 1
                 for update skip locked
             )
             update jobs j set
                 status = 'running', worker = $2, attempt = j.attempt + 1, failures = j.failures + next.orphan::integer,
                 seen_at = now(), available_at = now() + make_interval(secs => $3)
             from next where j.id = next.id
             returning j.id, j.kind, j.payload, j.attempt, j.failures, j.max_failures, next.idle",
        )
        .bind(lane.as_str())
        .bind(worker)
        .bind(seconds(lease))
        .bind(held)
        .fetch_optional(&self.pool)
        .await
        .or_failed()?;
        if let Some(row) = taken {
            return Ok(Claim::Taken(row.into()));
        }
        let next_in: Option<f64> = sqlx::query_scalar(
            "select extract(epoch from min(available_at) - now())::float8 from jobs
             where lane = $1 and status <> 'dead' and id <> all($2)",
        )
        .bind(lane.as_str())
        .bind(held)
        .fetch_one(&self.pool)
        .await
        .or_failed()?;
        Ok(Claim::Nothing { next_in: next_in.map(|next| Duration::from_secs_f64(next.max(0.05))) })
    }

    async fn renew(&self, job: &Job, lease: Duration) -> StoreResult<bool> {
        let done = sqlx::query(
            "update jobs set available_at = now() + make_interval(secs => $3), seen_at = now()
             where id = $1 and attempt = $2 and status = 'running'",
        )
        .bind(job.id)
        .bind(job.attempt)
        .bind(seconds(lease))
        .execute(&self.pool)
        .await
        .or_failed()?;
        Ok(done.rows_affected() == 1)
    }

    async fn complete(&self, job: &Job) -> StoreResult<()> {
        sqlx::query("delete from jobs where id = $1 and attempt = $2 and status = 'running'")
            .bind(job.id)
            .bind(job.attempt)
            .execute(&self.pool)
            .await
            .or_failed()?;
        Ok(())
    }

    async fn retry(&self, job: &Job, delay: Duration, reason: &str) -> StoreResult<()> {
        self.give_back(job, delay, Some(reason)).await
    }

    async fn release(&self, job: &Job, delay: Duration) -> StoreResult<()> {
        self.give_back(job, delay, None).await
    }

    async fn bury(&self, job: &Job, reason: &str) -> StoreResult<()> {
        sqlx::query(
            "update jobs set status = 'dead', worker = null, last_error = $3
             where id = $1 and attempt = $2 and status = 'running'",
        )
        .bind(job.id)
        .bind(job.attempt)
        .bind(text(reason))
        .execute(&self.pool)
        .await
        .or_failed()?;
        Ok(())
    }

    async fn withdraw(&self, keys: &str) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        sqlx::query("delete from jobs where starts_with(unique_key, $1) and status <> 'dead'")
            .bind(keys)
            .execute(&mut *tx)
            .await
            .or_failed()?;
        notify(&mut tx, Signal::Withdrawn).await?;
        tx.commit().await.or_failed()
    }

    async fn stats(&self) -> StoreResult<QueueStats> {
        let (waiting, running, dead, oldest): (i64, i64, i64, f64) = sqlx::query_as(
            "select count(*) filter (where status = 'ready'),
                    count(*) filter (where status = 'running'),
                    count(*) filter (where status = 'dead'),
                    coalesce(extract(epoch from now() - min(available_at)
                        filter (where status = 'ready' and available_at <= now()))::float8, 0)
             from jobs",
        )
        .fetch_one(&self.pool)
        .await
        .or_failed()?;
        let count = |n: i64| u64::try_from(n).unwrap_or(0);
        Ok(QueueStats {
            waiting: count(waiting),
            running: count(running),
            dead: count(dead),
            oldest_waiting_seconds: Duration::from_secs_f64(oldest.max(0.0)).as_secs(),
        })
    }

    async fn has_worker(&self, besides: Option<&str>) -> StoreResult<bool> {
        // A dead process loses its connections, so nobody has to report in.
        sqlx::query_scalar(
            "select exists (select 1 from pg_stat_activity
                            where datname = current_database() and starts_with(application_name, $1)
                              and application_name is distinct from $2)",
        )
        .bind(WORKER)
        .bind(besides)
        .fetch_one(&self.pool)
        .await
        .or_failed()
    }
}

impl Store {
    /// `reason` is what went wrong, if anything did.
    async fn give_back(&self, job: &Job, delay: Duration, reason: Option<&str>) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        let done = sqlx::query(
            "update jobs set
                 status = 'ready', worker = null, available_at = now() + make_interval(secs => $3),
                 failures = failures + ($4::text is not null)::integer, last_error = coalesce($4, last_error)
             where id = $1 and attempt = $2 and status = 'running'",
        )
        .bind(job.id)
        .bind(job.attempt)
        .bind(seconds(delay))
        .bind(reason.map(text))
        .execute(&mut *tx)
        .await;
        match done {
            // Another one like it is waiting already, and will do.
            Err(error) if error.as_database_error().is_some_and(sqlx::error::DatabaseError::is_unique_violation) => {
                tx.rollback().await.or_failed()?;
                return self.complete(job).await;
            }
            done => done.or_failed()?,
        };
        notify(&mut tx, Signal::Jobs).await?;
        tx.commit().await.or_failed()
    }
}
