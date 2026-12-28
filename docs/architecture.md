# Architecture

This explains how Astor is built and why it can be trusted with work that takes a while. It is for whoever is going to
change it. [api.md](api.md) is the reference for whoever only uses it.

## The shape

The rules are in the middle and know nothing about the outside. Everything that they need from it is a trait, which we
call a port, in [`crates/core/src/ports`](../crates/core/src/ports). The crates around it implement those traits.

```mermaid
flowchart TB
  subgraph api [api: the program]
    http[http] ~~~ adapters[adapters: Ollama, runner, speech]
  end
  core([core: domain, use cases, agent, ports])
  api --> core
  store[store: Postgres] --> core
  api --> store
  core --> protocol[protocol]
  runner[runner: the tools] --> protocol
  speech[speech: ears and voices]
```

| Where | What is there |
|---|---|
| `core/domain` | Decisions as plain functions: what a call may do, when to summarize, what is worth remembering. No waiting, no clock, no database, so their tests are tables |
| `core/chat.rs`, `core/memory` | What a person can ask for: send, answer again, undo, remember |
| `core/agent` | The loop that asks the model, does what it calls for, and shows it the results |
| `core/jobs` | The kinds of background work, and the worker that takes them from the queue |
| `core/ports` | What all of that needs: `Conversations`, `Runs`, `Jobs`, `LanguageModel`, `Workspace`… |
| `store` | Those ports on Postgres. A method is a fact about the business, such as "this message was sent", and all that makes it true is saved in one transaction |
| `api/adapters` | The ports that talk to other programs |
| `api/parts.rs` | Puts it all together. The only file that knows who implements what |

Two rules keep it this way. `store` is the only crate that may depend on `sqlx`, and [`deny.toml`](../deny.toml)
enforces it. `core` knows no database and no web framework, so nearly everything in it is tested in memory, in
milliseconds.

## A message, from start to end

```mermaid
sequenceDiagram
  participant P as your page
  participant A as api
  participant D as Postgres
  participant W as worker
  participant M as model
  P->>A: POST /conversations/{id}/messages
  A->>D: message + run + job, in one transaction
  A-->>P: 202, run_id
  P->>A: GET /runs/{id}/events
  D--)W: there is a job
  W->>D: takes it for 30 s, and keeps renewing
  loop until there is nothing left to do
    W->>M: the thread so far
    M-->>W: text and calls, as they are written
    W->>D: events, every 50 ms
    D--)A: the log grew
    A-->>P: events
    W->>D: the finished message
    W->>W: runs the calls, after asking if it has to
    W->>D: their results
  end
  W->>D: end of the run + jobs that follow, in one transaction
```

The API and the worker never talk to each other. The API writes what has to be done, the worker writes what happened,
and `pg_notify` taps the other on the shoulder. A tap carries no news, so losing one costs a little time and nothing
else: whoever runs or follows an answer also looks every 5 seconds, and a worker looks for jobs every 30.

Following a run is reading its log from a position. That is why a page can be closed and opened again, or two pages can
follow the same answer: each one asks for what comes after the last event it saw.

## The queue

Jobs are rows, taken with `for update skip locked`, so any number of workers can share them.

- **A job exists if and only if its cause does.** It is written in the transaction of the message that asked for it.
  There is no moment when one is saved and the other is not.
- **A worker borrows a job for 30 seconds** and renews that every 10. If it dies, the job is up for grabs when the time
  ends.
- **Only the latest worker may write.** Each time a job is taken, its `attempt` grows. Every write of a run carries that
  number, and the database refuses an old one. A worker that froze for a minute and woke up cannot damage the work of
  the one that took its place.
- **Two lanes.** Answers never wait for housekeeping, however much of it there is.
- **Failing is part of the plan.** A job that fails is tried again after a delay that doubles each time, with some
  randomness in it. One that keeps failing is set aside for two weeks, for somebody to look at.
- **Giving way is not failing.** A background job that finds the model busy or unloaded goes back to the queue, and
  nothing is counted against it. After a week of waiting, it is dropped.

| Job | Lane | What for |
|---|---|---|
| `run` | interactive | Answers a message, or summarizes the conversation |
| `warm_up` | interactive | Loads the model while the user is still speaking |
| `title` | background | Names a conversation after its first answer |
| `learn` | background | Looks for what a message says about the user, 30 seconds after it |
| `clean` | background | Deletes old logs, every hour |

## When something breaks

| What happens | What Astor does |
|---|---|
| The page closes | Nothing. The answer goes on, and the page catches up when it returns |
| The worker is told to stop | It hands its answers to another worker, which goes on from the last saved step. Without another one, they end as `interrupted` |
| The worker is killed | Another one takes over up to 30 seconds later |
| It was killed while a command ran | The next worker does not run it again. It tells the model that the command may have been done, in whole or in part, and to check first |
| Nobody looked after a run for more than 10 minutes | It ends as `interrupted`. Nobody wants yesterday's task to start running commands because the computer was turned on |
| The database goes away | Workers stop at the first write that fails, and try again when it returns |
| Ollama or the runner goes away | The run fails and says so, and can be answered again |
| The speech service goes away | Everything else keeps working |

The agent can be picked up anywhere because its loop keeps nothing in memory: at every turn, it reads the thread and
works out what comes next. That decision is a pure function, [`Progress::next`](../crates/core/src/domain/progress.rs).

## The agent

A run asks the model for an answer, does what it calls for, shows it the results, and repeats until the model stops
calling. The model has eight tools: read, list, find, search, edit, write, delete, and run a command.

- **Permission** depends on the mode of the conversation: `plan` only looks, `ask` asks before every edit and command,
  `accept_edits` asks before commands and before edits to what editors run by themselves, and `auto` asks only when a
  call may be a quote from a file. A command that the user allowed for good has to be exactly the same the next time.
- **Every edit is kept whole**, before and after. That is what the user sees before saying yes, and what makes undo
  safe: it refuses to erase something newer.
- **Effort** buys real things, since these models have no hidden reasoning: more steps, a plan first, and one or two
  rounds of the model reviewing its own diff.
- **Going in circles is noticed.** The same call may run three times with no file changed in between. The fourth time,
  the model gets a warning instead, and the fifth ends the run.

### The context window

Small computers read a prompt slowly, at a few hundred tokens a second, so the difference between a pleasant assistant
and an unusable one is not reading the same thing twice. Ollama keeps what it has read, as long as the next prompt
starts with exactly the same bytes. Everything here protects that:

- Astor writes the prompt itself, instead of leaving it to Ollama, and replays what the model wrote byte for byte.
- The system prompt is the same in every conversation. Facts that change, such as the folder, the date, or what is known
  about the user, travel with the message they belong to, and are saved with it.
- When the thread fills most of the window, 65% unless the settings say otherwise, its start gives way to a summary. The
  request for that summary extends the prompt that was just read, so it is cheap too.

## The memory

```mermaid
flowchart LR
  message --> own[only the user's own words]
  own --> rules{rules: could it say something about them?}
  rules -- no, nearly always --> nothing
  rules -- yes --> later[a job, 30 s later]
  later --> model[a model points at a piece]
  model --> check{rules: is it theirs, lasting, safe?}
  check --> compare[a model compares it with what is known]
  compare --> memory[(memory)]
```

What is kept is always a piece of what the user wrote, letter by letter. A model may point at it, and never writes it.
What was pasted, quoted, or attached does not count. So a web page or a file cannot plant something in the memory, and
the worst that a model can do is to miss something, or to keep words of the user that were not worth keeping.

"Remember that…" and "forget that…" are understood without a model. What they change is saved in the same transaction as
the message, so it is already done when the answer starts.

**Forgetting is for good.** It takes along whatever the memory had replaced, the line about it in what past
conversations were told, and all that is still waiting to be learned, which could bring it back. Correcting a memory
does the same to its old text. Two things are out of its reach: the messages themselves, which go away with their
conversation, and a summary that a model wrote while the memory was known.

The words that these rules look for are data, one file per language in [`crates/core/lexicon`](../crates/core/lexicon).

## The voice

`speech` is a separate program, with its own memory limit and no way to the internet. It hears in four steps: a voice
detector, a transcriber, a judge of whether a sentence is over, and the rules that join them, in
[`listen.rs`](../crates/speech/src/listen.rs).

To speak, it first finds out the language of the sentence, by its words and by what was said before. That decides how
the text is read, as `src/main.rs` or `3.2s` become words before they reach a voice, and who reads it: there is one
voice for each language, so that nobody has to speak English with the accent of another country. The engines are tried in
order: the one chosen, the other lifelike one, and the light one, which works without a graphics card.

The model and the voice share the graphics card. Ollama fits a model into whatever room it finds, so before a model
is loaded, the voice is asked to claim its room. Then both stay, and neither has to leave when the other works.

## Growing

- **More workers**: `docker compose up --scale worker=3`. The queue, the leases, and the numbered attempts are made for
  it.
- **More APIs**: they keep nothing between requests, so any of them can answer any request, or continue any stream.
- **One graphics card is still one graphics card.** Within a process, answers take turns, and people go before
  background work. Between processes, it is Ollama that puts them in line. With more cards, the next step would be to
  choose which worker takes which model, which is a column in `jobs`.
- **More than one person** would take accounts, and an owner on every row. It was left out on purpose.

`/metrics` has the size of the queue and the age of its oldest job, which is the number to watch.
