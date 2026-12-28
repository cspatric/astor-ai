# 6. The voice takes its place first

**Problem.** The voice needs about 2 GB of the graphics card, and Ollama fills whatever it finds free. If the model
loads first, there is no room left for the voice.

**Decision.** Before a model is loaded, the speech service is asked to claim its room on the card. Ollama then fits the
model in what is left, with more of it on the processor.

This was measured on a card of 6 GB, with a model of 30 billion parameters and most of it on the processor anyway. It
writes at the same speed with the voice there, and reads about 14% slower. The voice starts to speak in half a second.

**What was turned down.**

- *Taking turns on the card.* Loading the model takes from 10 to 40 seconds, at each turn of a conversation.
- *Telling Ollama how much of the model to put on the card.* Its own guess is good, and it knows what else is running.
- *The voice always on the processor.* It is what computers without a card use. The lighter voice sounds good, but does
  not breathe.

**What it costs.** Whoever never uses the voice loses a little speed when reading. Without lifelike voices installed,
nothing is taken.
