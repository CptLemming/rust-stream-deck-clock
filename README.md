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
  Remaining keys are left untouched. Tap anywhere on the strip to cycle colours;
  long presses, swipes, other keys, and knobs are ignored.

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
behaviour. On the +, stopping clears only the touch strip and first three keys.

## Install on CachyOS / Arch Linux

Requires a Rust toolchain, `base-devel` (including `make`, `makepkg`, and a C
compiler), `pkgconf`, `systemd-libs`, and `dbus`. Build as your regular user, not root:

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
Stopping the service clears the clock display and + media keys. Service restarts reset the colour.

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
(MK.2 keys or + touch strip and media keys) and exits. Only changed images are sent to the device.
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

Building requires a C toolchain, `pkg-config`, and libudev and D-Bus development headers.
On Debian/Ubuntu these are provided by
`build-essential pkg-config libudev-dev libdbus-1-dev`.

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
icons, without requiring USB hardware.
The MPRIS integration test starts its own private `dbus-daemon` and mock player to
check command delivery, external state changes, player disappearance, and error
recovery without touching your real media players. It requires `dbus-daemon`
(provided by `dbus` on CachyOS/Arch).

Fira Sans is bundled in `assets/` and embedded in the binary, so no system font
installation is needed. Its SIL Open Font License is included in
[`assets/FiraSans-LICENSE.txt`](assets/FiraSans-LICENSE.txt).
