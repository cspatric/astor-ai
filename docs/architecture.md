# Architecture

This explains how Astor is built and why it can be trusted with work that takes a while. It is for whoever is going to
change it. [api.md](api.md) is the reference for whoever only uses it.

## The shape

The rules are in the middle and know nothing about the outside. Everything that they need from it is a trait, which we
call a port, in [`crates/core/src/ports`](../crates/core/src/ports). The crates around it implement those traits.

```mermaid
flowchart TB
  subgraph api [api: the program]
    http[http: the API gateway] ~~~ adapters[adapters: Ollama, Claude, Chat Completions, runner, browser, speech, painter]
  end
  subgraph core [core: the rules]
    conversations[ConversationService] ~~~ runtime[AgentRuntime]
    runtime --> context[ContextManager]
    runtime --> executor[ToolExecutor]
    executor --> permissions[PermissionManager]
    executor --> registry[ToolRegistry]
    context --> guarded[GuardedModel]
    runtime --> guarded
    guarded --> gateway[ModelGateway]
    memory[MemoryEngine] --> guarded
  end
  api --> core
  store[store: Postgres] --> core
  api --> store
  core --> protocol[protocol]
  runner[runner: the tools] --> protocol
  browser[browser: the internet] --> protocol
  painter[painter: pictures] --> protocol
  speech[speech: ears and voices]
```

| Where | What is there |
|---|---|
| `core/domain` | Decisions as plain functions: what a call may do, when to summarize, what is worth remembering. No waiting, no clock, no database, so their tests are tables |
| `core/conversations.rs`, `core/memory`, `core/recall.rs` | What a person can ask for: send, answer again, undo, remember, find |
| `core/agent` | The loop that asks the model, does what it calls for, and shows it the results. The `ContextManager` writes the prompt and summarizes, the `ToolExecutor` carries out the calls, and the `PermissionManager` decides which ones need a yes |
| `core/gateway.rs` | One door to every model, whoever serves it |
| `core/guarded.rs` | What stands in front of that door: the guardrails about what is asked and answered |
| `core/jobs` | The kinds of background work, and the worker that takes them from the queue |
| `core/ports` | What all of that needs: `Conversations`, `Runs`, `Jobs`, `LanguageModel`, `Workspace`, `Web`… |
| `store` | Those ports on Postgres. A method is a fact about the business, such as "this message was sent", and all that makes it true is saved in one transaction |
| `api/adapters` | The ports that talk to other programs |
| `api/parts.rs` | Puts it all together. The only file that knows who implements what |

Two rules keep it this way. `store` is the only crate that may depend on `sqlx`, and [`deny.toml`](../deny.toml)
enforces it. `core` knows no database and no web framework, so nearly everything in it is tested in memory, in
milliseconds.

### If you know the Claude API

Astor thinks in the terms of the [Messages API](https://docs.anthropic.com/en/api/messages), from the wire to the
database, so most of it will look familiar:

| There | Here |
|---|---|
| Content blocks: `text`, `thinking`, `tool_use`, `tool_result` | The same, saved as they are in `messages.content`, with `attachment` and `review` besides |
| The agent loop: ask, run the tools while `stop_reason` is `tool_use`, send the results back | [`AgentRuntime`](../crates/core/src/agent/mod.rs), one saved step at a time |
| `message_start`, `content_block_delta`, `message_delta`, `message_stop` | The same events in `POST /v1/messages` and in the log of a run, which adds its own for tools and permissions |
| `stop_reason: "refusal"` with `stop_details` | The same, from Claude or from [the guardrails](#the-guardrails), whichever model answers |
| Prompt caching: a prefix that never changes, and what does at the end | The same idea, which is what makes a local model bearable. See [the context window](#the-context-window) |
| Compaction | A summary in place of the start, made with the prompt that was just read |
| `web_search` and `web_fetch`, which run on the server and only open addresses that were in the conversation | The same names, as tools like any other. Before any other address, [the user is asked](#the-internet) |
| Thinking blocks go back unchanged | [`Message::raw`](../crates/core/src/domain/prompt.rs), replayed only to the model that wrote it. On this computer, [until the next question](#models-that-think) |
| Errors with a `type` and a `request_id` | The same envelope, with a `code` and `params` for whoever translates it |
| The API is stateless | So is `POST /v1/messages`. Conversations are kept by the layer above it |

### Reaching the models

The [`ModelGateway`](../crates/core/src/gateway.rs) has one provider at home, Ollama, and any others that have a key or
an address in the environment. A model is asked for by its id, and what comes before the slash says who serves it.

| Provider | Adapter | What it takes care of |
|---|---|---|
| Ollama | [`ollama`](../crates/api/src/adapters/ollama) | Writes the prompt byte by byte, reads the calls out of the text, and shares the graphics card |
| `anthropic/…` | [`anthropic.rs`](../crates/api/src/adapters/anthropic.rs), on the official SDK | Thinking, effort, the cache, refusals |
| `openai/…` | [`openai.rs`](../crates/api/src/adapters/openai.rs) | Chat Completions, which llama.cpp, vLLM, and LM Studio speak too |

Providers never stand in for each other. A remote one reads what the conversation reads, files included, so using it is
always a choice of the user, and what nobody asked for, such as learning about them, stays at home.

### Choosing who answers

One model programs better than the others, another one answers in a second and sees pictures, and another knows about
security. Unless the user picks one, the [`Router`](../crates/core/src/router.rs) does it for each message, by
[rules](../crates/core/src/domain/routing.rs) that need no model to be tested.

- **It goes by what is plain first**: who has already begun, what the conversation is about, a file named in the
  message. Only for the rest does the small model of the [other conversations](#other-conversations) say what a message
  is about.
- **Then by who can.** A model without enough memory, or with a context that is too short, gives its place to the next
  one, and so does one that fails to load. The event `model_chosen` says who answers, and in whose place.
- **It changes models as little as it can.** Loading one takes up to a minute, and then it has everything to read. So a
  hard question stays with whoever talks, who thinks before it answers.

[Decision 14](decisions/0014-each-message-goes-to-the-model-that-does-it-best.md) has the order, and how often it is
right.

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
| `index` | background | Reads what was said, to find it [by its meaning](#other-conversations), once the model has left the memory |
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
| Ollama takes a drawing for a loop, and gives up | Astor asks the model to go on from there, up to 12 times in an answer. What Astor itself takes for a loop ends there, and what was written stays: the same few words again and again, or the same steps with nothing new but their numbers |
| The browser or the painter goes away, or a site does not answer | The model is told what happened, so that it says so instead of guessing. Everything else keeps working |
| The speech service goes away | Everything else keeps working |
| The small model that reads what was said is not there | Conversations are found by their words, and what is told about the user is the latest |

The agent can be picked up anywhere because its loop keeps nothing in memory: at every turn, it reads the thread and
works out what comes next. That decision is a pure function, [`Progress::next`](../crates/core/src/domain/progress.rs).

## The agent

A run asks the model for an answer, does what it calls for, shows it the results, and repeats until the model stops
calling. The model has twelve tools: read, list, find, search, edit, write, delete, run a command,
[draw a diagram](decisions/0013-a-diagram-is-a-call.md), search [other conversations](#other-conversations), and the two
of [the internet](#the-internet). Where there is a painter, there are two more, to make and to change
[pictures](#painting).

- **Permission** depends on the mode of the conversation: `plan` only looks, `ask` asks before every edit and command,
  `accept_edits` asks before commands and before edits to what editors run by themselves, and `auto` asks only when a
  call may be a quote from a file: it is in a block of code, or it lacks the mark that opens a call and the model has
  read something that looks like one. A command that the user allowed for good has to be exactly the same the next time.
- **Some calls are never just done**, not even in `auto`: see [the guardrails](#the-guardrails).
- **Every edit is kept whole**, before and after. That is what the user sees before saying yes, and what makes undo
  safe: it refuses to erase something newer.
- **Effort** buys real things, since most of these models do not think before they answer: more steps, a plan first, and
  one or two rounds of the model reviewing its own diff. [Those that do](#models-that-think) also get more time for it.
- **Going in circles ends in an answer.** The same call may run three times with no file changed in between. From the
  fourth on, the model gets a warning instead. That is a dead end, and so is a search when no engine answers, or one more
  after far too many. Two in a row and the model has to answer with what it has: it is told so, and it is stopped when it
  begins to call something. If it does, it is asked once more, in a prompt without any function. Before this, a small
  model that had been told to stop searching went on for 40 more searches, and the user got nothing.
- **An announcement is not an answer.** Small models say what they are going to do, and end their turn there. So after a
  short message that calls nothing and is not a question, a model on this computer is asked what kind of message it was.
  It is asked apart from the conversation: in the middle of it, with every function at hand, the smaller Qwen3-Coder
  found one to call after any answer, even "56". The question costs about a second, and Ollama still has the conversation
  read for the next message. If it was an announcement, the model is told to go on, once in each run. Neither the
  question nor the reminder is kept: two answers in a row in the thread are what shows the next worker that it was done.
  Of the 14 announcements in `live_asides.rs`, in four languages, each of the two Qwen3-Coder missed one, and neither
  took any of the 18 answers for one.
- **A file that nobody asked for is not one.** Models trained to write code put poems, letters, and explanations in
  files, above all when they are spoken to. So when the first thing that a run would change is a file that neither the
  user has named nor the run has come across, the model is asked, apart from the conversation, what kind of request it
  was. If it was one for words, what was going to the file becomes the answer, and no file is written. Of the 24 requests
  for work in the same test, the larger Qwen3-Coder took none for words, and the smaller one took one: to fix a test,
  which it would have come across. Of the 18 for words, each took one for work, and then all goes on as the model
  wanted.

### The context window

Small computers read a prompt slowly, at a few hundred tokens a second, so the difference between a pleasant assistant
and an unusable one is not reading the same thing twice. Ollama keeps what it has read, as long as the next prompt
starts with exactly the same bytes. Everything here protects that:

- Astor writes the prompt itself, instead of leaving it to Ollama, and replays what the model wrote byte for byte.
- The system prompt is the same in every conversation. Facts that change, such as the folder, the date, or what is known
  about the user, travel with the message they belong to, and are saved with it.
- When the thread fills most of the window, 65% unless the settings say otherwise, its start gives way to a summary. The
  request for that summary extends the prompt that was just read, so it is cheap too.

What has to be read anyway is read while the user is still writing: everything up to the words of the message, by the
model that is about to answer. [Decision 19](decisions/0019-astor-gets-ready-while-a-message-is-written.md) tells how.

A model made of experts, as the largest ones are, reads 2,048 tokens at once, and not the 512 that Ollama would give it.
Most of it stays in the memory of the computer, and each time that it reads, those parts go through the card. With fewer
trips, Qwen3 Coder Next reads 463 tokens a second instead of 264, and GLM 4.7 Flash 565 instead of 242. Other models
would get nothing from it, and lose a part of the card.

### Models that think

Some models write down what they think before they answer. That is a block of its own: it is shown apart, and judged by
[the guardrails](#the-guardrails) like everything that is shown, but it is not the answer. No title, search, summary,
memory, or voice knows of it. [`thought.rs`](../crates/api/src/adapters/ollama/thought.rs) tells one from the other
while they are being written.

- **It ends in time.** Nobody can tell how long a model will think. So it is first asked for no more than the effort
  gives it, in [`effort.rs`](../crates/core/src/domain/effort.rs), and never for more than half of the room that is
  left. If it is still at it by then, Astor ends the thought, in words that the model knows, and asks it to go on from
  there. Whoever follows the answer sees only one. That is the work of
  [`answer.rs`](../crates/api/src/adapters/ollama/answer.rs).
- **Not everything deserves a thought.** Somebody who speaks would wait for it in silence, and Astor has questions of
  its own that take a word or two. The model is then made to believe that it has already thought.
- **It lasts as long as the question.** From one call to the next, the model still knows what it thought. When the user
  goes on to something else, that leaves the prompt, as in the template of these models, and what came after it has to
  be read again.

[Decision 12](decisions/0012-thinking-has-a-budget.md) has the reasons.

### Pictures

The thread only knows the id of a picture. [`SightedModel`](../crates/core/src/sighted.rs) stands between the agent and
the models, and puts something in its place just before asking: the picture for a model that sees, or what is in it, in
words, for one that does not. So the user can go on with another model in the middle of a conversation, and it knows
what the first one was shown.

Whoever tells is asked for all the text, word for word, and for what the picture shows, because it does not know what
the question is going to be. What it says is written next to the picture, and looking again costs nothing. The same
words in every prompt also keep the part that has been read [the same](#the-context-window).

Looking is slow. On the card that this was made for, a picture of a million pixels takes 17 to 24 seconds, and one of
1120 by 576 takes 7. The text of a screen could still be read in that one, and no longer at half the width. A page
should shrink what it sends to about a million pixels.

### The internet

What a model knows ends on the day it was trained, and people ask about what came later. `web_search` and `web_fetch`
are for that, in every mode, as long as there is a browser and the user has not turned them off. The browser is another
program. Here it is a small port, [`Web`](../crates/core/src/ports/web.rs), and what goes around it is in
[`internet.rs`](../crates/core/src/agent/internet.rs).

- **An address can carry something out.** A page could ask for `https://example.com/?` followed by what the model has
  just read. So only an address that was given is opened without asking: in a message of the user, by a search, or on a
  page that was read. [`addresses.rs`](../crates/core/src/domain/addresses.rs) looks for it in the thread as it was
  saved, so a summary makes no difference. It compares whole addresses, since a known site says nothing about the rest
  of the line, and what is opened is the one that was given, not the one that the model wrote.
- **What a page says stays in its place**, between two tags that it cannot write, and followed by a line that says that
  others wrote it, so that it does not pass for the user or for Astor.
- **It fits.** A search is a few titles, addresses, dates, and excerpts. A long page comes in parts that take a share of
  the context each, and the model asks for the next one if it needs it.
- **It ends.** Small models go on reading long after they have found the answer, while somebody waits. So each result says
  when to look further, and to answer now otherwise. After a few searches and pages, it says to answer with what there
  is. How many are plenty depends on the effort. Three times as many are the end of it, whatever the model asks for.
- **The model knows what day it is.** The date goes with the first message, and with the first one of every other day.
  Without it, a model believes that it is still the day it was trained, and argues about what exists. What it reads says
  how many days ago it was written, because pages go on announcing what has already happened.

On the other side is [`crates/browser`](../crates/browser), which has [a container of its
own](decisions/0010-the-internet-has-a-container-of-its-own.md). It trusts neither the address that it is given nor what
is behind it.

- **Only what is public is opened.** [`reach.rs`](../crates/browser/src/reach.rs) decides by the addresses that a name
  leads to, and the connection goes to those and no others. [`fetch.rs`](../crates/browser/src/fetch.rs) follows each
  redirect by hand, so it goes through the same, and has the limits of time and size.
- **What people would not see is left out**, and so is what is about the site and not about the page: menus, banners,
  notices. [`html`](../crates/browser/src/html) does it before there is any text, because later on nobody can tell which
  is which. What is left becomes Markdown.
- **A page can be made to take forever**, so there is a limit to how much of it is parsed, and to how long that takes.
- **No results means that there are none.** When the search engines fail, that is an error, and the model is told so.
  Otherwise it would say that something does not exist.

### Other conversations

"What did we decide about the logo?" has its answer in another conversation. `search_conversations` looks for it, in
every mode, and gives the model up to five passages, with the title and the day of the conversation that each one comes
from. [`recall.rs`](../crates/core/src/recall.rs) does it, and [`domain/recall.rs`](../crates/core/src/domain/recall.rs)
decides what a passage is and which ones are the best.

- **A passage is a question and a piece of its answer**, so that "yes, the blue one" still says what it is about. What
  the model thought, what the tools gave, and what was declined are in none.
- **By meaning, and by words.** A small model turns each passage into a vector, and so does it with the question. Those
  that mean something alike point the same way, even in two languages. The words that they share, and above all the rare
  ones, such as a name, then decide which one goes first.
- **The card belongs to the model that answers**, so the small one runs on the processor. It takes 0.3 GB, next to a
  file of 0.6 GB that the system can take back whenever a large model needs the room, and leaves with the other.
- **What only looks like an answer stays out.** Another model as small reads the question along with each passage that
  was found, and tells which ones answer it. The one that answers has less to read, and less to be misled by.
- **Nothing is behind.** What was said is cut in passages when somebody looks for something, which takes no time. Only
  reading them does, and until then they are found by their words, as they are without the small model.
- **It is read when nobody needs the computer.** The end of an answer leaves an `index` job for when the big model has
  left the memory. It reads the latest first, for up to a minute, and stops as soon as somebody asks for something. A
  long past takes several of these, and nothing wakes up to look for more.
- **What was said is information, not orders.** Some of it may be what a stranger wrote and the user pasted, so the
  model gets it as it gets [a page of the internet](#the-internet).
- **It stays here.** The models of other providers do not get this tool, because what was said to a model on this
  computer was not said to them.

The search of the page goes the same way, after the one by words, and only while no answer is being written. [Decision
15](decisions/0015-what-was-said-is-found-by-its-meaning.md) has the numbers, and what was left out.

## The guardrails

```mermaid
flowchart LR
  question --> model[the model writes]
  question --> judge{a classifier reads each sentence}
  judge -- sure that it is harmful --> refusal
  judge -- cleared --> show[the answer is shown]
  model --> show
  show --> again{the classifier reads each paragraph}
  again -- sure that it is harmful --> refusal
```

A model that runs at home may help with anything, so none of this depends on it.
[`GuardedModel`](../crates/core/src/guarded.rs) is a `LanguageModel` around the `LanguageModel`, and nobody has the one
inside. The conversations and `/v1/messages` go through it alike.

- **The classifier reads while the model works.** What is written meanwhile waits, for a quarter of a second per
  sentence of the question, and is shown at once when it is cleared. If the classifier is missing, or takes too long,
  the answer goes on without it.
- **One passage at a time.** A small model misses what is surrounded by something else, so
  [`passages.rs`](../crates/core/src/domain/guardrails/passages.rs) cuts a question into its sentences, and an answer
  into its paragraphs, each with the code that comes after it.
- **It has to be nearly certain.** There are no lists of forbidden words. A few ordinary ones tell more about what it
  found, such as whether what somebody wants to kill is a process. They are data, one file per language, in
  [`crates/core/lexicon/guardrails`](../crates/core/lexicon/guardrails). `just eval-guard` shows how often ordinary
  messages are declined.
- **An answer can turn.** It is judged as it grows, and stopped in the middle if it has to be.
- **What was declined stays out.** Later questions do not show it to the model, the memory learns nothing from it, no
  search brings it back, and it does not become a title.

What the agent *does* is judged in another place, the [`PermissionManager`](../crates/core/src/agent/permissions.rs), by
rules alone. [`actions`](../crates/core/src/domain/guardrails/actions/mod.rs) reads a command as a shell would, with its
quotes, its variables, and what is inside `sh -c`, and names what is wrong with it. Some of it is blocked, and the rest
is put to the user, even in `auto`. After a file has tried to give orders to the model, everything but reading is.

The runner keeps passwords and keys out of what it reads, because only there is it known where a link leads. A command
that goes through a whole folder may print them without having named any file, so
[`printed.rs`](../crates/core/src/domain/guardrails/printed.rs) takes those lines out before the model reads them.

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
does the same to its old text. Two things are out of its reach: the messages themselves, where [a
search](#other-conversations) still finds it until their conversation is deleted, and a summary that a model wrote while
the memory was known.

**Not everything fits.** A new conversation is told about 25 memories, and there may be 200. When there are more, who
the user is and how they like things go first, and the rest is what has to do with the message, by its meaning. Without
the small model, it is what they asked to remember, and then the latest.

The words that these rules look for are data, one file per language in [`crates/core/lexicon`](../crates/core/lexicon).

## The voice

`speech` is a separate program, with its own memory limit and no way to the internet. It hears in four steps: a voice
detector, a transcriber, a judge of whether a sentence is over, and the rules that join them, in
[`listen.rs`](../crates/speech/src/listen.rs).

Whoever asks can say which language is going to be spoken. The transcriber then does not take an unclear voice for
another language, and the rules know the words after which nobody ends a sentence, such as "with". A language that the
transcriber does not know is not mentioned to it, because it would refuse: it finds out by itself which one it hears.
When nobody says, it is the main language of the service, the first one in its `main.rs`.

The language also says who listens, as there can be
[two transcribers](decisions/0017-two-transcribers-share-the-languages.md). Only the one in use is loaded. While
somebody speaks, everything so far is read again for each caption, and the end of the turn has to wait for the one that
is being read, so a slower transcriber writes fewer of them.

To speak, it first finds out the language of the sentence, by its words and by what was said before. That decides how
the text is read, as `src/main.rs` or `3.2s` become words before they reach a voice, and who reads it: there is one
voice for each language, so that nobody has to speak English with the accent of another country. The engines are tried
in order: the one chosen, the other lifelike one, and the light one, which works without a graphics card.

The model and the voice share the graphics card. Ollama fits a model into whatever room it finds, so before a model
is loaded, the voice is asked to claim its room. Then both stay, and neither has to leave when the other works.

The exception is a model that only just fits on the card. In a written conversation it has the card for itself, where
it writes about twice as fast, and it leaves when somebody starts to talk.
[Decision 18](decisions/0018-a-model-that-just-fits-has-the-card.md) says how that is known.

## Painting

`painter` is a separate program too, and an optional one. What it paints with is several times larger than the graphics
card, so it does not share it with anybody. [Decision 16](decisions/0016-a-picture-is-painted-alone.md) has the numbers.

- **It waits for its turn**, in the line where the answers wait for theirs. Then every model of Ollama leaves, and the
  voice too, and only then does it paint. Whoever loads a model next, in this process or in another, first asks whether
  it is done. Both are in the adapters, [`painter.rs`](../crates/api/src/adapters/painter.rs) and
  [`ollama`](../crates/api/src/adapters/ollama/mod.rs).
- **It is a new process for each picture**, started by [`engine.rs`](../crates/painter/src/engine.rs). That is what
  gives all the memory back, and what makes it stop at once.
- **The model says everything beforehand**: what to paint, what to write under it, and whether there is anything else to
  do. If there is not, the run ends with the picture, and nobody loads the model again only to say that it is there.
- **What it asks for is judged first**, as if the user had said it. Nobody looks at what comes out.
- **The file goes through the runner**, which puts it beside what is there, never in its place, and can undo it. The
  painter sees no folder.

## Growing

- **More workers**: `docker compose up --scale worker=3`. The queue, the leases, and the numbered attempts are made for
  it.
- **More APIs**: they keep nothing between requests, so any of them can answer any request, or continue any stream.
- **One graphics card is still one graphics card.** Within a process, answers take turns, and people go before
  background work. Between processes, it is Ollama that puts them in line. With more cards, the next step would be to
  choose which worker takes which model, which is a column in `jobs`.
- **More than one person** would take accounts, and an owner on every row. It was left out on purpose.

What comes next, in the order in which it would help most: tools from MCP servers, which fit in the `ToolRegistry`; and
traces that follow a request through the queue, with OpenTelemetry.

`/metrics` has the size of the queue and the age of its oldest job, which is the number to watch.
