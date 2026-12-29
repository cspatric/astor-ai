# 13. A diagram is a call

**Problem.** Asked for a simple flowchart, a model trained to write code wrote a web page: 185 lines of HTML and CSS,
which took four minutes on a laptop, and one more for it to go over them. A few lines of
[Mermaid](https://mermaid.js.org) say the same, and take about ten seconds.

**Decision.** `draw_diagram` is a tool like any other, and it takes the diagram in Mermaid. Nothing runs when it is
called. Whoever shows the conversation draws it from the call, with its own colors, and can start while the call is
still being written. The server only looks at how it begins, to tell the model at once when it is something else.

It needs no permission, in any mode, since it touches nothing.

**What it gives.** Coder Next was asked for five diagrams, in three languages. When it was told to write a `mermaid`
block in its answer, it did so for none of them: it ran `ls`, searched the internet, or wrote a picture by hand. With
the tool, it drew all five. These models were trained to act by calling something, so what they should do has to be
something to call.

**What was turned down.**

- *Telling it to write a block of Mermaid in the answer*, for the reason above. It is still drawn when a model does so.
- *Drawing on the server.* It takes a browser, and what comes out cannot follow the theme of the page.
- *Finding the mistakes on the server*, and sending them back to the model. That also takes Mermaid itself, which only
  runs in JavaScript. The page mends the most common ones, and shows the others.

**What it costs.** One more tool for the model to read about in every conversation. And a client that does not know
Mermaid has only the code of the diagram to show.
