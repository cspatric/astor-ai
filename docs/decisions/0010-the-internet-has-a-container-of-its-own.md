# 10. The internet has a container of its own

**Problem.** What a model knows ends on the day it was trained, and people ask about what came later. Looking it up
means opening addresses that a model chose, and any page can talk a model into choosing one: the router, the database,
whatever else is running on the computer. It also takes a search engine, and those that answer programs want an account,
a key, and usually a card.

**Decision.** The browser is another program, in another container. It opens the addresses that a model chooses, and has
nothing worth taking: no conversations, no files, no keys. Its network has nothing in it but the search. The API and the
worker talk to it through a Unix socket in a folder that only they share, as they do with
[the runner](0007-tools-run-in-a-container-of-their-own.md), so it has no way back to them.

It only opens public addresses. A name says nothing about where it leads, so what counts is the address behind it, and
the browser connects to exactly the one that it looked at. Each redirect is looked at in the same way. There are limits
to the time of the whole request, to the size once unpacked, and to how much of a page is parsed. What people cannot see
is left out, because it is where a page hides what it wants to tell a model.

[SearXNG](https://docs.searxng.org) runs next to it. It asks several search engines at the same time, without an account
or a key, and one that fails does not leave the others without an answer. It asks four of them:

| Engine | Why |
|---|---|
| Google, as other sites embed it | The best results, in any language |
| DuckDuckGo | Nearly as good, and it does not depend on Google |
| Keenable | Made for programs, and it knows the dates |
| Bing News | What happened today. It weighs half of the others |

This was measured at the end of 2026, from a home. Of 40 searches, one every 10 to 24 seconds, half were answered in
0.7 seconds, and all of them in 3. Google and DuckDuckGo never failed. Sites such as GitHub and MDN come up in general
searches already, so asking them too only brought noise.

Pages become Markdown, which says the same in far fewer words than HTML. The parser is the one of Servo, and what comes
after it is ours.

**What was turned down.**

- *Reaching the internet from the worker.* It has the password of the database and all the conversations, so a single
  address let through by mistake would have them at hand.
- *Leaving it to `curl`, in the runner.* The runner has the user's files, so it asks before each command. The model
  would also get all the HTML.
- *The API of a search engine.* It is one more account, with a card, that knows everything one person looks for.
- *Asking the engines ourselves.* They change without notice, and SearXNG is the work of many people who follow them.
- *A real browser, to run the scripts of pages.* It would take memory that the model needs, and it is far more to
  attack. Of a page that shows nothing without scripts, what it tells search engines about itself is read instead.
- *Libraries that find the article of a page.* They are good at articles, but of a shop they kept the questions and
  answers and lost the products. They also let through words of size zero, and characters that do not show.
- *Reading PDFs.* A file can be made to take any amount of time and memory, so it would need one more program, with
  limits of its own. The model is told to look for the same text on a page.
- *Passing for a person.* Some sites do not want programs, and say so. Then the model is told to try another one.

**What it costs.** Two more containers, which take a little over 100 MB of memory while nobody asks for anything, and
another 100 MB to download. The words of a search go to those engines, from the user's own connection. Since they change
without notice, the image of SearXNG has to be renewed more often than the others, and the list of engines looked at
again. Some sites turn programs away, some show little without scripts, and text that only a style sheet hides cannot be
told from the rest.
