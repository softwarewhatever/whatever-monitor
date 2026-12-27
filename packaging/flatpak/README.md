# Flatpak

```sh
packaging/flatpak/build.sh             # target/packages/whatever-monitor-<version>-x86_64.flatpak
packaging/flatpak/build.sh --install   # also installs it for this user
flatpak run io.github.softwarewhatever.whatever-monitor
```

## How it works in the sandbox

A sandbox hides the processes, control groups and most files of the machine. So the app does not
measure anything there: it starts the agent that comes with it, `whatever-monitor-agent local`,
outside the sandbox with `flatpak-spawn --host`, and talks to it as it does to the one of a server
(`crates/remote/src/flatpak.rs`, `RemoteBackend::run_local`). That agent ends with the app and nothing
is installed. Unlike one on a server, it records only if the app says so, and it can act on processes
and containers.

`ssh` runs outside too, so servers work with the user's own keys and `~/.ssh/config`.

| Permission | Why |
|---|---|
| `--talk-name=org.freedesktop.Flatpak` | To run the agent and `ssh` outside the sandbox |
| `--device=dri` | To draw with the graphics card |
| `--socket=wayland`, `--socket=fallback-x11`, `--share=ipc` | The window |

There is no access to the network or to files, because the app itself needs neither.

Settings and history are in `~/.var/app/io.github.softwarewhatever.whatever-monitor`, apart from those
of the other packages.

## For Flathub

The [rules](https://docs.flathub.org/docs/for-app-authors/requirements) that matter most here:

- **The manifest there must not be made with AI**, not even in part. The one in this folder was, so do
  not submit it or a copy: write that one by hand, from Flathub's documentation. AI must not open the
  pull request either, nor write its text or the answers to reviewers.
- **What was made with AI has to be disclosed**, with which parts and about how much. That includes the
  code, the logos in `crates/design/assets/hardware`, the metainfo file and these documents.
- The repository has to be public, with a tag for the release. The links to the screenshots in the
  metainfo file are of the tag `v0.1.0`.
- New apps are usually refused until they have some history and users.
