# Changelog

This follows [Keep a Changelog](https://keepachangelog.com) and [Semantic Versioning](https://semver.org).

## [Unreleased]

The first version of the backend:

- Conversations with branches, search, and export, for the Qwen3 models in Ollama that are a mixture of experts: Coder, Coder Next, and the ones that are not only for code.
- Models that think before they answer and show what they think, for as long as the effort of the conversation lets them.
- An agent with eleven tools, which asks before it changes anything, shows the difference, and can undo its edits.
- Searches on the internet, for what came after the model was trained, with the pages that the answer comes from. They can be turned off.
- Answers that go on when the connection closes or the worker dies, from a queue in Postgres.
- A memory of what the user says about themselves, which they can see, correct, and erase.
- Guardrails around every model, about what is asked, what is answered, and what the agent does, which can be turned off.
- Speech in both directions: dictation, spoken conversations that can be interrupted, and three voice engines, with a voice for each language.
- Listening in the language that each recording or conversation asks for. The recognizer knows 14, and with any other it finds out by itself which of them it hears.
- An endpoint in the format of the Messages API, close enough for its official SDKs.
- A gateway to the models, which also reaches Claude and servers of the Chat Completions API when there is a key for them.
