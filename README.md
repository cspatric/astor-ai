<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
    <img src="docs/logo-light.svg" alt="Astor" width="180">
  </picture>
</p>

Astor is a coding assistant that runs entirely on your own computer. It chats, edits files, runs commands, looks things
up, listens, speaks, and gets to know you, with open models served by [Ollama](https://ollama.com). Nothing you say,
write, or show it leaves the machine, except for the words of its [searches on the internet](#the-internet), which you
can turn off, and what [models that live elsewhere](#other-models) read, if you add any.

This repository is the backend: an HTTP API, the worker that does the job behind it, and the services around them,
written in Rust.

- **An agent, not just a chat.** It reads, searches, edits, and runs things in a folder of yours, asks before it does,
  shows what it is about to change, and can undo every edit it made.
- **It looks things up.** What a model knows ends on the day it was trained. When a question needs more than that, Astor
  searches the internet, reads the pages, and says where the answer comes from.
- **Work that survives.** Answers are jobs in a queue. Close the connection or kill the worker, and the answer goes on
  from where it was, without running a command twice.
- **A memory of its own.** It picks up what you tell it about yourself, word for word, and never from a file it read.
  You can see all of it and correct it, and what you make it forget stays forgotten.
- **It finds what you talked about.** Ask what you decided about the logo last week, in any words or language, and it
  looks through your other conversations and says which one the answer comes from.
- **Limits that do not depend on the model.** What is asked, what is answered, and what the agent is about to do are
  checked from the outside, so a model without any limits gets the same ones. You choose which apply.
- **A voice.** You can talk to it and interrupt it. On a computer with an NVIDIA card, it breathes and changes its tone
  as a person does; on any other, a lighter voice takes its place.
- **The right model for each message.** One programs, another talks and sees, and another knows about security. Astor
  chooses, says who answered, lets it think first about what is hard, and falls back on another one when the memory is
  not enough. Or you choose.
- **Ready when you are.** While you write, it finds out who is going to answer, loads that model, and has it read all but
  your words. On the laptop below, a model of 9 billion parameters then begins to answer in half a second, and one of
  80 billion in 20.
- **Pictures.** With that card, it also paints what you describe, and changes the pictures in your folder.
- **The shape of the Claude API.** Content blocks, events, tools, stop reasons, and errors follow the Messages API, so
  its SDKs work with your local models, and Claude fits behind the same door as they do.
- **Made for small computers.** It was built on a laptop with a 6 GB graphics card, which the model and the voice share.

## Getting started

You need Linux, [Docker](https://docs.docker.com/engine/install/) 25 or later with Compose, [just](https://just.systems),
and [Ollama](https://ollama.com/download) with one of the models that Astor speaks to: Qwen3 Coder (about 16 GB of free
memory) or Qwen3 Coder Next (about 48 GB, or 20 GB for the smallest quantizations). Their relatives that are not only
for code take as much: Qwen3 30B, and Qwen3 Next 80B, which has a version that thinks before it answers.

```bash
ollama pull qwen3-coder:30b
ollama pull qwen3-embedding:0.6b    # finds what you talked about by its meaning: 0.6 GB, on the processor

git clone https://github.com/cspatric/astor-ai && cd astor-ai
just setup ~/projects             # the folder where the agent may work; writes .env
just models --guard --reranker    # the models that listen, speak, judge what is said, and refine searches: 2.1 GB
just up                           # builds everything the first time, then http://localhost:8780
```

Start a conversation in one of your folders, say something, and follow the answer as it is written (this uses `jq`):

```bash
api=http://localhost:8780/v1 json='content-type: application/json'

chat=$(curl -s $api/conversations -H "$json" -d "{\"workspace\": \"$HOME/projects/shop\"}" | jq -r .id)
run=$(curl -s $api/conversations/$chat/messages -H "$json" \
  -d '{"content": [{"type": "text", "text": "Why does the cart test fail?"}]}' | jq -r .run_id)
curl -N $api/runs/$run/events
```

Before it edits a file or runs a command, the agent sends `approval_requested` and waits. From another terminal, with
the same variables:

```bash
curl $api/runs/$run/approvals/toolu_… -H "$json" -d '{"decision": "allow"}'
```

There is also a stateless endpoint in the format of Anthropic's Messages API, so programs written for it can use your
local models by changing one address:

```python
from anthropic import Anthropic

astor = Anthropic(base_url="http://localhost:8780", api_key="not needed")
print(astor.messages.create(
    model="qwen3-coder:30b",
    max_tokens=300,
    messages=[{"role": "user", "content": "Write a haiku about borrow checkers."}],
).content[0].text)
```

[docs/api.md](docs/api.md) describes every route, event, and error.

### The internet

When an answer depends on something that may have changed, such as a version, a price, or the news, the agent looks it
up by itself, in every mode. The words of a search go to search engines, and a site can tell that somebody opened its
page. Nothing else of the conversation goes with them, and you are asked before it opens an address that did not come
from you, from a search, or from a page that it read.

To keep all of it at home, turn this off:

```bash
curl -s $api/settings | jq '.web_access = false' | curl -X PUT $api/settings -H "$json" -d @-
```

Searches and pages go through a service of their own, whose address the API and the worker get in `BROWSER_URL`. Without
it, the agent has no internet, and everything else works.

### A model for each thing

New conversations are in `auto`: for each message, Astor chooses the model that does it best. One is enough. These two go
well with the one that programs, even on a small computer:

```bash
ollama pull qwen3.5:9b       # talks, and sees pictures: 6.6 GB, and fast on a card of 6 GB
ollama pull glm-4.7-flash    # knows about security: 19 GB
```

Unless you say who does what, the largest one that was made to program does the programming, and the lightest one does
the talking:

```bash
curl -s $api/settings | jq '.roles.security = "glm-4.7-flash:latest"' | curl -X PUT $api/settings -H "$json" -d @-
```

A conversation can also have `coder` or `thinking` as its `model`, for whoever does that here, or the id of a model,
which then answers everything.

### Other models

Local models are always there. Next to them, Astor can use Claude, or any server of the Chat Completions API, such as
llama.cpp, vLLM, or LM Studio. Put the key or the address in `.env` and use `just up-cloud` instead of `just up`:

```bash
ANTHROPIC_API_KEY=…                                       # models such as anthropic/claude-opus-5-6
OPENAI_BASE_URL=http://host.docker.internal:8080/v1       # models such as openai/my-model
```

Each conversation uses the model that you choose for it, and Astor never goes from a local model to a remote one by
itself. With a remote one, what the conversation reads, your files included, goes to whoever serves it.

### A lifelike voice

With an NVIDIA card and its [container toolkit][toolkit]:

```bash
just models --lifelike    # 1.5 GB more
just up-gpu
```

`--omnivoice` gets another engine, 1 GB, with a richer intonation. Its license does not allow commercial use. With both
installed, you choose the voice, and each language can have its own.

You can also give it a voice from a recording of 5 to 15 seconds, of someone who agreed to it:

```bash
just voice emma "Emma" en-GB recording.wav "Everything that is said in the recording, word for word."
```

### Pictures

With the same card and toolkit, and room on a fast disk:

```bash
just models --painter    # 33 GB
just up-painter
```

"Draw me a poster of a jazz festival" then leaves a new file in the folder, and "make the sky of beach.png pink", a
changed copy. On a card of 6 GB, a picture takes about a minute and a half, and a change to one, two minutes. Nothing
else fits in there meanwhile, so the model that you talk to leaves the memory, and comes back for the next message.

The API and the worker get the address of the painter in `PAINTER_URL`. Without it, everything else works.

[toolkit]: https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/install-guide.html

### More languages to listen to

Astor understands 14 languages. This gets another transcriber, 0.9 GB, which knows 16 more, such as Russian, Turkish, and
Hindi, and makes fewer mistakes in Chinese:

```bash
just models --languages
```

## How it works

```mermaid
flowchart LR
  you([your page or program]) -->|HTTP, events| api
  subgraph astor [ ]
    api -->|saves the message and the job| db[(Postgres)]
    worker -->|takes jobs, saves each step| db
    worker -->|tools| runner
    worker -->|searches, pages| browser
    worker -.->|pictures| painter
    api -->|folders, undo| runner
    api --> speech
  end
  api & worker --> ollama([Ollama])
  api & worker -.->|only if you add them| cloud([Claude, other servers])
  runner --> files([your folder])
  browser --> internet([the internet])
```

| Piece | What it does | What it cannot do |
|---|---|---|
| `api` | Answers requests and streams what happens | Run anything itself |
| `worker` | Runs the agent and the background jobs; start as many as you like | Reach the internet, or touch your files by itself |
| `runner` | Executes what the model asks for, in your folder and nowhere else | Reach the API or the database |
| `browser` | Searches the internet, and turns its pages into text | Open anything on your computer or network, or reach the rest of Astor |
| `search` | Asks the search engines for the browser | Reach the rest of Astor |
| `speech` | Turns speech into text and text into speech | Reach the internet |
| `painter` | Makes a picture from words, or from another one, if you install it | Reach the internet, or see your folder |
| `db` | Keeps conversations, memories, settings, and the queue | Reach the internet |

The code is a workspace of eight crates, whose dependencies only point inwards:

```
crates/
  core/       the rules, the use cases, the agent, and the traits they need: no HTTP, no SQL
  store/      those traits on Postgres, and the queue; the only crate that knows SQL
  api/        the program: HTTP on one side; the models and the other services on the other
  protocol/   what the program says to the runner, the browser, and the painter, and what they answer
  runner/     the tools: read, write, edit, search, run
  browser/    the internet: searches, and pages as Markdown
  speech/     ears and voices
  painter/    pictures
```

[docs/architecture.md](docs/architecture.md) follows a message from the moment it is sent, and explains what happens
when something breaks on the way. The choices that were hard to make, and what was turned down, are in
[docs/decisions](docs/decisions).

## Security

The API can run commands on your computer, so it only listens on that computer, and turns websites away. It has no
login: do not expose it to a network. What the model decides runs in a container that sees a single folder, without your
keys, your environment, or the rest of Astor. That container does reach the internet, because installing packages needs
it.

By default the agent asks before each edit and each command. In `auto` mode it does not, so keep that mode for folders
under version control. [SECURITY.md](SECURITY.md) says what is protected from what, and how to report a problem.

## Developing

```bash
just db       # a Postgres for the tests
just check    # format, lint, and test everything, as CI does
just eval     # thirteen real tasks on real files, with the models you have; needs just up
```

[CONTRIBUTING.md](CONTRIBUTING.md) shows where to add a tool, a kind of job, a language, or a voice.

## Limits worth knowing

- In Ollama, it speaks the formats of GLM-4.7-Flash, Qwen3.5, Qwen3.8, and the Qwen3 models that are a mixture of
  experts: Coder, Coder Next, and the general ones, such as 30B and Next 80B. Another family needs a new dialect, in
  [`crates/api/src/adapters/ollama`](crates/api/src/adapters/ollama), or a server of the Chat Completions API.
- The models with "thinking" in their name always think before they answer. Those that can do without only do it when
  the effort is high, or when a question is hard and Astor chose who answers.
- One answer is written at a time: there is one graphics card. Others wait in line, and nothing is lost.
- It reads what a site sends, without running its scripts, so some pages say little. It does not read PDFs, nor sites
  that ask programs to stay away.
- It misspells some of the words that it paints in a picture, above all the ones with a tilde, such as "João".
- It is for one person. There are no accounts.

## License

[Apache 2.0](LICENSE). The models are downloaded separately, each under its own license: Cohere Transcribe, Qwen3-ASR,
Phonon, Qwen3-TTS, Qwen3Guard, Qwen3-Embedding, and Qwen3-Reranker under Apache 2.0, Silero VAD under MIT, and Smart
Turn under BSD 2-Clause. The lifelike voices run on [qwentts.cpp](https://github.com/ServeurpersoCom/qwentts.cpp) and
[omnivoice.cpp](https://github.com/ServeurpersoCom/omnivoice.cpp), under MIT. OmniVoice, which is optional, is under [CC
BY-NC 4.0](https://creativecommons.org/licenses/by-nc/4.0/): it is not for commercial use. Searches go through
[SearXNG](https://github.com/searxng/searxng), which runs in a container of its own, under AGPL 3.0, with nothing
changed but its settings. Pictures come from Qwen-Image and Qwen-Image-Edit, with the Lightning weights of lightx2v and
with Qwen2.5-VL, all under Apache 2.0, and run on
[stable-diffusion.cpp](https://github.com/leejet/stable-diffusion.cpp), under MIT.