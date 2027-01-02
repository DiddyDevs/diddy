# Diddy on the command line

Everything Diddy can do in a chat also works without its window: from a terminal, for AI agents (`diddy mcp`) and over HTTP for automations (`diddy serve`). The commands are the same everywhere.

The program is always called `diddy`, and there are two of them:

| | Calls and streams |
| --- | --- |
| The desktop app has the commands built in | Yes, in the app, which starts when it is needed |
| A small `diddy` without the graphical parts, for a server, a container or any computer without a desktop | No |

iPhone, iPad and the browser have no command line.

**The terminal does not find `diddy`?** The packages for Debian, Fedora, Arch and Nix put it where every terminal looks. On macOS, on Windows and with the AppImage press **Set Up** in Settings → Developer Tools → Diddy in a terminal, and open a new terminal window. That links the program in `~/.local/bin` and, if your shell does not look there, adds a line to its login file; on Windows it adds the folder to the `PATH` of your account. With Flatpak the command is `flatpak run app.diddy.Diddy`.

On Windows the program for the terminal is `bin\diddy.exe` in the folder of Diddy. The one next to `bin` is the app, which cannot write to a terminal.

## First steps

```sh
diddy login matrix.org          # opens nothing by itself: it shows a link to sign in with
diddy room list
diddy message send "#lounge:example.org" "Hello **everybody**"
diddy message list Lounge
diddy --help                    # and `diddy message --help`, `diddy message send --help`
```

If you use the desktop app, you are signed in already: both share the account. To sign in on a computer without a browser, open the link anywhere and paste the address you end up at.

A room is given by its ID, its address or its exact name, or by the Matrix ID of a person for the direct chat with them. If a name fits several rooms, nothing is sent and the answer lists them.

**Another account.** `diddy login` while signed in adds one, for example for a bot. `diddy account list` shows them, and `--account @bot:example.org` picks one for a command, for `mcp` or for `serve`.

**Encrypted rooms** work like in the app. `diddy recover` verifies the device with your recovery key, so that it can read older messages.

## Catching up

```sh
diddy inbox --unread                        # what you were notified of and have not read
diddy inbox --mentions                      # only what names you
diddy thread list Lounge                    # the threads of a room, each with its first message
diddy message list Lounge --thread '$…'     # one thread
diddy message search "release" --room Lounge
diddy event watch --for-me                  # what comes in, one line each
```

An event ID begins with `$`: put it in single quotes, or the shell takes it for a variable.

In an encrypted room `message search` looks on this device, a stretch of the history at a time: an answer can have no messages and still a `next`, which goes on further back. `searched_to_ms` says how far it got and `unreadable` how many messages had no key. Without `--room` only the homeserver is asked, which cannot look into encrypted rooms.

`inbox --unread` leaves out what was read once a page is loaded, so a page may be empty and still have a `next`. The `text` of an entry that is not written text (a photo without a caption, a poll without its question) is worded by Diddy, in the app's language if the app answers: programs go by `event_id`.

In a terminal `event watch` prints a line for people, in a pipe or with `--json` one line of JSON. `--kinds` picks, for example `--kinds message --kinds call`.

## For scripts

In a pipe, or with `--json`, every result is one line of JSON. Failures are JSON on the standard error output, with a `code` that stays the same, and the exit status says what kind it was:

| Status | Codes |
| --- | --- |
| 1 | `failed` |
| 2 | `invalid_input` |
| 3 | `not_found`, `ambiguous` |
| 4 | `not_signed_in` |
| 5 | `needs_desktop`, `needs_user` |
| 6 | `not_allowed` |
| 7 | `timeout`, `interrupted`: it may have happened or not |

```sh
id=$(diddy message send Releases "1.4 is built. Ship it?" | jq -r .event_id)
diddy event wait --room Releases --for-me --timeout 600 | jq -r '.events[0].data.text'
make 2>&1 | tail -20 | diddy message send Builds - --no-markdown
diddy event watch --for-me | while read -r event; do …; done
```

`event wait` returns a `cursor`. Pass it as `--after` the next time and nothing is missed in between. `"gap": true` means that something may be missing; read the room then.

A message can have a `--key`: sent again with the same key, it arrives only once.

`diddy commands` prints all commands with their inputs as JSON Schema. Each also takes its whole input as JSON: `--input '{"room": …}'`, or `--input -`.

## For agents

```sh
diddy mcp install                      # Claude Code, Codex and Cursor, as far as they are here
diddy mcp install claude --allow media # only one of them, and with more allowed
diddy mcp uninstall
```

This tells the agents the whole path of the program, for you only and for all projects. Start them anew afterwards. For any other MCP client:

```json
{ "mcpServers": { "diddy": { "command": "/usr/bin/diddy", "args": ["mcp"] } } }
```

Use the whole path (`which diddy`): some agents look for a bare name in the project first, where somebody else may have put a program of that name.

An agent may read and write messages, react, create rooms and invite people. The rest has to be allowed when it is started, as anybody can write a message that talks an agent into something:

| `--allow` | Adds |
| --- | --- |
| `media` | Calls, microphone, camera, streaming the screen, the soundboard |
| `moderate` | Deleting messages, removing people, leaving rooms, changing the profile |
| `files` | Sending files of the computer and saving files on it |
| `read-only` | Nothing: it takes writing away |

For example `diddy mcp install --allow media,files`. Signing in and out and the secrets of the account are never offered. This only limits what goes through MCP: an agent that can run programs can run `diddy` itself.

## Over HTTP

```sh
diddy serve                     # http://127.0.0.1:7878, shows where the token is
curl -H "Authorization: Bearer $TOKEN" -d '{"room": "Lounge", "text": "Hello"}' \
  http://127.0.0.1:7878/v1/message/send
```

| | |
| --- | --- |
| `POST /v1/<group>/<command>` | Runs a command; the input is JSON. `?account=` picks another account |
| `GET /v1/events` | Events as they happen (server-sent events), with `room`, `for_me`, `from`, `kinds`, `include_own`, `after` |
| `GET /v1/commands`, `GET /openapi.json` | What there is |
| `/mcp` | The same as `diddy mcp`, for agents on other computers |
| `GET /healthz` | `ok`, the only page without the token |

`--allow` works as for agents. `--webhook https://…` posts every event to an address, signed with `DIDDY_WEBHOOK_SECRET`: the header `X-Diddy-Signature` is `sha256=` and the HMAC-SHA256 of the body. An event that is not taken is tried again for half an hour.

It only listens on this computer. To reach it from others, put a proxy with TLS in front, since the token would go over the net as it is.

## On a server or in a container

The small `diddy` is one file. Unpack it from `diddy-cli-*.tar.gz` of the [release](https://github.com/DiddyDevs/diddy/releases) into your server, LXC container or image; it needs nothing but glibc and libstdc++ (on Debian and Ubuntu `apt install libstdc++6 ca-certificates`; x86_64 from Debian 12 or Ubuntu 22.04 on, ARM64 from Debian 13 or Ubuntu 24.04 on, not on Alpine). Then sign in once:

```sh
diddy login matrix.example.org --user bot
diddy room list
diddy serve
```

Without a terminal `serve` signs in by itself on the first start, with what the environment says:

```sh
DIDDY_PROFILE_DIR=/data DIDDY_HOMESERVER=matrix.example.org DIDDY_USER=bot \
  DIDDY_PASSWORD_FILE=/run/secrets/password diddy serve
```

Keep the profile on a volume, or the container is a new device after every start. `serve` only listens inside of the container; for the outside set `DIDDY_LISTEN=0.0.0.0:7878`. `diddy serve --check` is a health check.

When it is stopped, `serve` takes no more requests, ends the event streams, answers each `event wait` with `"gap": true` and a cursor to go on from, and waits up to five seconds for the other answers it still owes; a second Ctrl-C skips that. Then the accounts are closed. That is usually quick, but can take 17 seconds in all if a command hangs, and Docker kills a container after ten. Give it 20: `docker run --stop-timeout 20`, or `stop_grace_period: 20s` in a compose file.

| Variable | |
| --- | --- |
| `DIDDY_PROFILE_DIR` | Where everything is kept |
| `DIDDY_HOMESERVER`, `DIDDY_USER`, `DIDDY_PASSWORD`, `DIDDY_RECOVERY_KEY` | Signs in on the first start |
| `DIDDY_TOKEN` | The token; without it one is made and kept in `serve-token` in the profile |
| `DIDDY_LISTEN`, `DIDDY_ALLOW`, `DIDDY_WEBHOOK`, `DIDDY_WEBHOOK_SECRET`, `DIDDY_ACCOUNT` | As the options of `serve` |
| `DIDDY_LOG` | How much is logged, e.g. `debug` |
| `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY` | The proxy, as for other programs: `http://…` or `socks5://…`. One set in the app on the same profile comes first |

Each of the secrets can be read from a file instead: `DIDDY_TOKEN_FILE` and so on.

Without a credential store, as in a container, the access token and the key of the local database are kept in `session.json` in the profile, which only its user can read.

## Calls and streams

```sh
diddy call join Lounge                          # the microphone stays off
diddy stream start Lounge --source "Firefox"
diddy call state
diddy call leave
```

These start the desktop app if it does not run and do there what its buttons do, so whoever sits at the computer sees it. The screen cannot always be chosen from outside: on Wayland the system asks which one, and macOS wants to be allowed once. The command then fails with `needs_user`, and the stream starts as soon as somebody has chosen.

## How it works

One process at a time has the accounts. If the desktop app runs, it is the one. Otherwise the first command starts a process without a window, which keeps the accounts in sync and ends ten minutes after it was last needed (`diddy stop` ends it at once; its log is `command-line.log` in the profile). When the desktop app starts, that process makes room for it, and `mcp` and `serve` go on with the app.
