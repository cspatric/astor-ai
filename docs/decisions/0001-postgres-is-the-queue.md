# 1. Postgres is the queue

**Problem.** An answer takes from seconds to many minutes. It has to survive a closed page and a dead process, and two
workers must never write the same one.

**Decision.** Jobs are rows in Postgres, taken with `for update skip locked` and held by a lease of 30 seconds.
`pg_notify` wakes the workers up.

**What it gives.** A message and the job that answers it are saved in one transaction, so there is never one without the
other. A run and the number of the worker that has it are in the same database, so an old worker can be refused in the
very write that would do the damage. And there is one less thing to install, back up, and watch.

**What was turned down.**

- *Redis, RabbitMQ, or NATS.* The message and its job would be in two places, and keeping them in step takes an outbox
  table: a queue in Postgres, plus a queue.
- *A library for queues in Postgres.* Each one owns its tables and its transactions. The two parts that matter here,
  saving the job with its cause and refusing writes from an old attempt, are the parts that they do not do.

**What it costs.** About 300 lines to take care of, with tests that kill workers in the middle. Postgres also has a
limit on jobs per second, thousands of times above what a graphics card can answer.
