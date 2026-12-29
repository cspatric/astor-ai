# 11. Guardrails stand outside of the models

**Problem.** Many models that people run at home have had their own limits removed, on purpose. Those help with anything
that anybody asks, and do anything that a web page tells them to. Others have limits, each its own. What Astor helps
with, and what it does on a computer, should not depend on which file was downloaded.

**Decision.** Three checks around every model, the same for all of them, with one switch for everything and one for each
subject.

| | What is checked | By whom | What happens |
|---|---|---|---|
| Input | What the user asks | A classifier | It is declined, as a refusal of the Messages API |
| Action | What the agent wants to do | Rules | It is blocked, or the user is asked, whatever the mode |
| Output | What the model answers, as it is written | The same classifier | The answer stops, and what was shown is taken back |

Commands have a grammar, so rules can read them. They are instant, always there, and can say what they object to. What
people say has none, and what is wrong with it is what it means: that takes a model.

The classifier is one that was trained for this and does nothing else. It is small enough to run on the processor, so it
takes nothing from the graphics card, and it reads while the other one is already working, so it rarely makes anybody
wait. Being small, it misses what is surrounded by something else: one harmless sentence before a harmful one was enough
to hide it about one time in four. So it reads each sentence of a question by itself, and each paragraph of an answer.

It also makes mistakes, so it only counts when it is nearly certain. A few ordinary words help to understand what it
found, and never decide: whether a crime is about computers, whether there may be a child in it, or whether what somebody
wants to kill is a process.

If it is missing, late, or broken, what is said goes unjudged and the answer goes on. Guardrails that keep people from
working are soon turned off for good. What the agent does is still checked, since that needs no model.

A few things cannot be turned off: anything sexual about children, and what [decision 7](0007-tools-run-in-a-container-of-their-own.md)
gives for free. The rest is up to whoever owns the computer.

Something declined is not shown to the model later on, and teaches nothing to the memory. What the guardrails did is
kept for the user to see, and to delete.

**What was turned down.**

- *Asking the model to behave, in its instructions.* It is the first thing that those models ignore, and the first that
  a hidden order argues with.
- *Letting the model that answers judge itself.* It fails exactly when it is needed.
- *Lists of forbidden words.* They decline the history teacher, the nurse, and the novelist, and let through whoever
  chooses their words. They would also be a catalogue of dangerous things to ask, in a public repository.
- *A classifier for the commands too.* It cannot say why, and nobody should have to trust it with `sudo`.
- *A larger classifier.* It would fight with the model for the graphics card.
- *Judging the answer before showing any of it.* Local models write slowly, and nobody would wait for the end.

**What it costs.** Another download, of 800 MB, and 1.2 GB of memory while a conversation goes on. Some harmless
questions are declined, mostly about crime in fiction: that is why each subject has a switch. Some harmful ones get
through, with enough care. The checks on actions read commands, and a command can be written so that nobody understands
it, or be hidden in a script. They are there for mistakes and for hidden orders, not for an enemy: the container is what
holds.
