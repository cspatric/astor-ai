# 8. Each language has its own voice

**Problem.** There was one voice for everything, with a single language set when the service was built. An answer in
English was read by the rules of Portuguese and with a Brazilian accent. The voices also belonged to one engine, which
speaks one word after the other: on a card shared with the model, it could fall behind and stop inside a sentence.

**Decision.** Before each sentence, the speech service tells its language, by the most common words and the letters of
each one, and by what was said before when a sentence is too short to tell. The settings keep one voice for each
language, and a voice has a country. A second lifelike engine, OmniVoice, plans a whole sentence before the first sound.

Measured alone on a card of 6 GB, OmniVoice takes 1.5 GB and makes a sentence more than three times faster than it takes
to say. In sentences transcribed back, it got at most 2 or 3 words of 100 wrong in English and about 1 in Portuguese.

**What was turned down.**

- *A bigger voice.* The larger open ones need from 5.7 to 7.7 GB, which leaves no room for the model.
- *Asking the model which language it wrote in.* It costs time before each sentence, and common words are enough.
- *Only OmniVoice.* Its license does not allow commercial use, so it is a choice, and Qwen3-TTS stays.

**What it costs.** OmniVoice starts to speak a little later, as nothing is heard before the sentence is ready. Only one
of the two engines stays on the card, so when two languages use different ones, each change takes a few seconds.
