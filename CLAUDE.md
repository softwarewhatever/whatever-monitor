# whatever-monitor

A native Linux system monitor: Rust, GPUI 0.3, Material 3 Expressive. It must feel smooth, stay
light, and be able to show any past moment.

## Crates

| Crate | Role | May depend on |
|---|---|---|
| `core` | Snapshots, `Collector`, `Recordable`, the engine | no GPUI, nothing Linux-specific |
| `linux` | Collectors reading `/proc` and `/sys`, and the desktop's wallpaper | `core` |
| `windows` | The same for Windows, so far only the network. Compiles to nothing elsewhere | `core` |
| `history` | Records snapshots, restores past moments | `core`; no GPUI |
| `design` | Theme and components, a thin layer over `gpui-m3` | no app data |
| `app` | Hub, time machine, config, persister, views | all of them |

Data flow: collector thread → `Topic` → subscribed views. The recorder taps the same snapshots.
In the past, the `TimeMachine` fills every topic from disk instead.

## Everything must work in the past

The app shows either now or one past moment, and every new feature must support both.

**Data and collectors**
- Everything measured goes in a snapshot and reaches views through a `Topic`. Views never read
  `/proc`, the disk or a collector directly: that data could not be shown for a past moment.
- `Collector::Output` must be `Recordable`, so a collector without it does not compile.
- Encode only what was measured then. Rebuild anything derived from earlier samples, like a chart's
  history, in `restore`, and set `LOOKBACK` to how far back it needs records.
- Never change `NAME`. When the encoding changes, increase `VERSION` and keep decoding old versions.
- Set `RECORD_EVERY` with disk use in mind; large snapshots should be recorded less often.
- Test each `Recordable` with a round trip.

**Views and components**
- Handle `latest()` being `None`: it also means "nothing was recorded at that moment". Never show
  zero, or the previous value, in its place.
- Do not use the current time to interpret a snapshot. If its age or time matters, record it.
- Animate values only through `design` (`glide`, `Sparkline`). They hold still in the past, where
  consecutive snapshots may be hours apart.
- An action on the live system, such as ending a process, must be unavailable in the past
  (`TimeMachine::moment()` is `Some`): the PID may belong to another process by now.
- Accumulating data in a view is wrong: it would miss what happened before and mix up moments.

**Settings**
- Each optional feature gets a setting in `AppConfig`, including anything about time travel
  (`AppConfig::history`). Turning a feature off must leave no way to get stuck in it.
- What a page shows, and which pages are open, is also config (`AppConfig::cpu`, `layout`...), never
  state of a view. Keep it plain data, without GPUI types or entities.
- The `persister` saves all of `AppConfig`, theme included, to `~/.config/whatever-monitor/config.toml`
  by itself: a view only calls `AppConfig::update`. A view may keep state of its own only if it should
  be gone after a restart, like an open dialog.
- Every setting derives `Serialize` and `Deserialize`, never with `#[serde(skip)]`. To rename a field
  or variant, add `#[serde(alias = "old_name")]`. An `Option` must be `None` by default.
- Add each new setting to `everything_changed` in `app/src/persister.rs`, which tests that all of them
  survive a restart. A saved value may no longer fit, such as the index of a removed device: handle it.

**In a sandbox**
- In a Flatpak the app sees almost nothing of the machine, so "this computer" is an agent outside, over
  the same protocol as a server (`RemoteBackend::run_local`). It has to do all that `LocalBackend` does.
- To act on the machine, add a variant to `Control` in `core`, do it in `Controller` in `linux`, and
  call it through `Backend::control`. Never call `monitor_linux` from a view.
- What it takes to act on something, like the `live` of a process, is never recorded. Write it in
  `Recordable::encode_live`, or it does not reach the app in the sandbox.
- Run a program of the machine with `host_command` in `remote`, or in the agent; never directly.
- An agent on a server is read-only: only the one that the app itself runs has `Access::Owner`.

**What cannot be loaded**
- Never swallow a failure to load something: every `Collector` is also a `LoadFailure`, and reports
  what its latest `collect` did not get, from where and why. Read with `Result<_, FailureCause>`, and
  turn it into the snapshot's `Option` with `FailureLog::load`.
- The engine passes the reports to the `LoadFailureRegister`. Views get them from the
  `LoadFailureSnapshot` topic, never from the register, so that they also exist in the past.
- What is absent for a good reason is not a failure: a delta before the second sample, a process that
  exited, an empty slot, a card that is asleep.

## Adding a collector

1. Define its snapshot in `core/src/snapshot.rs`.
2. Implement `Recordable` in `core/src/recordings.rs`, with a round-trip test.
3. Implement `Collector` and `LoadFailure` in `linux`.
4. Register it in `app/src/main.rs`. Recording and time travel then work by themselves.

**For more than one platform**
- Each platform's crate has its own collector, with the same name and the same `Output`. Which one is
  used is decided at compile time in `app/src/platform.rs`, never at run time.
- What only some platforms report is an `Option` in the snapshot, `None` on the others.
- If a platform reports a value only as parts of a formula, never write the formula in the collector.
  Give it a small struct named `...Adapter`, whose fields are what was reported and whose method is
  named after the result, such as `LinkSpeedAdapter { speed }.mbps()`. Test it on its own.
- Keep these adapters free of system calls, so that their tests run on every platform.

**Sensors**
- A sensor that tells only an instant is not read once per sample: that mostly shows the work of the
  collectors, which wake up together. Average it, as `Sampler` does (`linux/src/power.rs`), or take the
  difference of a counter.

## Adding a page

Each topic has its own page, and the window shows one or two of them (`Layout`).

1. Add it to `Page` in `app/src/layout.rs`, and its label, icon, shape and view in `app/src/views/page.rs`.
   The navigation rail, its split menu and the workspace then include it. A page about one machine
   goes in `Page::OF_MACHINE`; one about all of them in `Page::GLOBAL`, which is above the machines
   and stays the same whichever is selected.
2. Give it a config struct in `AppConfig` for what can be hidden, with a `toggle` for each part.
3. Render through `adaptive`, which gives the page's size: in a split it can be as narrow as 270 px.
   Never decide a page's layout from the window's size.
4. If it has a main chart, implement `PageChart` for it and `Plotted` for its metrics, and show a
   `MetricChart` (`app/src/views/chart.rs`). A click on the chart then offers every metric, alone or
   combined. What can be charted is an enum in `core` that implements `Metric`, with samples from
   0 to 100: if they are not percentages, `PageChart::values` says what the top is. What is chosen is a
   `Selection` in the page's config. Never write a page's own chart menu.
5. If it has a temperature, show it apart from the main chart, with a `TemperatureChart`
   (`app/src/views/temperature.rs`) and a `temperature` setting. Its history is a `SensorHistory`.
   The same goes for power, with a `PowerChart` (`app/src/views/power.rs`) and a `power` setting. The
   sensor of an APU is for the whole chip: never show it as the power of its graphics alone
   (`Gpu::shares_power`), nor add it to that of the CPU.
   Either can move into the main chart, with the axis at the right (`Beside` in `chart.rs`). There is
   one such axis, so only one `Sensor` at a time: it is the `beside` setting.
6. What is only up or down is never a line: show it with a `StatusChart` (`app/src/views/status.rs`),
   where down looks bad and "not known" is not down. It never shares a chart with other data.

**Charts**
- Every chart has a class (`ChartClass`), which says which styles (`ChartStyle`) it can have. Its style
  is a setting of its own, resolved with `ChartClass::resolve`, and is chosen from its `ClickMenu`.
- `AppConfig::chart_span` is how much time all charts show. For more than a minute the `Hub` puts
  `LongCharts` into the snapshots, with an average for each slot; a gap stays a gap. A `Recordable` with
  a history sets `HAS_CHARTS` and implements `chart_values` and `with_charts`.
- The last sample of a long chart is an average. For the current value read `TopicSubscription::plain`,
  never the last sample of `latest`. Take the time between samples from `TopicSubscription::clock`.
- Name every series (`Series::named`) and give the chart a `readout`, so that the pointer shows its
  values and their time. Only previews and tiny charts in a list have none.
- Lines of several units go through `plot` (`app/src/views/plot.rs`), which gives a second unit the axis
  at the right.
- An agent that knows long charts says so with `CHARTS_FEATURE`. Handle one that does not.

**For more than one machine**
- A view that shows several machines follows them with `Sources` (`app/src/views/board/sources.rs`),
  never with the `Hub` of the selected one. A `Line` says which machine it is of.
- They go to the past together: `ServerManager` gives the `TimeMachine` those that the board shows. Keep
  a machine within reach only while something needs it (`Reach`).
- Say which machine something is of only if there are several, and after its own name if both may
  not fit.

## Other rules

- Views subscribe through the `Hub`; never pass snapshots as props.
- Collectors stop when nobody needs them. Slots keep only the latest value. No tokio.
- The window draws its own frame and shadow: use `WindowFrame::content_size`, never
  `Window::viewport_size`.
- Never block the UI thread with disk access or parsing.
- Cache only leaf views: GPUI turns caching off inside a cached view that redraws.
- Look APIs up in the crate source under `~/.cargo`, do not guess them.
- Before finishing: `cargo fmt --all`, `cargo clippy --workspace --all-targets` without warnings, and
  `cargo test --workspace`.
