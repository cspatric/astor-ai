# Security

Astor lets a model read files, change them, and run commands on your computer. A model can be wrong, and it can be
talked into things by the text that it reads. This page says what stands in the way, and what does not.

## Reporting a problem

Please do not write the details in a public issue. Use *Report a vulnerability* in the Security tab of this repository.
If it is not there, open an issue that only asks for a way to talk. Fixes go to the latest version.

## What is protected

| From | How |
|---|---|
| **A website that you have open**, sending requests to your computer | The API only answers to names that it knows, and refuses requests that come from the pages of other addresses. Its answers cannot be read from there either |
| **Other computers** | It only listens on `127.0.0.1` |
| **The model, or whoever talked it into something** | Tools run in a container that sees one folder, as a user without privileges, and without your keys or your environment. They have no network in common with the API, the worker, or the database |
| **Passwords and keys in your folder** | The agent does not read files such as `.env` or private keys, and a search skips them. What looks like a key does not go into a search, nor into an address, unless that is the address that you gave |
| **Commands that do more than one expects** | `sudo`, and what would destroy the computer or open it to others, are refused. Publishing, sending, installing, and deleting in bulk are always asked about, even in `auto` |
| **Orders hidden in a file or a page** | Once the agent has read something that gives orders to a model, it asks before anything but reading the folder, searches included. What the markup of a page hides from people is not shown to the model either |
| **An address that leads back inside** | A page could send the agent to your router, or to another program on your computer. The browser only opens public addresses, and looks at each redirect in the same way. Its container has none of your files, conversations, or keys, and it sends no cookies |
| **An address that carries something out** | A page could ask for one with what the agent has read in it. Only those that came from you, from a search, or from a page that it read are opened without asking, whatever the mode |
| **A change that you did not expect** | You see the difference before it is made, and only that one is made. Every edit can be undone |
| **Links and special files** | The tools do not leave the folder through a link, do not write to the data of Git, and ask before writing where editors keep commands that they run by themselves, even in the mode that accepts edits |
| **A page that the agent made** | It opens in a sandbox with an origin of its own, and cannot reach the API |
| **Something planted in the memory** | Only words that you wrote can get in, and what looks like a password, an order, or a permission is refused |

## What is not

- **Whoever can use your computer can use Astor.** There is no login. Do not open its port to a network, not even with a
  password in front: it was not made for it.
- **An allowed command can do anything in the folder** that you gave to `just setup`, even outside the one of the
  conversation. That includes the data of Git and the settings of editors, which run on your computer and not in the
  container. Look at what changed before you use them.
- **Commands cannot be undone**, only the edits of the agent.
- **Commands reach the internet and your network**, because installing packages needs it. So anything in the folder can
  be sent out by a command that you allow, or by any command in `auto` mode. If you can live without it, replace
  `networks: [outside]` with `network_mode: none` in the runner, in `compose.yaml`.
- **What it searches for leaves the computer.** The model chooses the words, which go to search engines, and they may
  say something about you or your work. A site knows when one of its pages is opened, so a page whose orders go
  unnoticed could learn a little from which of its links the agent follows. With `web_access` off, in the settings,
  there is none of that.
- **The browser goes by addresses and by markup.** Some routers also answer to their own house at its public address,
  which looks like any other: give yours a good password. What only a style sheet or a script hides is read like the
  rest.
- **What you allow for good is allowed as it is written.** `npm test` runs whatever `package.json` says today.
- **The guardrails read commands, and do not run them.** They catch mistakes, and orders hidden by somebody in a hurry.
  A script that the agent writes and then runs, or a recursive `grep`, can still show a password that is in the folder.
  The container is what holds, so keep out of the folder what must never leave it.
- **The guardrails about what is said can be wrong, both ways.** A careful question gets through, and an innocent one is
  sometimes declined. They can be turned off, all but the one about children. They are the work of a small model, which
  `just models --guard` gets: without it, nobody judges what is said.
- **A picture is judged by what is asked for.** Nobody looks at what the painter makes of it, nor at the picture that it
  changes.
- **A container is not a virtual machine.** It keeps mistakes in, but a hole in the kernel can let somebody out.
- **A model that somebody else serves reads what the conversation reads**, your files included. There is none unless you
  put a key in `.env`, and Astor never goes to one by itself. With `compose.cloud.yaml`, the worker reaches the
  internet, which it does not otherwise.
- **Conversations are not encrypted.** They are in the Docker volume `astor_db-data`, along with the contents of the
  files that were read and changed.
- **Forgetting a memory does not rewrite the past.** The message where you said it stays until you delete the
  conversation, and so does a summary that mentions it.

## Keeping it up to date

`cargo deny check` looks for known problems in the dependencies, here and at every change. The images of Docker come
from Debian, Distroless, Alpine, and the official Postgres and Node: `docker compose build --pull` and `docker compose
pull db` get their fixes, and `just up` starts them. SearXNG is pinned in `compose.yaml`, by version and digest. Search
engines change without notice, so when searches start to fail, a newer one is the first thing to try.
