//! A database for each test, in the server that `DATABASE_URL` points to.

use sqlx::{AssertSqlSafe, ConnectOptions as _, Connection as _, PgConnection, postgres::PgConnectOptions};
use uuid::Uuid;

use crate::Store;

/// Removed when the test ends.
pub struct TestDatabase {
    name: String,
    pub store: Store,
}

impl TestDatabase {
    pub async fn new() -> Self {
        Self::called("a test").await
    }

    /// With a name for the connections: see [`Store::open`].
    pub async fn called(name: &str) -> Self {
        let database = format!("astor_test_{}", Uuid::now_v7().simple());
        run(server(), format!("create database {database}")).await;
        let store = Store::open(&url(&database), name).await.expect("a new database works");
        Self { name: database, store }
    }

    /// For another process to use the same database.
    pub fn url(&self) -> String {
        url(&self.name)
    }

    pub async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(AssertSqlSafe(sql.to_owned())).fetch_one(self.store.pool()).await.expect("it gives a number")
    }

    /// Does to the data what only time or an accident would.
    pub async fn run(&self, sql: &str) {
        run(server().database(&self.name), sql.to_owned()).await;
    }
}

impl Drop for TestDatabase {
    fn drop(&mut self) {
        let sql = format!("drop database if exists {} with (force)", self.name);
        // The runtime of the test is ending, so this needs another one.
        let cleanup = std::thread::spawn(|| {
            tokio::runtime::Runtime::new().expect("a runtime").block_on(run(server(), sql));
        });
        let _ = cleanup.join();
    }
}

fn url(database: &str) -> String {
    server().database(database).to_url_lossy().into()
}

fn server() -> PgConnectOptions {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL points to a server where tests can create databases");
    url.parse().expect("DATABASE_URL is valid")
}

async fn run(options: PgConnectOptions, sql: String) {
    let mut connection = PgConnection::connect_with(&options).await.expect("the test database answers");
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(&mut connection).await.expect("the statement is valid");
}
