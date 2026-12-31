# Installing Diddy

[Download Diddy](https://diddy.zip/download) for your device. Check the version label before downloading. Nightly builds let you try changes early and may have bugs.

## Installers

Every complete [release](https://github.com/DiddyDevs/diddy/releases) has installers for:

| System | Files |
|---|---|
| Linux, x86_64 and ARM64 | `.deb`, `.rpm`, AppImage, Flatpak |
| Linux, x86_64 (Arch) | `.pkg.tar.zst` |
| macOS on Apple silicon (Intel Macs are not supported) | `.dmg` |
| Windows, x64 and ARM64 | `-setup.exe` |
| iPhone and iPad, iOS 16 or newer | `.ipa`; a nightly has it only when that app changed |

[`release.yml`](../.github/workflows/release.yml) explains the channels.
The macOS and Windows installers are not code-signed, so the OS warns on first start.
On Arch Linux, install the `.pkg.tar.zst` with `sudo pacman -U`; replace it with a newer package
from a later release. Diddy does not replace the installed package itself.
The `.ipa` is not signed either: [AltStore](https://altstore.io), [SideStore](https://sidestore.io), [Sideloadly](https://sideloadly.io) or [xtool](https://xtool.sh) sign it with your own Apple ID and install it. Keep the extension of the app if the tool asks: it records the screen when you share it in a call. With a free Apple ID it has to be signed again every 7 days, and there are no push messages: Diddy stays connected in the background instead (Settings → Notifications).

## In the browser

The browser client is the same app compiled to WebAssembly. You host it yourself: a container serves the files, and the browser talks to the homeserver directly.

```sh
docker run --rm -p 8080:8080 -e DIDDY_HOMESERVER=example.org --read-only ghcr.io/diddydevs/diddy-browser:nightly
```

`:nightly` follows the nightlies, `:stable` the stable releases (appears with the first one). To build it yourself:

```sh
docker build -f crates/diddy-browser-server/Dockerfile -t diddy-browser .
```

Then open <http://localhost:8080>. Anywhere but on localhost it needs HTTPS and an origin of its own; the [server's README](../crates/diddy-browser-server/README.md) says how.

The browser prototype supports calls, media playback and voice messages. Use a test account. The [client's README](../crates/diddy-browser/README.md) lists the limits and what the browser stores.

## Without a desktop

`diddy-cli` is Diddy for servers, containers, agents and scripts: an archive for Linux in every [release](https://github.com/DiddyDevs/diddy/releases) and the image `ghcr.io/diddydevs/diddy-cli`. See [Diddy on the command line](command-line.md). The desktop app has the same commands.

## Nix and NixOS

```sh
nix run github:DiddyDevs/diddy/channel/nightly --accept-flake-config
```

| Flake reference | What you get |
|---|---|
| `github:DiddyDevs/diddy/channel/nightly` | the newest nightly or stable release |
| `github:DiddyDevs/diddy/channel/stable` | the newest stable release (appears with the first one) |
| `github:DiddyDevs/diddy` | main; may compile locally |

The channels move once a release is in the binary cache `diddy.cachix.org` (x86_64 and aarch64), so nothing compiles on your machine. In a system flake:

```nix
# flake.nix: no `inputs.nixpkgs.follows`, only Diddy's own pin is in the cache
inputs.diddy.url = "github:DiddyDevs/diddy/channel/nightly";

# configuration.nix
environment.systemPackages = [ inputs.diddy.packages.${pkgs.stdenv.hostPlatform.system}.default ];
nix.settings.extra-substituters = [ "https://diddy.cachix.org" ];
nix.settings.extra-trusted-public-keys = [ "diddy.cachix.org-1:73iFGm9IC5DPpy7NDTOnfL81noA5mkkOmQeJ0qzqMCc=" ];
```

`nix.settings` takes effect after a switch, so pass `--option extra-substituters https://diddy.cachix.org --option extra-trusted-public-keys diddy.cachix.org-1:73iFGm9IC5DPpy7NDTOnfL81noA5mkkOmQeJ0qzqMCc=` to the first `sudo nixos-rebuild switch`.

Diddy does not check for updates when it comes from Nix (`DIDDY_NO_UPDATE_CHECK=0` turns that back on). Update with the flake input:

```sh
nix flake update diddy
sudo nixos-rebuild switch --flake .
```

Or let NixOS do it, for a system flake in a local git repository:

```nix
system.autoUpgrade = {
  enable = true;
  flake = "/etc/nixos#my-host";
  flags = [ "--update-input" "diddy" "--commit-lock-file" ];
  dates = "hourly";
};
```
