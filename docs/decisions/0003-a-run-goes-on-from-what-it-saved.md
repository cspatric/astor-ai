# 3. A run goes on from what it saved

**Problem.** A worker can die at any moment, even with a command half done.

**Decision.** The agent keeps nothing in memory between one step and the next. At each turn it reads the thread and
works out what comes next, with a pure function. Whoever takes over a run does exactly what the first one would have
done.

Commands are the exception, because running one twice can do harm. The worker writes down that a call has started before
it starts. When another one finds a call that started and has no result, it does not run it again: it tells the model
what happened, and that it should look before going on.

**What was turned down.**

- *An engine for durable workflows*, such as Temporal. It solves this and much more, and it is another server to run on
  a laptop.
- *Going back to the start of the answer.* It is simple, and it would run every command again.
- *Making commands safe to repeat.* Nobody can promise that of `git push`.

**What it costs.** Each step reads the thread again. That takes a few milliseconds, next to a model that takes seconds.
