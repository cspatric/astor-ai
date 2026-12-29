# 17. Two transcribers share the languages

**Problem.** Cohere Transcribe makes few mistakes and is fast on a processor, but it knows 14 languages. From any other,
such as Russian or Turkish, it makes up words in one of those.

**Decision.** Another transcriber, Qwen3-ASR, listens in the languages that the first one does not know, and in Chinese,
where it makes fewer mistakes. It is optional. The user can choose one of the two for every language that it knows. Each
one loads when somebody speaks in a language of its own, and leaves by itself. The API says who listens in each
language, so that no page has to know it.

Measured on a laptop, with 4 threads, on the first 20 recordings of each language in the test of
[FLEURS](https://huggingface.co/datasets/google/fleurs), and 100 in Chinese. The mistakes are out of 100 words, or out
of 100 characters in Chinese, Japanese, and Korean:

| | Cohere Transcribe | Qwen3-ASR |
|---|---|---|
| English | 4.8 | 4.1 |
| French | 6.6 | 11.8 |
| German | 3.3 | 6.2 |
| Italian | 2.2 | 6.3 |
| Portuguese | 3.6 | 8.0 |
| Spanish | 2.5 | 5.2 |
| Chinese | 8.2 | 6.2 |
| Japanese | 3.6 | 7.2 |
| Korean | 2.0 | 3.8 |
| Russian | | 8.9 |
| Turkish | | 11.7 |
| Seconds to read one of speech | 0.05 | 0.12 |

The end of a turn waits for the caption that is being read, so captions take a third of the time at most, whoever
reads them.

**What was turned down.**

- *Only Qwen3-ASR.* In most of the languages that both know, it makes about twice as many mistakes, in more than twice
  the time.
- *Letting the transcriber find out the language.* In one second of Turkish, it heard nobody in 12 of 30 recordings.

**What it costs.** 0.9 GB on the disk, and 1.1 GB of memory while somebody speaks in one of those languages. After six
seconds of speech, a turn ends about 1.8 seconds after the voice, and not one.
