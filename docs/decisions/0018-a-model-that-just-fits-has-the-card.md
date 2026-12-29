# 18. A model that just fits has the card

**Problem.** [The voice takes its place first](0006-the-voice-takes-its-place-first.md), which costs little to a model
that is mostly on the processor anyway. It costs a lot to one that would fit on the card without the voice. Qwen3.5 9B
is one of those, on a card of 6 GB: whole, it writes 29 to 31 tokens a second, and 16 when a part of it is left out.
Ollama leaves a part of it out even when it is alone, as its guess is a careful one.

**Decision.** When a model whose size is close to that of the card is about to be loaded for a written conversation, the
voice does not claim its room, and Ollama is told to put every layer on the card. If that fails, for lack of memory, the
model is loaded the usual way, and it is not tried again for some time.

The voice comes back when it is needed. Before a line is read aloud, or an answer is given in a spoken conversation, a
model that has all of the card is sent away, and comes back smaller, beside the voice.

What is left of the card is known by the speech service, which is the one with the driver. It asks the driver, and lets
go of it, because a card that somebody holds never sleeps.

**What was turned down.**

- *Working out whether it fits.* It depends on the context, on the version of Ollama, and on what else is on the card.
  Trying takes two seconds when it does not fit.
- *The voice always leaving.* With the largest models there is nothing to gain, and the voice would take seconds to
  start instead of half of one.
- *Doing the same for a model of any size.* One that is much larger does not fit whatever is done, and one that is much
  smaller has room beside the voice.

**What it costs.** The first line that is read aloud after a written conversation waits for the voice to load, and the
next answer for the model. With Qwen3.5 9B, the context has to be of 16,384 tokens or less: 24,576 do not fit.
