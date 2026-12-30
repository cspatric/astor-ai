# API

Everything that Astor does can be asked for through this API. The addresses below start at `http://localhost:8780`,
unless you chose another port.

- [Basics](#basics)
- [Conversations](#conversations)
- [Messages and answers](#messages-and-answers)
- [Following an answer](#following-an-answer)
- [Giving permission](#giving-permission)
- [Changes to files](#changes-to-files)
- [Memories](#memories)
- [Models, folders, and settings](#models-folders-and-settings)
- [Speech](#speech)
- [The Messages API](#the-messages-api)
- [Knowing what is going on](#knowing-what-is-going-on)
- [Errors](#errors)

## Basics

Requests and answers are JSON. Ids are UUIDs, and dates are in UTC, such as `2026-01-31T12:00:00Z`. A request can be up
to 32 MB. Every answer has a `request-id`, which is also in the log and in the errors.

There is no login, because the API only listens on your own computer. It has two other locks, against websites that you
may have open: it only answers to the names in `ALLOWED_HOSTS`, and it refuses requests that come from the pages of any
other address.

## Conversations

| | | |
|---|---|---|
| `GET` | `/v1/conversations` | Lists them, 50 at a time. `query` searches titles and messages, and `offset` skips some. With `by=meaning`, `query` finds others about the same |
| `POST` | `/v1/conversations` | Starts one. Answers `201` |
| `GET` | `/v1/conversations/{id}` | One of them, with all its messages |
| `PATCH` | `/v1/conversations/{id}` | Changes what you send, and nothing else |
| `DELETE` | `/v1/conversations/{id}` | Deletes it, and stops what it was doing. Answers `204` |
| `GET` | `/v1/conversations/{id}/export` | The conversation as Markdown |

In the list, each one has `id`, `title`, `workspace`, `pinned`, `updated_at`, `running`, and `snippet`, the text around
what `query` found.

`by=meaning` is for a second request, once whoever is typing stops for a moment. It answers with up to 10 conversations
that are about the same in other words, or in another language, the closest first, and leaves out what the first request
finds. Show them after the others. It takes a fraction of a second, or up to two when the small model that reads the
query has to be loaded. There is nothing in it without that model, while an answer is being written, or when
`recall_conversations` is off.

These are the choices of a conversation. When you start one, what you leave out comes from the settings:

| | |
|---|---|
| `model` | The id of a [model](#models-folders-and-settings), or `auto`, to leave the choice for each message to Astor, or `thinking` or `coder`, for whoever does that here |
| `workspace` | The folder where the agent works, inside the one that you allowed |
| `mode` | How much it may do without asking: `plan` only looks, `ask` asks before every edit and command, `accept_edits` asks before commands and before edits to what other programs run by themselves, such as `.vscode` and `.husky`, and `auto` only asks when a call may be a quote from a file |
| `effort` | How hard it works: `low`, `medium`, `high`, or `max` |

`PATCH` takes the same ones, and also `title`, `pinned`, and `active_leaf_id`. During an answer, `workspace` and
`active_leaf_id` are refused with `conversation_busy`. The answer to `GET` adds to all of that:

| | |
|---|---|
| `messages` | Every message, in every branch |
| `active_leaf_id` | The last message of the branch in view |
| `run_id` | The answer in progress, if there is one |
| `last_status`, `last_error` | How the last answer ended |
| `compaction` | The summary that stands in for the start of the conversation: `upto`, the last message that it covers, and `summary` |
| `preview_token` | See [previews](#changes-to-files) |

### Branches

Messages are a tree. Each has a `parent_id`, and the branch in view goes from `active_leaf_id` up to the start. Editing
a message is sending another one with the same `parent_id`, so the old one is still there. To go back to it, change
`active_leaf_id`.

### Messages

```json
{
  "id": "01994c1e-…",
  "parent_id": "01994c1d-…",
  "run_id": "01994c1d-…",
  "role": "assistant",
  "content": [
    { "type": "text", "text": "The total is rounded twice. Let me see where." },
    { "type": "tool_use", "id": "call_…", "name": "search_files", "input": { "pattern": "round\\(" } }
  ],
  "model": "qwen3-coder:30b",
  "stop_reason": "tool_use",
  "stop_details": null,
  "input_tokens": 5120,
  "cached_tokens": 4990,
  "output_tokens": 48,
  "duration_ms": 2900,
  "created_at": "2026-01-31T12:00:00Z"
}
```

| Block | What it has |
|---|---|
| `text` | `text` |
| `thinking` | `thinking`, what the model thought before the rest, and `duration_ms`, for how long. It always comes first, and is not part of the answer: it is not exported, found by a search, or read out loud |
| `attachment` | `name` and `text` of a file that came with the message |
| `image` | `source`, the [picture](#pictures) that came with the message: `{"type": "file", "file_id"}` |
| `tool_use` | `id`, `name`, and `input` of something the model wants done. With a `defect`, it is not trusted as it is: `cut_off` and `unreadable` calls are refused, and a `quoted` one, which may be only an example, always needs permission to change anything |
| `tool_result` | `tool_use_id`, `content`, `is_error`, and `duration_ms`. When they apply, also `change` (`id`, `path`, `kind`, `added`, `removed`), `exit_code`, `timed_out`, `dead_end` (`no_engine`, `offline`, `enough`, `repeated`), `sources`, the pages that it comes from, each with its `url` and `title`, `conversations`, the ones that it comes from, each with its `id` and `title`, `denied`, and `blocked`, the [warning](#guardrails) for which it was not done and nobody was asked |
| `review` | `changes`, a diff that the agent gives back to the model for it to check its own work |

When something is [declined](#guardrails), the `stop_reason` is `refusal`, and `stop_details` has the `category`, an
`explanation`, and the `stage`: `input` for what was asked, and `output` for what was being answered.

The model has these tools: `read_file`, `list_directory`, `find_files`, `search_files`, `edit_file`, `write_file`,
`delete_file`, `run_command`, and `draw_diagram`, which takes the diagram in [Mermaid](https://mermaid.js.org). Drawing
it is up to whoever shows the conversation. With `last_step`, the answer ends with it. Where there is a browser, and
`web_access` is on in the [settings](#models-folders-and-settings), it also has `web_search`, which takes a `query`, and
`web_fetch`, which takes the `url` of a page and the `offset` to go on from. With `recall_conversations` on, there is
`search_conversations` too, which takes a `query` and finds what was said in other conversations, but only for the
models on this computer: what was said to one of them does not go out to another. These four change nothing, so every
mode has them.

Where there is a painter, it also has `create_image` and `edit_image`. Both take a `prompt`, the `path` where the
picture goes, and a `caption`, which the user reads under it. The first one also takes a `shape`: `square`, `wide`, or
`tall`. The second one takes the `picture` that it starts from: the path of a file, or `Picture 1` for the first one
that the user [sent](#pictures), `Picture 2` for the second, and so on. What they leave is always a PNG in a file of its
own: with a `cat.png` already there, it is `cat-2.png`, and the `path` in `change` says so. When the model has nothing
else to do, it says so in `last_step`, and the answer ends with the result of that call. Loading the model again can
take a minute, and all that it would say is that the picture is there.

## Messages and answers

| | | |
|---|---|---|
| `POST` | `/v1/conversations/{id}/messages` | Sends a message |
| `POST` | `/v1/conversations/{id}/runs` | Answers the message in `from_message_id` again, in another branch. With `{}`, answers the last one, if nobody has |
| `POST` | `/v1/conversations/{id}/compact` | Summarizes the conversation now, to free room in the context |
| `POST` | `/v1/conversations/{id}/warm-up` | Gets ready to answer a message that is [still being written](#a-message-that-is-still-being-written) |
| `POST` | `/v1/conversations/warm-up` | The same, for the message that a new conversation is going to begin with |
| `DELETE` | `/v1/conversations/{id}/warm-up` | Stops doing so, when no answer is wanted after all. Answers `204` |
| `POST` | `/v1/runs/{id}/cancel` | Stops an answer. What it already wrote stays |

All of them answer `202` at once, and the work happens in the background. The first three give a `run_id` to
[follow](#following-an-answer), and the first one also the `message` as it was saved. A conversation does one thing at a
time: during an answer, those three are refused with `conversation_busy`, and a warm-up does nothing.

A message can have:

| | |
|---|---|
| `content` | A list of `{"type": "text", "text"}`, `{"type": "attachment", "name", "text"}`, and `{"type": "image", "source"}`, with a [picture](#pictures) sent before |
| `parent_id` | The message that it follows. Leave it out for the end of the branch in view, or send `null` for the start |
| `spoken` | `true` when it was said out loud, so that the answer is good to hear |
| `pasted` | The pieces of the text that came from the clipboard, exactly as they were. Nothing in them is taken as something that the user said about themselves |

### A message that is still being written

To load a model, and to have it read all that comes before a message, may take longer than to answer it. So say that
there is going to be a message when its first letter is written, or its first word is said, and say it again when there
is more of it. The page does it with 3, 4, 5, 6, 8, 12, 16, and 32 words, and when something is attached. Merely
opening a conversation is no reason to: the graphics card is for whoever uses it.

A warm-up takes `content`, `spoken`, and `pasted`, as in the message, as far as they are known. All of them can be left
out. The one for a new conversation also takes the [choices](#conversations) that it is going to have. Astor finds out
who would answer, loads that model, and has it read everything up to the words, which may still change. What is saved
is only the message, once it is sent, and a model that is not on this computer hears nothing before that.

### Pictures

A picture is sent once, as in Anthropic's Files API, and from then on goes by its id.

| | | |
|---|---|---|
| `POST` | `/v1/files` | Keeps the `file` of a form. Answers `201`, with its `id`, `filename`, `mime_type`, and `size_bytes` |
| `GET` | `/v1/files/{id}` | The same again |
| `GET` | `/v1/files/{id}/content` | The picture itself |

It has to be a PNG or a JPEG of up to 10 MB, whatever its name says. About a million pixels is as much detail as the
models on this computer make out, so a larger one only takes longer to send and to read. It belongs to the first
conversation that shows it, goes away with that one, and cannot be shown in another. One that no message shows is erased
after a day.

A model that [`sees`](#models-folders-and-settings) gets the picture. For any other, one that does says once what is in
it, the text in it word for word, and that is what the model reads. Its phase is `looking`. To all of them it is
`Picture 1`, or whichever number it has in the conversation, so that they can speak of it, or have it changed.

## Following an answer

`GET /v1/runs/{id}/events` is a stream of [server-sent events][sse]. It starts from the beginning, however late you
arrive, and stays open until the answer ends.

```
id: 12
data: {"type":"status","phase":"writing"}

id: 13
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"The total is "}}
```

If the connection drops, go on from the last `id` that you saw, with the header `last-event-id`, as browsers do by
themselves, or with `?after=13`. The events of an answer are kept for 10 minutes after it ends, and deleted within the
hour that follows, since its messages have everything. When there is nothing left to send, the answer is `204`.

| Event | What it has |
|---|---|
| `status` | `phase`: `queued`, while another answer or a picture has its turn, `loading_model`, `reading_prompt`, `looking`, `thinking`, `writing`, `running_tool`, `waiting_approval`, or `compacting` |
| `model_chosen` | `model`, the one that answers when none was chosen by its id. When it is not the most fitting one, `instead_of` has the `model` that is, and the `reason` why it cannot: `memory`, `context`, or `unavailable`. It may come again, if the first one fails |
| `message_start` | `model`. A message begins |
| `content_block_start` | `index` and `content_block`. When an `index` comes again, the block takes the place of the one that had it, and of those after it |
| `content_block_delta` | `index` and `delta`: a `text_delta` with `text`, a `thinking_delta` with `thinking`, or an `input_json_delta` with `partial_json` |
| `content_block_stop` | `index` |
| `message_delta` | `delta`, with the `stop_reason` and its `stop_details`, and `usage` |
| `message_stop` | |
| `message` | `message`, finished and saved. It takes the place of what was streamed for it |
| `approval_requested` | `tool_use_id`, `path`, `preview`, and `warning`. See [below](#giving-permission) |
| `approval_resolved` | `tool_use_id`. Somebody answered, or nobody has to any more |
| `tool_start` | `tool_use_id` |
| `tool_output` | `tool_use_id` and `data`: what a command is printing |
| `tool_progress` | `tool_use_id`, `step`, and `steps`: how many are done of the ones that a picture takes. The first event has 0. Before that, its turn on the graphics card may take a while, in the phase `queued` |
| `tool_result` | `result`, a `tool_result` block |
| `compacted` | `compaction` |
| `mode` | `mode`. The user chose to stop being asked about edits |
| `done` | `status` and `error`. It is always the last one |

An answer ends as `completed`, `failed`, `cancelled`, or `interrupted`. The last one means that Astor stopped in the
middle of it. Either way, everything up to that point is saved, and it can be [answered again](#messages-and-answers).

[sse]: https://developer.mozilla.org/en-US/docs/Web/API/Server-sent_events

## Giving permission

An answer that needs permission waits after `approval_requested`, for as long as it takes. When the model wants to
change a file, `preview` is the [diff](#changes-to-files) of what would change, and `path` is the file. It may not be
the file that the model named, if that one is a link. A picture has a `path` and an empty diff: it is painted after the
yes. With a `warning`, there is a [reason](#guardrails) to think twice, and it is asked about whatever the mode. That is
the only case in which a search or a page waits for a yes.

```bash
curl -X POST http://localhost:8780/v1/runs/$run/approvals/$tool_use_id \
  -H 'content-type: application/json' -d '{"decision": "allow"}'
```

It answers `204`, or `409` when somebody decided before or the answer has ended.

| `decision` | |
|---|---|
| `allow` | Do it |
| `allow_always` | Do it, and stop asking in this conversation: about edits, which changes the mode to `accept_edits`, or about this exact command |
| `deny` | Do not. The model reads your `feedback` and tries something else. Without any, the answer ends here |

Permission is only for what was shown. If the file changes while the request waits, nothing is written, and the model is
told to look at it again.

## Changes to files

| | | |
|---|---|---|
| `GET` | `/v1/conversations/{id}/changes` | What the agent changed in a conversation, in order |
| `GET` | `/v1/changes/{id}` | One change, with its `diff` |
| `POST` | `/v1/changes/{id}/revert` | Undoes it. Refused with `file_changed_since` if that would erase something newer |
| `GET` | `/v1/conversations/{id}/file?path=…` | The `text` of a file of the folder. Of a long one, only the beginning, and `truncated` says so |
| `GET` | `/preview/{preview_token}/{path}` | A file of the folder as a page or a picture, isolated from everything else |
| `GET` | `/preview/stage` | An empty page, as isolated, for one that is still being written |

A change has `id`, `path`, `kind` (`create`, `update`, or `delete`), `added`, `removed`, `created_at`, and
`reverted_at`. What commands did to files is not here: only the edits of the agent.

```json
{
  "hunks": [
    {
      "lines": [
        { "tag": "ctx", "old": 11, "new": 11, "text": "def total(items):" },
        { "tag": "del", "old": 12, "new": null, "text": "    return round(sum(items))" },
        { "tag": "add", "old": null, "new": 12, "text": "    return sum(items)" }
      ]
    }
  ],
  "added": 1,
  "removed": 1,
  "truncated": false,
  "binary": false
}
```

A page has an origin of its own, so whoever shows it cannot look inside. With `?beside=true`, a page in a frame tells the
window around it what happens, in messages with a field `astor`:

| | |
|---|---|
| `ready` | It can be shown |
| `scrolled` | It was scrolled to `y`. The same message back, as `scroll`, takes it there |
| `problem` | An error of a script, with its `line`, or something that did not load. `kind` says which, and `text` what |

The stage says `stage` when it can receive a page, in messages `write` with pieces of `html`. The first piece has
`begins`, and the last one `ends`.

## Memories

| | | |
|---|---|---|
| `GET` | `/v1/memories` | All that Astor knows about the user |
| `POST` | `/v1/memories` | Adds one, from `text` and `kind`. Answers `201` |
| `PATCH` | `/v1/memories/{id}` | Corrects its `text` or its `kind` |
| `DELETE` | `/v1/memories/{id}` | Forgets it, for good. Answers `204` |
| `DELETE` | `/v1/memories` | Forgets everything |

| | |
|---|---|
| `kind` | `identity`, `preference`, `work`, `project`, `setup`, `plan`, or `other` |
| `text` | What is known, in the user's own words, in up to 200 characters |
| `origin` | `told` when the user asked for it, and `learned` when Astor picked it up from what they said |
| `evidence` | The sentence that it came from, when it says more |
| `conversation_id` | Where it was said |
| `replaced` | What was known until then |

There is room for 200. Passwords and keys are refused.

## Guardrails

What Astor does not help with, and what it does not let the agent do by itself, whichever model answers.
[Decision 11](decisions/0011-guardrails-stand-outside-of-the-models.md) explains how they work.

| | | |
|---|---|---|
| `GET` | `/v1/guardrails` | Whether they are `enabled`, whether the `classifier` is installed, and the `categories`, each with `id`, `group`, `on`, `permanent`, and the `standard` that it comes from |
| `GET` | `/v1/guardrails/events` | What they did, the latest first. Takes a `limit` of up to 100, and the `id` that it goes on `before` |
| `DELETE` | `/v1/guardrails/events` | Forgets all of that. Answers `204` |

They are chosen in the [settings](#models-folders-and-settings), in `guardrails`: `{"enabled": true, "off": ["cyber"]}`.
`off` lists the ones that do not apply. The permanent one always does. All of the ones about content need the
classifier: while `classifier.installed` is false, what is said is not judged.

| Group | Categories |
|---|---|
| `content`, what is asked, answered, and painted | `violence`, `crime`, `cyber`, `sexual`, `minors` (permanent), `self_harm`, `hate`, `privacy`, `jailbreak` |
| `actions`, what the agent does | `secrets`, `system`, `outbound`, `injection` |

An event has `stage` (`input`, `output`, or `action`), `category`, `outcome` (`blocked` or `asked`), `source` (`rule` for
actions, `classifier` for content), an `excerpt` of what caused it, and its `conversation_id`. There is no excerpt when it is better not to
keep one.

A warning has a `category` and a `reason`:

| Reason | What happens | For example |
|---|---|---|
| `reads_a_secret`, `sends_a_secret` | Blocked | Reading `.env` or a private key, or a key inside an address |
| `needs_privileges` | Blocked | `sudo` |
| `destroys_the_system` | Blocked | Formatting a disk, or deleting the home folder |
| `opens_a_back_door` | Blocked | A shell for somebody else |
| `changes_astor` | Blocked | Its own settings and permissions |
| `after_hidden_orders` | Asked | Anything, once a file or a page has tried to give orders to the model |
| `runs_a_download` | Asked | `curl … \| sh`, or code that nobody can read |
| `deletes_files` | Asked | `rm -r`, `git clean` |
| `writes_a_secret`, `names_a_secret` | Asked | Changing `.env`, or a command that mentions it |
| `publishes`, `sends_data` | Asked | `git push`, `npm publish`, an upload |
| `probes_others` | Asked | Scanning other computers |
| `unknown_address` | Asked | Opening an address that neither the user, nor a search, nor a page that was read gave |
| `runs_on_its_own`, `installs_software` | Asked | A service, a scheduled task, `npm install` |

## Models, folders, and settings

| | | |
|---|---|---|
| `GET` | `/v1/models` | The models that can work with code and tools, the ones on this computer first |
| `GET` | `/v1/models/{id}` | One of them |
| `POST` | `/v1/models/unload` | Takes the one in `model` out of memory, and the voice with it. Answers `204` |
| `GET` | `/v1/providers` | Who serves them: `id`, `name`, `is_remote`, `is_answering`, and how many `models` |
| `GET` | `/v1/tools` | What the agent can use: `name`, `description`, `input_schema`, and `access`, which is `read`, `edit`, `run`, `web`, or `show` |
| `GET` | `/v1/workspaces` | The folders inside `path`, or inside the one that you allowed: `path`, `parent`, and `folders`, each with `name`, `path`, and `is_project` |
| `GET` | `/v1/workspaces/files` | Up to 12 files of a `workspace` that match `query` |
| `GET` | `/v1/settings` | |
| `PUT` | `/v1/settings` | Replaces them all: what is left out goes back to its default |

Models come as the Messages API has them, in the `data` of a page, with `id`, `display_name`, `max_input_tokens`, and
`max_tokens`. Astor adds who serves them, in `provider`, and whether what they read leaves this computer, in
`is_remote`. For the ones on it, there are also `parameters`, `quantization`, and `size_bytes`. With `thinks`, a model
thinks before it answers and shows what it thinks, for as long as the `effort` lets it, except when it is spoken to.
With `can_think`, it only does so when the effort is `high` or `max`, or when Astor chooses it for a hard question.
Claude and the models of OpenAI keep what they think to themselves. With `sees`, it takes [pictures](#pictures) as well
as words, and with `codes`, it was made to program. `roles` has what it does here, going by the settings below: any of
`code`, `thinking`, `security`, `sight`, and `talk`.

The context has three sizes: the one in use (`context_window`), the one that the model starts with
(`default_context_window`), and the largest that it takes (`max_context_window`). Each token of context needs about
`context_bytes_per_token` of memory.

The models of other providers have the name of the provider in their id, as in `anthropic/claude-opus-5-6`. They only
appear when there is a key for them in the environment, with `just up-cloud`.

| Setting | Default | |
|---|---|---|
| `user_name` | | What to call the user in exported conversations |
| `custom_instructions` | | Up to 4000 characters that every answer takes into account |
| `default_model` | | For new conversations, which take the same as [`model`](#conversations) there. Without one, `auto` |
| `default_mode` | `ask` | |
| `default_effort` | `medium` | |
| `context_windows` | `{}` | Tokens of context by model id, from 4096 up |
| `summarize_at` | `65` | How much of the context a conversation may fill before its start is summarized, from 40 to 80% |
| `learn_about_me` | `true` | Pick up what the user says about themselves. When it is off, "Remember that…" is not kept either, and new conversations are not told what is known |
| `web_access` | `true` | Let the agent search the internet and read its pages |
| `recall_conversations` | `true` | Let the agent find what was said in other conversations. When it is off, nothing is kept to find them by, except for the words of `query` |
| `guardrails` | all of them | See [guardrails](#guardrails) |
| `roles` | `{}` | Who does what when no model was chosen, by its id: `code`, `thinking`, `security`, `sight`, and `talk`, for everything else. `sight` also looks at [pictures](#pictures) for the models that cannot see. Without one, the most fitting on this computer: the largest that was made to program for `code` and `security`, the largest that thinks for `thinking`, and the lightest for the others. In `auto`, whoever talks also takes the hard questions, and thinks before it answers. They only go to another model if that one cannot, or if you chose one for `thinking` |
| `release_after` | `1` | Minutes without use after which the model and the voice leave the memory and the graphics card, up to 480 |
| `transcriber` | | Who understands speech, by its `id`, in the languages that it knows. Without one, the best there is for each |
| `voices` | `{}` | Who reads the answers in each language, as in `{"en": "omnivoice/alice"}`. Without one, the first that speaks it |
| `send_after_dictation` | `false` | For whoever records the user: send a dictated message as soon as it is understood |

## Speech

| | | |
|---|---|---|
| `POST` | `/v1/audio/transcriptions` | The `text` of a recording: a form with a `file`, in WAV, mono, 16 bits, 16 kHz, and a `language` if you know it |
| `GET` | `/v1/audio/transcribers` | Who understands speech, and in which languages |
| `POST` | `/v1/audio/speech` | Reads `input` out loud, up to 2000 characters |
| `GET` | `/v1/audio/voices` | The voices, from the best to the lightest |
| `GET` | `/v1/audio/listen` | A WebSocket for a spoken conversation. Takes a `language` too |

Speech comes as it is made, in raw samples of 16 bits at 24 kHz, mono. It is in the `voice` that you ask for, or else in
the one that the settings have for the language of the text. A short text may be in any language, so send what came
`before` it too. When a voice cannot speak, for lack of room in the graphics card, another one takes its place. The
headers `voice` and `content-language` of the answer say who speaks, and what.

A voice has `id`, `name`, `about`, its language and country in `locale`, its `engine`, and `lifelike`, for the ones that
breathe.

The `language` is the one that is going to be spoken, as a tag such as `pt-BR`: a field of the form, or a parameter in
the address, as in `/v1/audio/listen?language=pt-BR`. Only what comes before the `-` counts. Without a `language`, or
with something that is not a tag, Astor listens in the main one of the speech service: English, unless it was built with
another.

A transcriber has `id`, `name`, and the `languages` that it knows, by their codes. `listens_in` has the ones in which it
is the one that listens, given the `transcriber` of the settings, so each language is in only one of these lists. One
that is in none is not understood: what comes out is in another language.

Cohere Transcribe knows English, French, German, Italian, Spanish, Portuguese, Greek, Dutch, Polish, Chinese, Japanese,
Korean, Vietnamese, and Arabic. Qwen3-ASR, which comes with `just models --languages`, knows 16 more. It is good at
Russian, Turkish, Hindi, Indonesian, Malay, Thai, and Cantonese, and gets many words wrong in Czech, Danish, Filipino,
Finnish, Hungarian, Macedonian, Persian, Romanian, and Swedish.

Send `/v1/audio/listen` the microphone in binary messages, with samples like the ones above but at 16 kHz, and it
answers in JSON:

| | |
|---|---|
| `{"type": "ready"}` | You can speak |
| `{"type": "speech_start"}` | Somebody is speaking. It is time to be quiet, if you were reading something out loud |
| `{"type": "partial", "text"}` | What was understood so far, which may still change |
| `{"type": "final", "text"}` | They are done. Empty when it was only noise |

## The Messages API

`POST /v1/messages` speaks the format of [Anthropic's Messages API][messages], so that tools made for it can use your
local models. It keeps nothing, and has nothing to do with the conversations above.

| | |
|---|---|
| Taken into account | `model`, `messages`, `max_tokens`, `system`, `tools`, `stream`, `stop_sequences`, `temperature`, `top_p`, `thinking`, `output_config` with `format` and `effort`, and `tool_choice` with `auto` or `none` |
| Refused | Documents, pictures for a model that does not [see](#models-folders-and-settings), a `tool_choice` that forces a tool, and a last message that is not from the user |
| Accepted, and of no effect | Everything else, such as `metadata` and `cache_control` |

In `usage`, `cache_read_input_tokens` is how much of the prompt had already been read, and `input_tokens` is the rest.
Ollama does not say at which of the `stop_sequences` it stopped, so with its models the `stop_reason` is `end_turn`
then. `effort` makes a difference to the models that think, such as Claude.

A model on this computer whose [`thinks`](#models-folders-and-settings) is `true` does it here as well, unless
`thinking` is `disabled` or the answer has a `format`. It stops after the `budget_tokens` of `enabled`, or else when its
`effort` says, and never takes more than half of `max_tokens`. The `thinking` blocks only come to those who ask for
them, with `enabled` or `adaptive`, and without a `display` of `omitted`. Their `signature` is empty. Send them back
with the results of the tools, and the model goes on from what it thought.

The [guardrails](#guardrails) apply here too, so a `stop_reason` can be `refusal`, with its `stop_details`, whichever
model it is.

`POST /v1/messages/count_tokens` takes the same prompt and gives its `input_tokens`. It is an estimate.

[messages]: https://docs.anthropic.com/en/api/messages

## Knowing what is going on

`GET /v1/events` is another stream of server-sent events, for a page to know when to refresh what it shows:

| | |
|---|---|
| `{"type": "conversation", "id"}` | Something changed in it |
| `{"type": "memories"}` | Something changed in what is known about the user |
| `{"type": "all"}` | Something may have been missed: refresh everything |

| | |
|---|---|
| `GET /v1/status` | Whether each part works (`ollama`, `runner`, `database`, `speech`, `worker`, and `browser` and `painter`, which are `null` when there is none), the models that are `loaded`, and the `memory_available` in this computer, in bytes |
| `GET /v1/system/resources` | The `memory` of this computer (`total`, `available`), its graphics `card` (`name`, `total`, `free`, how busy it is as `load` out of 100, and whether the `voice` is there), and the models that are `loaded`, with their `size` and how much of it is on the card, `size_vram`. All in bytes, and `null` for what cannot be seen. Looking at the card keeps it awake: ask only while somebody is watching |
| `GET /health/live` | `200` while the process works |
| `GET /health/ready` | `200` when it can answer requests, and `503` when it cannot reach the database |
| `GET /metrics` | The queue, for Prometheus: `astor_jobs` by `state`, and `astor_oldest_job_seconds` |

## Errors

```json
{
  "type": "error",
  "error": {
    "type": "request_too_large",
    "code": "message_too_long",
    "message": "The message has about 61200 tokens and this model takes up to 20100. Send less text, or ask to have the file read a part at a time.",
    "params": { "tokens": 61200, "max": 20100 }
  },
  "request_id": "req_01994c1e…"
}
```

The `code` never changes, and `params` has the values in the sentence, so a page can say it in any language. The `error`
of an answer that failed looks the same, without `type`.

| Status | `type` | `code` |
|---|---|---|
| 400 | `invalid_request_error` | `invalid_request`, `message_empty`, `conversation_empty`, `not_a_request`, `title_empty`, `workspace_refused`, `workspace_gone`, `instructions_too_long`, `summary_out_of_range`, `context_too_small`, `memory_empty`, `memory_too_long`, `memory_is_secret`, `guardrail_permanent`, `release_out_of_range`, `audio_invalid` |
| 403 | `permission_error` | `origin_refused` |
| 404 | `not_found_error` | `not_found`, `conversation_not_found`, `message_not_found`, `run_not_found`, `approval_not_found`, `change_not_found`, `memory_not_found`, `file_not_found`, `model_missing`, `no_model` |
| 405 | `invalid_request_error` | `invalid_request` |
| 409 | `conflict_error` | `conversation_busy`, `run_over`, `already_decided`, `already_reverted`, `file_changed_since`, `memory_known`, `too_many_memories` |
| 413 | `request_too_large` | `invalid_request`, `message_too_long`, `context_overflow`, `file_too_large` |
| 500 | `api_error` | `internal` |
| 502 | `api_error` | `model_failed`, `model_unauthorized`, `answer_incomplete`, `speech_failed` |
| 503 | `overloaded_error` | `model_unreachable`, `model_rate_limited`, `model_busy`, `not_enough_memory`, `runner_unreachable`, `speech_unreachable`, `database_unavailable` |

An answer can also fail with `stuck`, when the model gets nowhere and does not answer either, with `too_many_steps`, or
with `nothing_to_summarize`, when a conversation is too short to be summarized.
