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
- **What you allow for good is allowed as it is written.** `npm test` runs whatever `package.json` says today.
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
pull db` get their fixes, and `just up` starts them.
