//! The queue in Postgres does what every queue must do.

use astor_store::{MIGRATOR, Store};
use sqlx::PgPool;

astor_core::test_queue!(#[sqlx::test(migrator = "MIGRATOR")] (pool: PgPool) => Store::new(pool));
