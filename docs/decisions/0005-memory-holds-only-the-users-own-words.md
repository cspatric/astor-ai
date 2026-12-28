# 5. Memory holds only the user's own words

**Problem.** An assistant that knows its user is more useful. But a memory lasts and goes into every conversation, so
one bad line does harm for months: something that the model made up, a password, or an order planted in a web page.

**Decision.** A memory is always a piece of what the user wrote, letter by letter. A model may only point at a piece.
Then rules check that it is there, that it was the user who said it, that it still means the same out of its sentence,
and that it is not a secret, an order, or something too private.

**What was turned down.**

- *Letting the model write the memories.* It is what most assistants do. They read better, and nobody can check them: a
  small model rounds things up, and any text that it reads can talk it into something.
- *Asking the user each time.* People stop reading the question.
- *A vector database.* The most that is kept is 200 short lines, and all that fit go in the first message.

**What it costs.** Memories sound like the user and not like a file about them. The rules need a list of words for each
language, and they are strict: they miss some things worth knowing. "Remember that…" is always there for those.
