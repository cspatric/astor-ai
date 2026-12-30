# 15. What was said is found by its meaning

**Problem.** "What did we decide about the logo?" has its answer in another conversation, which may say "drawing", or be
in another language. The search that the page had looks for the very words.

**Decision.** What the user and Astor said is cut in passages: a question, and up to 1000 bytes of its answer.
[Qwen3-Embedding-0.6B](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B) turns each one into 512 numbers, on the
processor, while no answer is being written. A question is compared with all of them, by those numbers and by its words:

- How close the two are, from 0 to 1, and up to 0.2 more for the words that they share. The fewer passages have a word,
  the more it counts.
- A passage that the small model has not read yet is as close as its words usually tell: 0.3, and up to 0.5 more.
- What gets less than 0.4 is left out.

Then [Qwen3-Reranker-0.6B](https://huggingface.co/Qwen/Qwen3-Reranker-0.6B), which is as small, reads the question along
with each of the first five, and says how likely it is to answer it. With less than 1%, the passage is left out. The
rest goes from the most likely to the least. Without that model, or if it takes too long, all five stay as they were.

**What it gives.** 186 questions about 111 conversations in eleven languages, all made up. Some of the conversations
share words with a question and do not answer it, and 22 of the questions have no answer. For the other 164:

| Passages found | The right one first | Among the first five |
|---|---|---|
| By their words | 54% | 73% |
| By their meaning | 79% | 96% |
| By both | 85% | 98% |

The reranker hardly changes which one comes first, except when the question is in another language than the answer: 70%
of those instead of 55%. What it does is to leave out what only looks like an answer, which a small model believes too
easily:

| With the first five | The right one is there | Passages about something else | Bytes to read |
|---|---|---|---|
| As they were found | 161 of 164 | 3 | 1564 |
| After the reranker | 159 of 164 | 1 | 854 |

Of the 22 questions without an answer, 14 now get none, instead of 4.

For somebody who types a search, there were 60 of a few words, with 75 conversations to find besides the ones that have
the words. The same numbers find 39 of them, with one that has nothing to do with it in every second search.

The same small model chooses what a new conversation is told about the user, once more is known than fits. With 64
made-up facts, 25 of which fit, and 28 messages, what mattered for the message was told in 87% of the cases, up from 39
to 50% when the latest facts went in. Who the user is and how they like things always matters, and goes first: it went
from 70% to all of it.

**What was turned down.**

- *The reranker for whoever types a search.* It takes 4 to 5 seconds, and the list has to follow what is typed.
- *Leaving out more*, such as all that is less likely than 5%. The right one goes away with the rest: 155 of 164.
- *An extension of Postgres for vectors*, or another database. They find the closest without looking at all of them, for
  whoever has millions. A person has thousands.
- *All of the 1024 numbers* that the model gives. Half of them find as much, and a quarter finds less.
- *Joining the two lists by the place that each passage has in them*, as is often done. It was worse than the meaning
  alone, because every question has words that are everywhere.
- *Reading each passage as soon as it is said.* A big model may take all the memory there is, so the small one waits
  until it has left.
- *Looking for something before every answer*, without being asked. Each message would wait for it, and few have to do
  with another day.

**What it costs.** The small model takes 0.9 GB while it reads, 0.6 of them the file that the system can take back, and
nothing after that. A search takes it 1 to 2 seconds, nearly all of them to load. The reranker takes as much memory
after it, and 4 to 5 seconds more. Comparing
20,000 passages, which is years of talking, takes 0.4 more, or 0.03 by their words alone. Reading takes a quarter to
half a second for each passage, so a long past is read little by little. Passages take 4 KB each. Whoever changes the
model has all of them read again. And a question that is only about a day, such as "what did we talk about on Monday?",
finds nothing.