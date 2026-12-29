# 16. A picture is painted alone

**Problem.** A model that paints well is as large as the ones that write: 12 GB, and 5 GB more for the one that reads
what to paint. The laptop that Astor was built on has 6 GB in its graphics card, and 30 GB of memory, most of which is
taken by the model of the conversation. Both at the same time do not fit. And a picture takes minutes.

**Decision.** One heavy thing at a time. A picture takes a turn in the same line as the answers, with the whole card to
itself. Every model of Ollama leaves before it starts, and so does the voice. Whoever loads a model next, in any process
of Astor, waits until the picture is done.

What paints is [stable-diffusion.cpp](https://github.com/leejet/stable-diffusion.cpp), as a new process for each
picture, which a small service starts. It reads the model from the disk as it goes, and keeps nothing. This was measured
on that laptop, with an RTX 3050, an NVMe disk, and pictures of about a megapixel in 4 steps:

| | Time | Graphics card | Its own memory | Read from the disk |
|---|---|---|---|---|
| From words, 6 pictures | 77 to 87 s | 5.2 GB | 1.9 GB | 15 to 41 GB |
| From another picture, 5 pictures | 120 to 133 s | 5.2 GB | 4.3 to 4.9 GB | 44 to 46 GB |
| Told to stop, in the middle of a step | 0.2 to 0.4 s until all is free | 0 | 0 | |

Its container may use 8 GB, copies of the disk included, and is no slower for it.

The model of the conversation can take over a minute to load again, and would do it only to say that the picture is
there. So it says beforehand all there is to say: what goes under the picture, and whether anything else is left to do.
If nothing is, the answer ends with the picture.

Smaller models paint for whoever only wants to read. Qwen3.5-9B did it for 10 of 36 messages such as "Describe a sunset
in the desert", and for 14 of them once it was told more clearly not to. So before it is painted, a picture that is all
the model calls for has the message sorted, apart from the conversation and by the same model: a picture, some work,
something to read, a question, or talk. It takes a second, and it was right about 40 messages in nine languages. For the
last three nothing is painted, and the model answers again.

**What was turned down.**

- *A server that is always on.* The one of the same project was tried, with the setting that keeps nothing. After a
  picture it still had 280 MB of the card and 2.4 GB of memory, for as long as it ran.
- *The model in the memory instead of on the disk.* It took 71 seconds instead of 80, and left 4.5 GB of memory for the
  rest of the computer.
- *Larger pictures.* With 1.7 times the pixels, a picture takes 30% longer, and its letters are not better.
- *More steps for pictures with words.* Twice as many take twice as long. "Café da Manhã" came out right with them, and
  "Festa de São João" did not.

**What it costs.** Nobody is answered while a picture is being painted, and the message after it waits for its model to
load. The disk has to be a fast one. And the answer that ends with a picture has no last message of the model, so
whoever shows a conversation has to show the caption of the call.

Words are the weak point. In English, both pictures that were tried have them right, and one of them was a change of the
words of the other. In Portuguese, 2 of 9 do: a letter with a tilde comes twice, or moves to its neighbor, and a change
of words left some of the old ones. Capitals were right once and wrong once.

**What was not measured.**

- A whole change of places: how long the model of a conversation takes to leave the card and to come back after the
  picture. The tests do it with stand-ins.
- The voice, when it is asked to speak in the middle of a picture. It should fall back to the light one, and nobody has
  seen it do so on the card.
- How well the smaller models choose between painting, writing an `.svg`, and drawing a diagram.
  `knows_which_pictures_are_painted`, in `live_creations.rs`, asks them.
