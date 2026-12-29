# 12. Thinking has a budget

**Problem.** The models that think before they answer do better at what is hard, and nobody knows for how long they will
do it. In the cloud, a few thousand tokens go by in no time. On a small computer they take minutes, and they fill the
context that the work needs.

**Decision.** The effort of a conversation says how much a model may think before each answer, and it never gets more
than half of the room that is left. It is asked for that much. If it has not finished by then, Astor writes the end of
the thought itself and asks the model to go on from there. The words are the ones that Qwen gives for this in its
documentation. The same happens when a model ends its turn, or goes around in circles, before it has answered.

What it thinks is a block of its own, as in the Messages API. It is shown, and it is never taken for the answer.

It does not think at all when somebody is listening, when Astor asks it for a title or for the kind of a message, and
when the answer has to be in a format. Models that can do both, and those that do not say which they are, are always
told not to: the ones made for thinking are better at it, and one can choose them by name.

**What it gives.** An answer always comes, and about when one expects it. What a model does with its time is there to be
seen, instead of a spinner.

**What was turned down.**

- *Leaving it to Ollama*, which can tell the thinking apart, but only with [its own
  templates](0004-astor-writes-the-prompt-itself.md).
- *Asking the model to be brief.* It has no idea of how much it has written.
- *Stopping at the limit*, and leaving the user with a thought and no answer.
- *Listening to all of it, and hanging up when it takes too long.* By then Ollama is a few words ahead. Models such as
  Qwen3 Next cannot take back what they have just written, so they would read a good part of the prompt again.
- *Not letting it think.* The version of the same model without that habit does better then.
- *Keeping what it thought for good.* The template that these models learned from forgets it with each new question.
  They would also fill their context with it.

**What it costs.** A thought that is cut takes one more request, and so does an answer that is not over by the end of the
same limit. Nearly all of the prompt was read already. What follows a cut may be worse than what the model was heading
for: more effort is the way to give it time. Since what it thought leaves with the next question, the last answer has to
be read again then.
