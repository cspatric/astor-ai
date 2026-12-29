# Changelog

This follows [Keep a Changelog](https://keepachangelog.com) and [Semantic Versioning](https://semver.org).

## [Unreleased]

The first version of the backend:

- Conversations with branches, search, and export, for the Qwen3 models in Ollama that are a mixture of experts: Coder, Coder Next, and the ones that are not only for code. GLM-4.7-Flash, Qwen3.5, and Qwen3.8 work too, and the last two see.
- A choice of model for each message, by what it asks for: to program, to talk, to look at a picture, or about security. When there is no memory for the best one, the next one answers. The user can always choose.
- Models that think before they answer and show what they think, for as long as the effort of the conversation lets them.
- Pictures in a conversation, for the models that see. The others are told what is in them.
- An agent with twelve tools, which asks before it changes anything, shows the difference, and can undo its edits.
- Pictures painted from words, and changes to the ones in the folder, on a computer with a graphics card for them.
- Searches on the internet, for what came after the model was trained, with the pages that the answer comes from. They can be turned off.
- Answers that go on when the connection closes or the worker dies, from a queue in Postgres.
- A memory of what the user says about themselves, which they can see, correct, and erase.
- A search in what was said in other conversations, by its meaning and in any language, for the agent and for the list of conversations. It can be turned off.
- Guardrails around every model, about what is asked, what is answered, and what the agent does, which can be turned off.
- Speech in both directions: dictation, spoken conversations that can be interrupted, and three voice engines, with a voice for each language.
- Listening in the language that each recording or conversation asks for. One transcriber knows 14, and another, which is optional, knows 16 more.
- A graphics card shared between the models and the voice, which leaves it to a model that only just fits. What is left of the card and of the memory can be seen.
- An endpoint in the format of the Messages API, close enough for its official SDKs.
- A gateway to the models, which also reaches Claude and servers of the Chat Completions API when there is a key for them.
