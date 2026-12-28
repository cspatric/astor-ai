# 4. Astor writes the prompt itself

**Problem.** On a small computer, reading the prompt is the slow part: a long conversation can take minutes. Ollama does
not read again what it has just read, but only while the new prompt starts with exactly the same bytes. Its own
templates break that: they write a call to a tool in a slightly different way than the model did.

**Decision.** Astor uses Ollama in raw mode. It writes the whole prompt, reads the calls out of the text by itself, and
keeps what the model wrote byte for byte, to repeat it exactly. The system prompt never changes. Whatever does, such as
the date, the folder, or the memories, goes with the message where it was first needed.

**What it gives.** Each step of an answer reads only what is new. At a few hundred tokens a second, reading a
conversation of 20 thousand tokens from the start takes about a minute, and an answer can have dozens of steps.

**What was turned down.**

- *The chat format of Ollama.* It is far less code, and it reads the conversation again after every call.
- *Putting the memories in the system prompt*, as is usual. After learning something new, every conversation would have
  to be read from the start.

**What it costs.** Each family of models needs its own dialect, in
[`adapters/ollama`](../../crates/api/src/adapters/ollama), with tests that compare it to the model's template.
