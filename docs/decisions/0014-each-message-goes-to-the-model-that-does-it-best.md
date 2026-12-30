# 14. Each message goes to the model that does it best

**Problem.** The best programmer that fits on a small computer takes 25 GB and a minute to load, which is a lot to wait
for "good morning". The one that talks fast, and sees, programs poorly. Another one knows about security. Nobody wants
to choose at each message, and the largest one does not always find the memory it needs.

**Decision.** A conversation can have `auto` in the place of a model, as new ones do. Then Astor chooses for each
message, in this order:

1. Whoever began an answer ends it.
2. A conversation where the last answer came from a model that programs, or from the one for security, goes on with it.
3. A file with a program in it, some code, or a folder ask for the one that programs. Words such as "pentest" or a CVE
   ask for the one that knows about security. So does a question about a file, if it is whether the file is safe. The
   next step tells, without the name of the file: there is nothing about security in `insurance.py`.
4. For any other message, [Qwen3-Embedding-0.6B][embedding] says what it is about. It compares the message with 102
   examples in English, and the 3 closest ones of each kind decide. A picture goes to a model that sees. A diagram goes
   to the one that talks: they all draw it well, and that one has it sooner. So does a request to paint, because it is
   another model that paints. What comes after an answer is also compared with 6 replies, such as "great, thank you!".
   Words like these mean so little that some would go to the one that programs, which takes a minute to say "welcome".
5. A hard question, such as a problem of logic, stays with the one that talks, which then thinks before it answers. If
   it cannot think, or the user wants somebody else for that, the question goes to who can. Nobody thinks when the
   effort is low, nor when the question was spoken: it would take a minute of silence.

A conversation can also have `thinking` or `coder` in the place of a model. The first step still counts, and then all
of it goes to whoever does that.

The settings say who does each kind of work, in `roles`. Then comes whether they can: a model needs 85% of the size of
its file, counting the memory that is free and all of the graphics card, and a context where the conversation fits.
When the first one cannot, or fails to load, the next one answers, and the page is told who should have done it and why.

A model that the user chooses is never replaced, and nothing goes to a model that lives elsewhere unless it has one of
the roles.

**What it gives.** Of 276 messages in eleven languages, written for this, 262 went to the right model, and of 141 more
with hard questions among them, 127 were taken for what they are. The hardest to tell from programming are questions
about programs, such as who made Linux, and requests for a picture. Of 77 about a file, 26 of the 27 on security went to
the right one, and 48 of the 50 on anything else. The first message ever waits from 4 to 10 seconds for the examples to
be read, once. After that it takes 60 to 180 ms, and up to 2 seconds when the small model has to load. The 85% was also
measured: with a model of 26 GB and that much of it in memory, 16 tokens a second still come out. With less, the disk is
read for every word.

Thinking first is worth it: out of 16 problems, Qwen3.5 9B solved 12 right away, in 22 seconds each, and 15 when it had
up to 1024 tokens to think, in 49.

GLM 4.7 Flash gets a temperature of 0.3 when it answers right away, and not the 1.0 that its makers recommend for most
tasks. It was asked 16 questions about defence, three times at each, and the 96 answers were read without knowing which
was which. At 0.3 there was nothing wrong in 30 of the 48, and at 1.0 in 20. What is left is a reason to check what it
says.

**What was turned down.**

- *Sending every hard question to the largest model that thinks.* It takes a minute to load and as long again to think,
  when the one that is already there gets nearly all of them. Whoever wants that one asks for `thinking`.
- *Letting the one that knows about security think first as well.* Asked 7 questions, GLM 4.7 Flash got as many details
  wrong as without it, and took half as long again. In one of them it opened the firewall that it was asked to close.
- *Asking a large model where the message should go.* It would have to be loaded, and that is what takes long.
- *Only words and patterns.* They know a file by its name, but "my page is ugly, make it better" has none, and there
  would be lists to keep in every language.
- *Choosing again at each message*, whatever came before. "Thanks!" would send away a model that takes a minute to come
  back, and that has read the whole project.
- *The average of the examples of each kind*, instead of the closest ones. It was right 117 times, because programming
  is many different things.

**What it costs.** Now and then the wrong model answers, and the user has to choose one by hand. A conversation that
started with programming stays with the one that programs, even if it ends up being about something else.

[embedding]: https://huggingface.co/Qwen/Qwen3-Embedding-0.6B
