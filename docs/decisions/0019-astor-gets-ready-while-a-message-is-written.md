# 19. Astor gets ready while a message is written

**Problem.** Most of a wait is over before the first word of the answer. A model that has left the graphics card has to
come back to it, which takes from 2 to 20 seconds, and then it reads what every message comes with: how Astor works,
the tools, the memories, the conversation. That is more than 3,000 tokens at the least. The words of the message only
matter for who is going to answer. Still, all of it began when they were sent, after half a minute of writing during
which the computer had nothing to do.

**Decision.** The page tells at the first letter, or at the first word that is said, that there is going to be a
message, and tells again when there is more of it. Astor chooses a model as it would for the whole message, loads it,
and has it read everything up to the words. The same code makes this prompt and the real one, and a test compares them
to the last byte, since models such as Qwen3.5 cannot take back what they have read.

- With fewer than three words, a message could still be about anything. Then it is the model that has just answered, or
  the one for talking in a new conversation. From there on Astor looks again at 3, 4, 5, 6, 8, 12, 16, and 32 words.
- To open a conversation is no sign. Whoever reads an old one keeps the card for something else.
- What was not sent has not been said. It is not kept, and the only one who hears of it is Ollama, at home.
- Who has asked goes before who is about to ask. What was being prepared for another model stops at once, and what is
  for theirs goes on until the model is there. Work that nobody waits for comes after both.
- The page says that a message is in line only when another answer, or a picture, is before it.
- The small model that tells who answers stays next to a large one. It used to be sent away to leave it all the memory,
  and to come back with each message: in 0.8 seconds as a rule, but one time in 14 in 3 to 19. With its file mapped, and
  in smaller pieces, it takes 0.3 GB for itself instead of 1, and says the same.

**What it gives.** Until the first word, on the computer that this was made for, when 11 to 15 words are typed at 40
words a minute and no model is loaded:

| | Without it | With it |
|---|---|---|
| To talk, Qwen3.5 9B | 7.2 s | 0.5 s |
| Code, Qwen3 Coder Next | 41.1 s | 19.9 s |
| Security, GLM 4.7 Flash | 20.5 s | 11.7 s |

Shorter messages leave less time. With the 276 that the router is tested with, of 6 words on average, a simulation goes
from 14.7 seconds to 11.8, and from 5.5 to 1.3 for those that are only talk.

**What was turned down.**

- *Loading a model when Astor is opened, or never letting go of it.* The card is also for games, for films, and for
  other programs, and somebody may only want to read.
- *Reading the words as well, while they are written.* They change until the last moment, and with each change a model
  that cannot take anything back would begin again.
- *Loading a large model without mapping its file.* The one for code has 25 GB in a computer with 31. When the memory
  runs out at the end of the loading, the system lets go of 5 GB of it, and the first prompt reads them from the disk
  again: 17 seconds instead of 7. Without the map there is no second reading, but the 21 GB outside of the card can no
  longer be taken back, and with 3 GB left for everything else the system would begin to close programs. Asking for the
  lost part as soon as the model is there gave nothing.
- *Waiting for more words before choosing.* At 4, 8, and 16 words, 56 of the 276 messages were sent while the wrong
  model was getting ready. At 3, 4, 5, 6, 8, and 12, it was 41, and the wait was shorter. Asking for a clear lead before
  loading a large model changed nothing.
- *An Ollama of their own for the small models.* While Ollama loads a large model it answers nobody, not even the
  router. A second one would, and would be one more service to install and to keep up to date. Astor finds out what it
  needs to know before it loads anything.

**What it costs.** About one short message in seven is sent while the wrong model is on its way, and waits up to 3
seconds more. A message that is never sent has loaded a model for nothing, which leaves after a minute, as always.
