# Whatever Monitor

A native system monitor for Linux that can show any past moment. Written in Rust with
[GPUI](https://www.gpui.rs) and Material 3 Expressive.

<p align="center">
  <img src="docs/screenshots/board.png" width="860" alt="The Expressiveness page: a wide chart with the usage and power of the CPU, a dense view of six cores, the GPU as bars, a disk as steps, and the CPU temperature together with the memory">
</p>

## Expressiveness: a board of your own

Your machines on one page, arranged by you. It starts with empty blocks, and each becomes the chart
you want.

- **Combine anything:** up to eight readings in a block, even of different units. See the power of the
  CPU rise with its usage, or its temperature next to the memory.
- **All your machines:** a block can mix readings of this computer and of your servers, over SSH.
- **A style for each block:** lines, areas, bars, steps, or a dense view that fits many cores in little
  space.
- **Your layout:** one to four columns. Drag a block by its title to move it, or by its corner to
  resize it.
- **Any moment:** the board goes back in time like every other page, with all its machines together.

<p align="center">
  <img src="docs/screenshots/board-light.png" width="860" alt="The same board in a light pink theme, with charts of the last hour. Where nothing was recorded there is a gap">
</p>
<p align="center">The same board over the last hour, in another theme. Where nothing was recorded, there is a gap.</p>

## Go back in time

Something was slow ten minutes ago? Everything the app measures is also recorded, so the time bar
takes **every page** back to that moment: the charts, but also the apps, processes and containers of
that time.

- It keeps the last 24 hours, in at most 500 MB. The oldest recordings are deleted first.
- What was not recorded is shown as missing, never as zero.
- Recordings stay on your computer, in `~/.local/state/whatever-monitor/history`. The **Record**
  button turns them off.

<p align="center">
  <img src="docs/screenshots/past.png" width="720" alt="The CPU page as it was at 14:16:39, when all cores were busy, with the button to go back to live">
</p>

## What it shows

| Page | |
|---|---|
| **System** | The whole computer: gauges, hardware, storage and network |
| **Expressiveness** | [Your own board](#expressiveness-a-board-of-your-own), for all your machines |
| **CPU** | Usage as a whole or per core, clocks, temperature, power, and which cores are asleep |
| **Memory** | RAM and swap, what they are used for, which apps use them, and their power where it is measured |
| **GPU** | Usage, engines, video memory, clocks, temperature and power |
| **Disks** | Activity, speed, volumes, and the temperature and health of SSDs |
| **Network** | Speed of each adapter, and traffic by hour, day and month |
| **Apps** | What each app uses, with all its processes |
| **Processes** | A list or a tree, with search |
| **Docker** | Containers and images |
| **Failures** | What could not be loaded, from where and why |

### See it your way

- **A style for each chart:** click one to draw it as lines, areas, bars, steps or a dense view.
- **Together:** the temperature or the power can share a chart with the usage of the CPU or GPU.
- **From a minute to 24 hours:** one slider sets the time for all charts, live and in the past. The
  longer ones show averages, and start from what was already recorded.
- **Exact values:** point at a chart to read what was measured, and when.

<p align="center">
  <img src="docs/screenshots/cpu.png" width="720" alt="The CPU page: usage and power in one chart, the temperature below it, a bar for each core, and the time bar">
</p>
<p align="center">Usage and power of the CPU in one chart, each with its own axis</p>

Apps and processes can be paused, resumed and ended from their pages, and containers started and
stopped. Not while you look at the past, of course.

<p align="center">
  <img src="docs/screenshots/split.png" width="720" alt="Memory and GPU side by side, in a light blue theme">
</p>
<p align="center">Two pages side by side: right-click one in the sidebar</p>

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/cores.png" alt="A chart for each CPU core, with the sidebar collapsed"></td>
    <td width="50%"><img src="docs/screenshots/system.png" alt="The System page, with gauges and the hardware"></td>
  </tr>
  <tr>
    <td align="center">A chart for each core, with the sidebar collapsed</td>
    <td align="center">The computer at a glance</td>
  </tr>
</table>

The colors come from a color you pick or from a picture, light or dark, and can follow the system.

### At home on Omarchy and COSMIC

On [Omarchy](https://omarchy.org) and on COSMIC, the desktop of Pop!_OS, the app can wear the theme of
your desktop. Turn on **Desktop theme** under **Theme** in the sidebar, and it takes the colors of the
current theme, your own themes included. When you switch to another one, or COSMIC goes from light to
dark, the app changes with it, without a restart.

- Colors that would be hard to read are adjusted, so that text and charts stay legible.
- It works in the Flatpak too.
- On COSMIC it needs a recent version, such as 1.12 in Pop!_OS 26.04.
- Turn it off, and the colors you had chosen are back.

<p align="center">
  <img src="docs/screenshots/omarchy.png" width="860" alt="The same board in four themes of Omarchy: Tokyo Night, Gruvbox, Catppuccin Latte and Matte Black">
</p>
<p align="center">Tokyo Night, Gruvbox, Catppuccin Latte and Matte Black</p>

## Install

Newer versions than 0.1.0 have a `.deb`, an `.rpm`, an AppImage and a Flatpak for x86_64 in their
[release](https://github.com/softwarewhatever/whatever-monitor/releases).

One command also builds the first three into `target/packages`. It needs podman or docker:

```sh
packaging/build.sh            # all of them
packaging/build.sh appimage   # only one: deb, rpm or appimage
```

Each has the agents for x86_64 and ARM servers too, so the app can install them from there.

They run on systems with glibc 2.35 or newer, such as Ubuntu 22.04, and need a Vulkan driver.

A Flatpak has a script of its own, which [its notes](packaging/flatpak/README.md) explain:

```sh
packaging/flatpak/build.sh --install
```

To sign what was built, with the key of the author in `Cargo.toml` (it needs `rpmsign`, which Fedora
has in `rpm-sign` and Debian in `rpm`):

```sh
packaging/sign.sh
```

It signs the `.rpm` itself, and writes `SHA256SUMS`, its signature and the public key next to the
packages. To check a download, with all of them in one folder:

```sh
gpg --import whatever-monitor.asc
gpg --verify SHA256SUMS.asc SHA256SUMS && sha256sum --check --ignore-missing SHA256SUMS
```

### Publishing a release

Pushing a tag that starts with `v` builds everything and publishes it. A push without one does not.

1. Set the version in `Cargo.toml` and run `cargo check`, which updates `Cargo.lock`.
2. In the metainfo file in `packaging`, add a `<release>` above the others and put the new tag in the
   links to the screenshots.
3. Run `packaging/check-version.sh`, commit and push.
4. `git tag v0.2.0 && git push origin v0.2.0`

If the tag is not of the version in those files, nothing is built or published.

## Run from source

With a recent stable Rust (the packages use 1.101) and, on Debian and Ubuntu:

```sh
sudo apt install build-essential cmake pkg-config libfontconfig-dev libfreetype-dev \
    libwayland-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
cargo run --release
```

It runs on Wayland and X11.

## Good to know

- **Graphics cards:** AMD cards, with the `amdgpu` driver, report the most. For others it shows what
  the kernel tells about every card, which depends on the driver.
- **Power of the CPU and memory:** most kernels let only the administrator read it. To allow it until
  the next restart of the computer, run `sudo chmod a+r /sys/class/powercap/intel-rapl:*/energy_uj`
  (also for AMD) and open the app again. It is restricted because a program could learn secrets of
  others from exact readings. An AMD CPU with integrated graphics may not need it: its graphics
  report the power of the whole chip. The power of the memory is mostly measured on servers and some
  laptops.
- **Power of graphics cards** is that of AMD cards, for now.
- **Traffic history** needs [vnStat](https://humdi.net/vnstat/). Without it, the Network page says how
  to install it.
- **SSD health** comes from UDisks, which most desktops already run.
- **Windows** is not supported yet. Only the network collectors exist so far.
- **Longer charts of a server** need its agent to be of version 0.1.2 or newer. With an older one
  they only fill up while the app is open.
- **Settings** are saved in `~/.config/whatever-monitor/config.toml`.

## Development

| Crate | Role |
|---|---|
| `core` | Snapshots, collectors' interface and the engine |
| `linux`, `windows` | Collectors for each platform |
| `history` | Records snapshots and restores past moments |
| `design` | Theme and components, over [`gpui-m3`](https://github.com/chrx3/gpui-m3) |
| `app` | Views, settings and the time machine |

[CLAUDE.md](CLAUDE.md) has the architecture and the rules for new collectors and pages. Before
sending a change:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets
cargo test --workspace
```

## License

Copyright © 2026 Whatever Software Lab <software.whatever@gmail.com>

Whatever Monitor is free software under the [GNU GPL, version 3 or later](LICENSE). You may use,
change and share it. If you distribute it, or a program built on it, that program must be under the
same license, with its source, and keep the credit in [NOTICE](NOTICE).
