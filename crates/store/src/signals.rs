use std::time::Duration;

use astor_core::ports::{Signal, Signals, StoreResult, Subscription};
use sqlx::{PgConnection, PgPool, postgres::PgListener};
use tokio::{sync::broadcast, time::sleep};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::SqlResult as _;

pub(crate) const CHANNEL: &str = "astor";

/// Passes signals between processes through Postgres, which sends each one only
/// when the transaction that caused it is committed.
pub struct PostgresSignals(broadcast::Sender<Signal>);

impl PostgresSignals {
    /// Listens until told to stop, with a connection of its own.
    pub async fn listen(pool: &PgPool, stop: CancellationToken) -> StoreResult<Self> {
        let listener = connect(pool).await.or_failed()?;
        let (sender, _) = broadcast::channel(1024);
        let relay = relay(pool.clone(), listener, sender.clone());
        tokio::spawn(async move { stop.run_until_cancelled(relay).await });
        Ok(Self(sender))
    }
}

/// Passes on what it hears, for good. Sending fails when nobody is subscribed at
/// the moment, which is fine.
async fn relay(pool: PgPool, mut listener: PgListener, sender: broadcast::Sender<Signal>) {
    loop {
        while let Ok(Some(notification)) = listener.try_recv().await {
            let _ = sender.send(decode(notification.payload()));
        }
        tracing::warn!("lost the connection that receives signals");
        listener = reconnect(&pool).await;
        tracing::info!("receiving signals again");
        let _ = sender.send(Signal::Missed);
    }
}

async fn reconnect(pool: &PgPool) -> PgListener {
    loop {
        match connect(pool).await {
            Ok(listener) => break listener,
            Err(error) => tracing::debug!(%error, "still no signals"),
        }
        sleep(Duration::from_secs(1)).await;
    }
}

async fn connect(pool: &PgPool) -> Result<PgListener, sqlx::Error> {
    let mut listener = PgListener::connect_with(pool).await?;
    // Left to itself, it tries again without a pause and without saying so.
    listener.eager_reconnect(false);
    listener.listen(CHANNEL).await?;
    Ok(listener)
}

impl Signals for PostgresSignals {
    fn subscribe(&self) -> Subscription {
        Subscription::new(self.0.subscribe())
    }
}

pub(crate) async fn notify(connection: &mut PgConnection, signal: Signal) -> StoreResult<()> {
    let query = sqlx::query("select pg_notify($1, $2)").bind(CHANNEL).bind(encode(signal));
    query.execute(connection).await.or_failed()?;
    Ok(())
}

pub(crate) fn encode(signal: Signal) -> String {
    match signal {
        Signal::Jobs => "jobs".to_owned(),
        Signal::Log(run) => format!("log {run}"),
        Signal::Control(run) => format!("control {run}"),
        Signal::Conversation(id) => format!("conversation {id}"),
        Signal::Withdrawn => "withdrawn".to_owned(),
        Signal::Memories => "memories".to_owned(),
        Signal::Missed => "missed".to_owned(),
    }
}

fn decode(payload: &str) -> Signal {
    let (kind, id) = payload.split_once(' ').unwrap_or((payload, ""));
    let of = |signal: fn(Uuid) -> Signal| id.parse().map_or(Signal::Missed, signal);
    match kind {
        "jobs" => Signal::Jobs,
        "log" => of(Signal::Log),
        "control" => of(Signal::Control),
        "conversation" => of(Signal::Conversation),
        "withdrawn" => Signal::Withdrawn,
        "memories" => Signal::Memories,
        // A signal of a later version is still a reason to look.
        _ => Signal::Missed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_survive_the_trip() {
        let id = Uuid::now_v7();
        for signal in [
            Signal::Jobs,
            Signal::Log(id),
            Signal::Control(id),
            Signal::Conversation(id),
            Signal::Withdrawn,
            Signal::Memories,
            Signal::Missed,
        ] {
            assert_eq!(decode(&encode(signal)), signal);
        }
        assert_eq!(decode("log x"), Signal::Missed);
    }
}
