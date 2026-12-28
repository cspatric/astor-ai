# 7. Tools run in a container of their own

**Problem.** The model decides which commands to run, and it reads files and pages that anybody may have written. Sooner
or later it will be talked into something.

**Decision.** The tools are another program, the runner, in another container. It sees one folder, and nothing else of
the computer. The API and the worker talk to it through a Unix socket in a folder that only they share, with a token. It
has no network in common with them or with the database, so what runs there has no address to attack.

**What was turned down.**

- *Running the tools inside the worker.* A command could read the password of the database from its environment.
- *No internet at all.* It is safer, but then nothing can be installed. This can be changed in `compose.yaml`.
- *A new container for each command.* What one command installs would not be there for the next.

**What it costs.** Programs that only exist on the user's computer are not there for the agent. The files of the folder
are the real ones, so they are protected in another way: asking first, and keeping what every edit replaced.
