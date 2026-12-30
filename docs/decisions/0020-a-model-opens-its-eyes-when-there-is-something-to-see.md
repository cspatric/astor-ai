# 20. A model opens its eyes when there is something to see

**Problem.** The part of Qwen3.5 9B that sees takes almost 1 GB of the graphics card, whether there is a picture or
not. On a card of 6 GB that is the place of a third of the model, which then works on the processor. [Decision
18](0018-a-model-that-just-fits-has-the-card.md) gives this model all of the card, but Ollama only gets there by
moving the eyes out, after it has failed once. Then it takes five times as long to look at a picture.

**Decision.** While nothing in the prompt is a picture, the model is loaded without that part, and with all the rest on
the card. When something is, it is loaded with both, and Ollama decides how much of it goes to the card.

Ollama has no setting for this. It goes by the files that a name stands for, so Astor gives the weights a name of their
own, such as `qwen3.5:9b-astor-text`. That takes a third of a second, once, and no room on the disk, since it is the
same file. Nobody has to know about it: Astor always speaks of the model by the name that the user gave it, and removes
the other one when that model is gone.

**What it gives.** Measured on the card that this was made for, with a context of 16,384 tokens:

| | To load | Reads, per second | Writes, per second | To look at a picture |
|---|---|---|---|---|
| Without its eyes, all on the card | 1.8 s | 1,315 tokens | 29 tokens | |
| With them, as Ollama decides | 3.3 s | 850 tokens | 15 to 17 tokens | 1.8 s |
| With them, told to have it all on the card | 5.3 s | 1,281 tokens | 29 tokens | 8.5 s |

**What was turned down.**

- *Leaving the eyes on the processor for good*, which is the last line of the table. It is slow to begin, every time,
  and slow to look.
- *Another copy of the model without eyes.* It would be 6 GB more to download, of what is there already.
- *Another program to serve the models.* llama.cpp by itself does have that setting. It would be one more thing to
  install and to keep up to date, and Ollama is what people already have.

**What it costs.** The first picture of a conversation makes the model leave and come back, which takes about 3 seconds,
and it reads the conversation again. Its eyes then stay open for as long as it is needed. Whoever asks Ollama for its
models sees one more name.
