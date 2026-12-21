# Stream Deck clock

A Rust clock that automatically detects either supported Elgato Stream Deck:

- **MK.2** (USB `0fd9:0080`): displays the clock across the 5-by-3 key grid.
  Each character occupies one column; physical key gaps interrupt the digits.
  All 15 key images are replaced. Press the top-left key to cycle colours.
  Holding the key does not repeat; release and press again to advance.
- **Stream Deck +** (USB `0fd9:0084`): displays the clock alongside the local date
  (e.g. `Fri 18 Dec 2026`), centered together on the 800-by-100 touch strip with
  at least 10 pixels of top and bottom padding. Time and date use smooth,
  anti-aliased Fira Sans. The first three keys (top row, left to right) show
  previous-track, play/pause, and next-track icons and control host media playback.
  Key 4 shows host output volume and toggles mute; rotary 4 adjusts volume.
  The bottom row is left untouched. Tap anywhere on the strip to cycle colours;
  long presses, swipes, other keys, and other rotary controls are ignored.

Both display local, 24-hour `HH:MM` with a blinking colon; the MK.2 retains its
seven-segment digits.
Brightness is left unchanged. Colours cycle through cyan, pink, amber, green, purple, and white.
The selected colour applies to the digits, colon, and date and resets to cyan on restart.

## Media controls (Stream Deck +)

Media controls use MPRIS on your desktop session's D-Bus, supported by players
such as Spotify, VLC, and browsers with media integration enabled. No `playerctl`,
root access, or simulated keyboard input is needed.

- Key 1: previous track.
- Key 2: play/pause. Shows a **pause** icon while the host is playing, otherwise a
  **play** icon. Host state is refreshed every 500 ms, including changes made
  outside the app. A command triggers a refresh rather than guessing the new state.
- Key 3: next track.

Each press sends one command; holding a key does not repeat it. Icons are white
and do not change with the clock colour. The active player is chosen using MPRIS:
prefer a playing player, then a paused player, then one with track metadata, then
the first available (alphabetical order breaks ties). Commands target the same
player whose state is displayed.

When no compatible player is available, or its state cannot be read, the icons
are dimmed and the clock keeps running. Unavailable players and media errors are
reported to stderr/the service journal; the app keeps checking for players.
Some players may not support skipping tracks. The MK.2 retains its clock-only
behaviour. On the +, stopping clears only the touch strip and top-row keys.

## Host audio (Stream Deck +)

Key 4 shows the default PipeWire audio output's volume percentage, plus a speaker
icon and `VOLUME` or `MUTED` label. Muted output is shown in amber, and its volume
percentage remains visible. Press key 4 to toggle mute once per press.

Turn rotary 4 clockwise to increase volume, or counterclockwise to decrease it,
by **2 percentage points per notch**, limited to **0-100%**. Adjusting volume does
not unmute the output. Pressing the rotary does nothing.

This uses `libpulse-binding` with a persistent native connection to PulseAudio
or PipeWire's PulseAudio-compatible server (`pipewire-pulse`). It controls the
default output, not an individual application's volume or a live audio signal
meter. There are no audio subprocesses or periodic volume queries.

Volume, mute, and default-output changes are delivered through server
subscriptions and reflected on the next display update. Commands are handled in
order on a dedicated worker, using fresh host state and reading back the result.
Channel balance is preserved when adjusting volume; the percentage represents
the loudest output channel. If another application sets volume above 100%, the
actual value is displayed; adjustments made here are still limited to 100%.

Requires `libpulse` and a running PulseAudio-compatible server. On CachyOS,
`pipewire-pulse` provides the server; WirePlumber and `wpctl` are not required by
this application. If audio is unavailable, key 4 shows a dimmed `NO AUDIO` / `--%`
display and errors are reported to stderr/the service journal. Operations have
bounded waits, and the worker reconnects after five seconds without blocking
the clock or media keys. The MK.2 is unchanged.

## Install on CachyOS / Arch Linux

Requires a Rust toolchain, `base-devel` (including `make`, `makepkg`, and a C
compiler), `pkgconf`, `systemd-libs`, `dbus`, and `libpulse`.
Build as your regular user, not root:

```sh
make install
```

This builds an optimized release binary, creates a native pacman package under
`target/package/`, and prompts for administrator approval to install it with
`pacman -U`. The package contains the application, a systemd **user** service,
USB-access rules for both models, documentation, and the bundled font licence.
The installed application needs neither Cargo, a source checkout, nor system
fonts; it uses the standard system libraries declared as package dependencies.
`make build` builds just the standalone binary at `target/release/stream-deck-clock`;
`make package` creates the package without installing it. Re-run `make install`
after changing the application to update the installed package, then `make restart`.

Reconnect the Stream Deck after the first installation so its USB-access rule
takes effect, and close any other running copy of the clock. Then:

```sh
make start       # Start in the background and enable at future logins
make status     # Inspect the service
make logs       # Follow its journal (Ctrl+C exits the log viewer only)
make restart    # Restart after an update or to change connected models
make stop       # Stop and disable automatic startup
```

The service runs as your user, not root, and starts at login, not before login.
USB access is granted to the active local desktop user. If the device is absent
or disconnected, the service retries every five seconds until it can connect.
Stopping the service clears the clock display and + top-row controls, without
changing host volume or mute state. Service restarts reset the colour.

These controls also work outside the checkout:

```sh
systemctl --user enable --now stream-deck-clock.service
systemctl --user status stream-deck-clock.service
journalctl --user -u stream-deck-clock.service -f
systemctl --user disable --now stream-deck-clock.service
```

To uninstall, stop and disable the service first, then run
`sudo -A pacman -R stream-deck-clock` and `systemctl --user daemon-reload`.

## Run

With Rust installed and the Stream Deck connected:

```sh
cargo run --release
```

Keep the process running to update the clock. Ctrl+C clears the clock display
(MK.2 keys or + touch strip and top-row controls) and exits.
Only changed images are sent to the device.
USB failures are reported and stop
the program; reconnect the device and restart if it is unplugged.
Close other Stream Deck software before running.

To write a single frame and exit (leaving that frame displayed, without input controls):

```sh
cargo run --release -- --once
```

Connect only one Stream Deck at a time. The program deliberately refuses to
choose if multiple supported devices are connected. Other models are not currently supported.

## Linux setup

Building requires a C toolchain, `pkg-config`, and libudev, D-Bus, and libpulse development headers.
On Debian/Ubuntu these are provided by
`build-essential pkg-config libudev-dev libdbus-1-dev libpulse-dev`.

If opening the device fails with a permission error, add these narrowly scoped
udev rules to `/etc/udev/rules.d/70-stream-deck-clock.rules` (requires administrator
access):

```udev
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="0fd9", ATTRS{idProduct}=="0080", TAG+="uaccess"
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="0fd9", ATTRS{idProduct}=="0084", TAG+="uaccess"
```

Then run `sudo udevadm control --reload-rules`, unplug and reconnect the Stream
Deck, and retry as your regular user. The rule grants the active local desktop
user access; do not run the clock as root.

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Tests check clock digits at day boundaries, colon blinking, and the pixel-to-key
mapping, plus colour rendering, press/release and touchscreen colour cycling,
touch-strip padding, date rollover, media press/release handling, and playback-state
icons, plus native volume scaling, audio button/rotary mapping, volume bounds
and channel balance, and volume/mute rendering, without requiring USB hardware or changing
host audio settings.
The MPRIS integration test starts its own private `dbus-daemon` and mock player to
check command delivery, external state changes, player disappearance, and error
recovery without touching your real media players. It requires `dbus-daemon`
(provided by `dbus` on CachyOS/Arch).

Two native audio tests are opt-in. The read-only desktop smoke test checks the
audio worker against your current server without changing volume or mute:

```sh
cargo test native_worker_reads_host_state_and_stops_cleanly -- --ignored
```

For volume/mute commands and default-output subscriptions, start a separate
virtual PipeWire server in one terminal (requires `pipewire`, `pipewire-pulse`,
and `pw-metadata`). This fixture never loads physical audio devices:

```sh
runtime="$(mktemp -d --suffix=-pulse-test)"
echo "$runtime"
PIPEWIRE_RUNTIME_DIR="$runtime" PIPEWIRE_REMOTE=clock-test PULSE_RUNTIME_PATH="$runtime" \
  pipewire -c "$PWD/tests/fixtures/pipewire.conf"
```

In another terminal, substitute the printed directory:

```sh
STREAM_DECK_CLOCK_TEST_AUDIO_RUNTIME=/tmp/PRINTED-DIRECTORY-pulse-test \
  cargo test native_commands_and_subscriptions_follow_host_audio_changes -- --ignored
```

Stop the test server with Ctrl+C afterward. The integration test changes only
its two virtual outputs, not the desktop's audio settings.

Fira Sans is bundled in `assets/` and embedded in the binary, so no system font
installation is needed. Its SIL Open Font License is included in
[`assets/FiraSans-LICENSE.txt`](assets/FiraSans-LICENSE.txt).
