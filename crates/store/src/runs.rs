use astor_core::{
    domain::{
        Problem,
        message::{Block, Message, NewMessage},
        run::{Decision, Run, RunEvent, RunStatus},
    },
    ports::{
        Attempted, Calls, End, LogPage, NewJob, NewRun, RunLog, Runs, Signal, Start, StoreError, StoreResult, Ticket,
    },
};
use async_trait::async_trait;
use sqlx::{FromRow, PgConnection, types::Json};
use uuid::Uuid;

use crate::{
    SqlResult as _, Store, conversations, failure, files,
    jobs::{enqueue, enqueue_instead},
    memories,
    messages::{insert, show, storable},
    signals::{CHANNEL, encode, notify},
    text, word,
};

const COLUMNS: &str = "id, conversation_id, kind, status, problem, attempt";
/// Events read at a time, so that catching up with a long run stays light.
const PAGE: i64 = 1000;

#[derive(FromRow)]
struct Row {
    id: Uuid,
    conversation_id: Uuid,
    kind: String,
    status: String,
    problem: Option<Json<Problem>>,
    attempt: i32,
}

impl TryFrom<Row> for Run {
    type Error = StoreError;

    fn try_from(row: Row) -> StoreResult<Self> {
        Ok(Self {
            id: row.id,
            conversation_id: row.conversation_id,
            kind: word(&row.kind)?,
            status: word(&row.status)?,
            problem: row.problem.map(|json| json.0),
            attempt: row.attempt,
        })
    }
}

#[async_trait]
impl Runs for Store {
    async fn start(&self, run: NewRun, jobs: Vec<NewJob>) -> StoreResult<Option<Message>> {
        let NewRun { id, conversation, kind, start } = run;
        let mut tx = self.pool.begin().await.or_failed()?;
        // First of all, so that of two requests at once, the second waits here.
        sqlx::query("insert into runs (id, conversation_id, kind, status) values ($1, $2, $3, 'queued')")
            .bind(id)
            .bind(conversation)
            .bind(kind.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|error| match error.as_database_error().map(sqlx::error::DatabaseError::kind) {
                Some(sqlx::error::ErrorKind::UniqueViolation) => StoreError::Busy,
                Some(sqlx::error::ErrorKind::ForeignKeyViolation) => StoreError::NotFound("conversation"),
                _ => failure(error),
            })?;
        let message = match start {
            Start::Message { message, memory, title } => {
                if let Some(title) = title {
                    conversations::suggest_title(&mut tx, conversation, &title).await?;
                }
                files::attach(&mut tx, conversation, &message.content).await?;
                let message = insert(&mut tx, conversation, None, *message).await?;
                memories::change(&mut tx, memory).await?;
                Some(message)
            }
            Start::Again { message, notes } => {
                if let Some(notes) = notes {
                    sqlx::query("update messages set context = $2 where id = $1")
                        .bind(message)
                        .bind(notes.as_deref().map(text))
                        .execute(&mut *tx)
                        .await
                        .or_failed()?;
                }
                show(&mut tx, conversation, message).await?;
                None
            }
            Start::AsItIs => None,
        };
        for job in jobs {
            enqueue_instead(&mut tx, job).await?;
        }
        notify(&mut tx, Signal::Conversation(conversation)).await?;
        tx.commit().await.or_failed()?;
        Ok(message)
    }

    async fn get(&self, id: Uuid) -> StoreResult<Run> {
        let sql = format!("select {COLUMNS} from runs where id = $1");
        let row: Result<Row, _> = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(id).fetch_one(&self.pool).await;
        row.or_missing("run")?.try_into()
    }

    async fn last(&self, conversation: Uuid) -> StoreResult<Option<Run>> {
        let sql =
            format!("select {COLUMNS} from runs where conversation_id = $1 order by started_at desc, id desc limit 1");
        let row: Result<Option<Row>, _> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(conversation).fetch_optional(&self.pool).await;
        row.or_failed()?.map(Run::try_from).transpose()
    }

    async fn any_active(&self) -> StoreResult<bool> {
        let sql = "select exists (select from runs where status in ('queued', 'running'))";
        sqlx::query_scalar(sql).fetch_one(&self.pool).await.or_failed()
    }

    async fn request_cancel(&self, id: Uuid) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        let (status, conversation): (String, Uuid) =
            sqlx::query_as("select status, conversation_id from runs where id = $1 for update")
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .or_missing("run")?;
        match word(&status)? {
            RunStatus::Queued => {
                let end = End { status: RunStatus::Cancelled, problem: None };
                close(&mut tx, id, conversation, &end, 0).await?;
            }
            RunStatus::Running => {
                sqlx::query("update runs set cancel_requested_at = coalesce(cancel_requested_at, now()) where id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .or_failed()?;
                notify(&mut tx, Signal::Control(id)).await?;
            }
            _ => {}
        }
        tx.commit().await.or_failed()
    }

    async fn cancel_requested(&self, id: Uuid) -> StoreResult<bool> {
        sqlx::query_scalar("select cancel_requested_at is not null from runs where id = $1")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .or_missing("run")
    }

    async fn begin(&self, ticket: Ticket) -> StoreResult<Run> {
        let sql = format!(
            "update runs set status = 'running', attempt = $2
             where id = $1 and status in ('queued', 'running') and attempt < $2
             returning {COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(ticket.run)
            .bind(ticket.attempt)
            .fetch_optional(&self.pool)
            .await
            .or_failed()?;
        if let Some(row) = row {
            return row.try_into();
        }
        let run = Runs::get(self, ticket.run).await?;
        if run.status.is_over() { Ok(run) } else { Err(StoreError::Superseded) }
    }

    async fn append(&self, ticket: Ticket, message: NewMessage) -> StoreResult<Message> {
        let mut tx = self.pool.begin().await.or_failed()?;
        let conversation = hold(&mut tx, ticket).await?;
        let message = insert(&mut tx, conversation, Some(ticket.run), message).await?;
        notify(&mut tx, Signal::Conversation(conversation)).await?;
        tx.commit().await.or_failed()?;
        Ok(message)
    }

    async fn finish(&self, ticket: Ticket, end: &End, after: i32, then: Vec<NewJob>) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        let conversation = hold(&mut tx, ticket).await?;
        close(&mut tx, ticket.run, conversation, end, after).await?;
        for job in then {
            enqueue(&mut tx, job).await?;
        }
        tx.commit().await.or_failed()
    }
}

/// Makes sure that whoever writes still has the run, and that nobody takes it
/// before the transaction ends. Returns the conversation.
async fn hold(connection: &mut PgConnection, ticket: Ticket) -> StoreResult<Uuid> {
    let held: Option<Uuid> = sqlx::query_scalar(
        "select conversation_id from runs where id = $1 and attempt = $2 and status = 'running' for share",
    )
    .bind(ticket.run)
    .bind(ticket.attempt)
    .fetch_optional(&mut *connection)
    .await
    .or_failed()?;
    match held {
        Some(conversation) => Ok(conversation),
        None => Err(lost(connection, ticket.run).await?),
    }
}

/// Why a write was refused.
async fn lost(connection: &mut PgConnection, run: Uuid) -> StoreResult<StoreError> {
    let exists: bool = sqlx::query_scalar("select exists (select 1 from runs where id = $1)")
        .bind(run)
        .fetch_one(connection)
        .await
        .or_failed()?;
    Ok(if exists { StoreError::Superseded } else { StoreError::NotFound("run") })
}

/// Ends a run and its log at the same time.
pub(crate) async fn close(
    connection: &mut PgConnection,
    run: Uuid,
    conversation: Uuid,
    end: &End,
    after: i32,
) -> StoreResult<()> {
    let event = RunEvent::Done { status: end.status, error: end.problem.clone() };
    sqlx::query("update runs set status = $2, problem = $3, finished_at = now() where id = $1")
        .bind(run)
        .bind(end.status.as_str())
        .bind(end.problem.as_ref().map(storable).transpose()?)
        .execute(&mut *connection)
        .await
        .or_failed()?;
    sqlx::query("insert into run_events (run_id, position, event) values ($1, $2, $3::json)")
        .bind(run)
        .bind(after + 1)
        .bind(json(&event)?)
        .execute(&mut *connection)
        .await
        .or_failed()?;
    notify(&mut *connection, Signal::Log(run)).await?;
    notify(connection, Signal::Conversation(conversation)).await
}

fn json(event: &RunEvent) -> StoreResult<String> {
    serde_json::to_string(event).map_err(|error| StoreError::Failed(error.into()))
}

#[async_trait]
impl RunLog for Store {
    async fn length(&self, run: Uuid) -> StoreResult<i32> {
        sqlx::query_scalar("select coalesce(max(position), 0) from run_events where run_id = $1")
            .bind(run)
            .fetch_one(&self.pool)
            .await
            .or_failed()
    }

    async fn append(&self, ticket: Ticket, after: i32, events: &[RunEvent]) -> StoreResult<()> {
        let events = events.iter().map(json).collect::<StoreResult<Vec<_>>>()?;
        let mut connection = self.pool.acquire().await.or_failed()?;
        // One statement, since this happens many times a second.
        let (added, _): (i64, Option<()>) = sqlx::query_as(
            "with mine as (
                 select id from runs where id = $1 and attempt = $2 and status = 'running' for share
             ), added as (
                 insert into run_events (run_id, position, event)
                 select mine.id, $3 + new.at::integer, new.event::json
                 from mine, unnest($4::text[]) with ordinality as new (event, at)
                 returning 1
             )
             select count(*), pg_notify($5, $6) from added",
        )
        .bind(ticket.run)
        .bind(ticket.attempt)
        .bind(after)
        .bind(&events)
        .bind(CHANNEL)
        .bind(encode(Signal::Log(ticket.run)))
        .fetch_one(&mut *connection)
        .await
        .or_failed()?;
        if added == 0 && !events.is_empty() {
            return Err(lost(&mut connection, ticket.run).await?);
        }
        Ok(())
    }

    async fn read(&self, run: Uuid, after: i32) -> StoreResult<LogPage> {
        // One statement, so that the end cannot come between its two halves.
        let rows: Vec<(String, Option<i32>, Option<String>)> = sqlx::query_as(
            "select r.status, e.position, e.event::text
             from runs r left join run_events e on e.run_id = r.id and e.position > $2
             where r.id = $1 order by e.position limit $3",
        )
        .bind(run)
        .bind(after)
        .bind(PAGE)
        .fetch_all(&self.pool)
        .await
        .or_failed()?;
        let status: RunStatus = word(&rows.first().ok_or(StoreError::NotFound("run"))?.0)?;
        let whole = i64::try_from(rows.len()).is_ok_and(|rows| rows < PAGE);
        let events = rows.into_iter().filter_map(|(_, position, event)| Some((position?, event?))).collect();
        Ok(LogPage { events, closed: whole && status.is_over() })
    }
}

#[async_trait]
impl Calls for Store {
    async fn ask(&self, ticket: Ticket, tool_use_id: &str) -> StoreResult<Option<Decision>> {
        let mut tx = self.pool.begin().await.or_failed()?;
        hold(&mut tx, ticket).await?;
        sqlx::query("insert into tool_calls (run_id, tool_use_id) values ($1, $2) on conflict do nothing")
            .bind(ticket.run)
            .bind(tool_use_id)
            .execute(&mut *tx)
            .await
            .or_failed()?;
        tx.commit().await.or_failed()?;
        self.decision(ticket.run, tool_use_id).await
    }

    async fn decide(&self, run: Uuid, tool_use_id: &str, decision: &Decision) -> StoreResult<bool> {
        let mut tx = self.pool.begin().await.or_failed()?;
        let done = sqlx::query(
            "update tool_calls c set decision = $3 from runs r
             where c.run_id = $1 and c.tool_use_id = $2 and c.decision is null and c.started_at is null
               and r.id = c.run_id and r.status = 'running'",
        )
        .bind(run)
        .bind(tool_use_id)
        .bind(storable(decision)?)
        .execute(&mut *tx)
        .await
        .or_failed()?;
        notify(&mut tx, Signal::Control(run)).await?;
        tx.commit().await.or_failed()?;
        Ok(done.rows_affected() == 1)
    }

    async fn decision(&self, run: Uuid, tool_use_id: &str) -> StoreResult<Option<Decision>> {
        let decision: Option<Option<Json<Decision>>> =
            sqlx::query_scalar("select decision from tool_calls where run_id = $1 and tool_use_id = $2")
                .bind(run)
                .bind(tool_use_id)
                .fetch_optional(&self.pool)
                .await
                .or_failed()?;
        Ok(decision.flatten().map(|json| json.0))
    }

    async fn look(&self, run: Uuid, tool_use_id: &str) -> StoreResult<Attempted> {
        let row: Option<(bool, Option<Json<Block>>)> = sqlx::query_as(
            "select started_at is not null, result from tool_calls where run_id = $1 and tool_use_id = $2",
        )
        .bind(run)
        .bind(tool_use_id)
        .fetch_optional(&self.pool)
        .await
        .or_failed()?;
        Ok(match row {
            Some((_, Some(result))) => Attempted::Finished(Box::new(result.0)),
            Some((true, None)) => Attempted::Unknown,
            Some((false, None)) | None => Attempted::Never,
        })
    }

    async fn start(&self, ticket: Ticket, tool_use_id: &str) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        hold(&mut tx, ticket).await?;
        sqlx::query(
            "insert into tool_calls (run_id, tool_use_id, started_at) values ($1, $2, now())
             on conflict (run_id, tool_use_id) do update set started_at = now()",
        )
        .bind(ticket.run)
        .bind(tool_use_id)
        .execute(&mut *tx)
        .await
        .or_failed()?;
        tx.commit().await.or_failed()
    }

    async fn finish(&self, ticket: Ticket, tool_use_id: &str, result: &Block) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        hold(&mut tx, ticket).await?;
        sqlx::query("update tool_calls set result = $3 where run_id = $1 and tool_use_id = $2")
            .bind(ticket.run)
            .bind(tool_use_id)
            .bind(storable(result)?)
            .execute(&mut *tx)
            .await
            .or_failed()?;
        tx.commit().await.or_failed()
    }
}
