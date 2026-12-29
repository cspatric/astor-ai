# 9. One door to every model

**Problem.** Everything called Ollama by its name. A stronger model for a hard task, or a server other than Ollama,
would have meant changes from the agent to the page.

**Decision.** A model gateway stands between Astor and whoever serves models. Each provider is an adapter with two
traits, `LanguageModel` and `Models`, and the gateway picks one by the id: `qwen3-coder:30b` is at home, and
`anthropic/claude-opus-5-6` goes to Claude. Nothing else knows which one answered.

What passes through that door has the shape of the Messages API: blocks of content, `tool_use` and `tool_result`,
`stop_reason`, and the same events. It already told apart what the agent needs told apart, and it is documented by
somebody else. Claude is reached with the official Rust SDK, and the others through Chat Completions, which nearly every
server of local models speaks.

What a model wrote goes back to it exactly as it came: the raw text for Qwen, and the thinking for Claude, which has a
signature. When the model of a conversation changes, the new one gets the plain content instead.

**What was turned down.**

- *A format of our own.* It would need the same things, with names that nobody knows.
- *Reaching Claude through its compatibility with other formats.* It loses the thinking and the cache between steps.
- *Choosing the model for the user.* Going from a local model to a remote one sends files out of the computer. That is
  for a person to decide, so there is no fallback from one to the other, and background work stays at home.
- *Keys in the settings.* The API has no login, and the database goes into backups. Keys only come from the environment.

**What it costs.** Remote providers are off unless there is a key, and the worker then needs a way to the internet,
which it does not have otherwise: that is why it takes another Compose file. The two adapters are tested against
scripted servers, and Claude's also against Astor itself, but not against the paid services.
