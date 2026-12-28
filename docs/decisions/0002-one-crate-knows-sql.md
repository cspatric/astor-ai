# 2. One crate knows SQL

**Problem.** An earlier version had its rules spread over HTTP handlers and SQL. Testing a rule took a database, and
changing one took reading everything.

**Decision.** `core` has the rules and says what it needs in traits. `store` implements them on Postgres, `api` on
Ollama and the other services, and only [`parts.rs`](../../crates/api/src/parts.rs) knows who implements what.
`deny.toml` fails the build when another crate asks for `sqlx`.

A method of a trait is a fact about the business, not an operation on a table. `Runs::start` saves the message, moves
the conversation to it, changes the memory, starts the run, and queues its jobs, all or nothing.

**What was turned down.**

- *A repository for each table*, with `insert` and `update`. The transaction would have to be handed around by the
  rules, which would then know about it.
- *Generics instead of `dyn`.* They would save a pointer in calls that take milliseconds, and put a type parameter in
  every struct.
- *Hiding Postgres well enough to replace it.* The queue, the locks, and the search are written for it. The traits are
  there to keep the rules clean, not to change databases.

**What it costs.** `async_trait`, because traits with `async fn` cannot be used through `dyn` yet. And a suite in
[`core/src/testing`](../../crates/core/src/testing) that keeps the stand-ins honest: it runs against them and against
Postgres.
