# Contributing

Thank you for wanting to. For anything bigger than a fix, open an issue first, so that we agree on it before you write
it. [docs/architecture.md](docs/architecture.md) is the best place to start reading.

## Setting up

You need the version of Rust in `rust-toolchain.toml`, which `rustup` installs by itself, along with `cmake`, a C++
compiler, Python 3, Docker, [just](https://just.systems), and [cargo-deny](https://embarkstudios.github.io/cargo-deny).

```bash
just db       # a Postgres for the tests, in memory
just check    # what CI checks
```

Tests do not need Ollama. The ones that do are ignored unless you ask for them, and `just eval` also needs `just up`:

```bash
MODEL=qwen3-coder:30b cargo test -p astor-api --test live_model -- --ignored --nocapture     # does it call tools well?
MODEL=qwen3-coder:30b cargo test -p astor-api --test live_memory -- --ignored --nocapture    # does it learn well?
MODEL=qwen3-coder:30b cargo test -p astor-api --test live_internet -- --ignored --nocapture  # does it look things up?
MODEL=qwen3-coder:30b cargo test -p astor-api --test live_recall -- --ignored --nocapture    # does it look for what was said before?
MODEL=qwen3-coder:30b cargo test -p astor-api --test live_creations -- --ignored --nocapture # does it make what can be shown?
MODEL=qwen3-coder:30b cargo test -p astor-api --test live_asides -- --ignored --nocapture    # does it judge itself well?
TALK=qwen3.5:9b cargo test -p astor-api --test live_wait -- --ignored --nocapture             # how long until it begins?
just eval --models qwen3-coder:30b                                                            # does it do the job?
```

Run them when you change a prompt, a tool, or a dialect, and say what the results were before and after.

## Where things go

**A tool.** Its name goes in `crates/protocol`. What the model reads about it, and who has to agree before it runs, in
`crates/core/src/domain/tools.rs`. What it does, in `crates/runner/src/tools`, or in
`crates/core/src/agent/internet.rs` if it looks something up on the internet. One that asks for something that Astor
knows, such as `search_conversations`, is a method of the `ToolExecutor`. One that only shows something, such as
`draw_diagram`, needs none of these: whoever shows the conversation does it, from the call.

**A search engine.** If SearXNG [knows it](https://docs.searxng.org/user/configured_engines.html), its name goes in
`docker/searxng/settings.yml`. Something else than SearXNG is an `Engine`, in `crates/browser/src`.

**A page that is read badly.** Put a small one of the same shape in `crates/browser/tests/pages`, beside the text that a
person would read there, and name both in `tests/reading.rs`. What decides is in `crates/browser/src/html`.

**A kind of background work.** Write a `Handler` in `crates/core/src/jobs`, a function that makes the job next to the
others in `mod.rs`, and add it to the worker in `crates/api/src/parts.rs`. A job can come back half done, so it has to
be safe to do again.

**A language to learn in.** Copy `crates/core/lexicon/en.toml`, translate its lists, and put the file in the folder that
`LEXICON_DIR` points to. In `compose.yaml`, that takes a volume and the variable in `x-astor`. Then write messages like
the ones in `crates/core/tests/memory/en.jsonl`, and check both:

```bash
LEXICON_DIR=$PWD/lexicons MEMORY_CASES=$PWD/cases cargo test -p astor-core --test memory_cases
```

**A language to speak.** Implement `Language`, in `crates/speech/src/language`, and give it to `astor_speech::run`. It
turns what is written into what is said: numbers, symbols, code. Its most common words and its own letters tell it apart
from the others. The ears understand many languages already. The lighter voice only speaks English, and the lifelike ones
speak with the accent of their recording: add one from the country, with its `locale`.

**Somebody who serves models.** Implement `LanguageModel` and `Models` in `crates/api/src/adapters`, as `openai.rs`
does, and add it to `others` in `crates/api/src/parts.rs`. `tests/providers.rs` has a server to test it with.

**A family of models.** Write a dialect in `crates/api/src/adapters/ollama`: `dialect.rs` says how to know its models,
`prompt` writes what they read, and `parser` reads the calls that they write. Test the prompt against the template that
the model comes with, as `tests/templates` does for Qwen3 and GLM.

## How we write

- Rules go in `core/domain`, as functions that decide and do nothing else. If a test needs a stand-in for something, the
  rule is probably in the wrong place.
- A test says what somebody would notice if it broke. We do not test the same thing twice at different levels.
- Comments say why. Names and types say what.
- What a user reads is short, and says what to do next.

A commit does one thing, builds, and passes. Its title follows [Conventional
Commits](https://www.conventionalcommits.org):

```
fix(runner): keep the permissions of an edited file
```
