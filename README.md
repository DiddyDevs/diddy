<div align="center">

<img src="assets/icons/diddy-pink-rounded.svg" width="88" alt="">

# Diddy

**Make Matrix yours.**

Chat with friends, jump into a call and watch a video together.<br>
Bring your Matrix account and pick a look that feels like you.

**[Download Diddy](https://diddy.zip/download)** · [Try the themes](https://diddy.zip) · [What's new](https://github.com/DiddyDevs/diddy/releases)

Linux · macOS · Windows · iPhone · iPad · [Self-hosted web preview](crates/diddy-browser-server/README.md)

</div>

![Friends in the Night Owls space planning a night under the stars in Diddy](crates/diddy-web/assets/img/app-en-diddy-1280.webp)

## A place for your people

**Catch up on your own time.** Follow a thread, vote in a poll or leave a voice message. Keep several accounts signed in and switch between them.

**Stay for the call.** Share your screen, turn on your camera or watch a video in sync. You can even use your phone as a camera and microphone.

![Six friends on a video call in Diddy](crates/diddy-web/assets/img/call-en-1100.webp)

**Pick your colours.** Choose a theme, set a custom background or let Diddy follow your device. Your friends can keep their own look. In spaces with Diddy profiles, other Diddy users can also see your name style, frame and badges.

## Get started

1. [Download Diddy](https://diddy.zip/download). See the [installation guide](docs/install.md) for platform requirements, unsigned installers, iOS sideloading, [Nix](docs/install.md#nix-and-nixos) and [the web preview](docs/install.md#in-the-browser).
2. Sign in with your Matrix account. For `@alex:example.org`, choose `example.org` as your homeserver. New to [Matrix](https://matrix.org/)? Choose **Create an account** on the sign-in screen.
3. Keep another signed-in device or your recovery key handy to restore encrypted conversations. You can chat with people on other connected servers, even if they use a different app.

<p align="center"><img src="assets/brand/crew.webp" width="520" alt="The Diddy crew"></p>

## From a terminal, for agents and automations

```sh
diddy message send Lounge "The build is done"
diddy event wait --for-me
diddy mcp install   # the same as tools for Claude Code, Codex and Cursor
diddy serve         # the same over HTTP, with webhooks
```

It works next to the app and without it: for a server or a container there is a `diddy` without the graphical parts. [How to use it](docs/command-line.md)

## Built with Rust

Diddy is built in Rust with [GPUI](https://www.gpui.rs) and the [Matrix Rust SDK](https://github.com/matrix-org/matrix-rust-sdk). The desktop, iOS and web apps share the same interface and Matrix code.

[Build from source](docs/build.md) · [Translate Diddy](docs/translating.md)

## License

[Apache-2.0](LICENSE). Releases made before the change stay available under AGPL-3.0-only. The files in [`dictionaries/`](dictionaries/README.md) are not part of Diddy and keep their own license.

Every installer and [release](https://github.com/DiddyDevs/diddy/releases) comes with the licenses of the third-party software in Diddy (`cargo xtask notices` writes them; [`deny.toml`](deny.toml) is the dependency policy).

Parts of `crates/diddy-ui/src/components/` are adapted from [GPUI Kit](https://github.com/longbridge/gpui-kit) (Apache-2.0); the files say which.
