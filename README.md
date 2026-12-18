# Stream Deck clock

A Rust clock for the Elgato Stream Deck MK.2 (USB `0fd9:0080`).
Displays local, 24-hour `HH:MM` in cyan seven-segment digits across the
5-by-3 key grid, with a blinking colon. Each character occupies one column;
the physical gaps between keys interrupt the digits. All 15 key images are
replaced. Brightness is left unchanged.

Press the top-left key to cycle through cyan, pink, amber, green, purple, and
white. Holding the key does not repeat; release and press again to advance.
The selected colour applies to both digits and colon and resets to cyan on restart.

## Run

With Rust installed and the Stream Deck connected:

```sh
cargo run --release
```

Keep the process running to update the clock. Ctrl+C clears all keys and exits.
Only changed keys are sent to the device. USB failures are reported and stop
the program; reconnect the device and restart if it is unplugged.
Close other Stream Deck software before running.

To write a single frame and exit (leaving that frame displayed, without button controls):

```sh
cargo run --release -- --once
```

The program deliberately refuses to choose if multiple MK.2 devices are connected.
Other models are not currently supported.

## Linux setup

Building requires a C toolchain, `pkg-config`, and libudev development headers.
On Debian/Ubuntu these are provided by `build-essential pkg-config libudev-dev`.

If opening the device fails with a permission error, add this narrowly scoped
udev rule to `/etc/udev/rules.d/70-stream-deck-clock.rules` (requires administrator
access):

```udev
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="0fd9", ATTRS{idProduct}=="0080", TAG+="uaccess"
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
mapping, plus colour rendering and press/release colour cycling, without requiring
USB hardware.
