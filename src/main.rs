use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{thread, time::Duration};

use anyhow::{Context, Result, bail};
use chrono::{Local, NaiveTime, Timelike};
use elgato_streamdeck::{StreamDeck, StreamDeckInput, info::Kind, list_devices, new_hidapi};
use image::{Rgb, RgbImage, imageops};

const KEY_SIZE: u32 = 72;
const COLUMNS: u32 = 5;
const ROWS: u32 = 3;
const INK: Rgb<u8> = Rgb([50, 220, 255]);
const COLOURS: [Rgb<u8>; 6] = [
    INK,
    Rgb([255, 80, 150]),
    Rgb([255, 180, 50]),
    Rgb([80, 255, 120]),
    Rgb([180, 100, 255]),
    Rgb([255, 255, 255]),
];
const BACKGROUND: Rgb<u8> = Rgb([0, 0, 0]);

#[derive(Default)]
struct ColourCycle {
    index: usize,
    top_left_down: bool,
}

impl ColourCycle {
    fn handle_input(&mut self, input: StreamDeckInput) {
        if let StreamDeckInput::ButtonStateChange(buttons) = input {
            let pressed = buttons[0];
            if pressed && !self.top_left_down {
                self.index = (self.index + 1) % COLOURS.len();
            }
            self.top_left_down = pressed;
        }
    }
}

fn main() -> Result<()> {
    let mut once = false;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--once" => once = true,
            "--help" | "-h" => {
                println!(
                    "Stream Deck MK.2 clock\n\n\
                     Usage: rust-stream-deck [--once]\n\n\
                     Displays local 24-hour time across all 15 keys.\n\
                     Press the top-left key to cycle colours.\n\
                     --once  Write one frame and exit, leaving it displayed.\n\
                     Ctrl+C clears the keys and exits."
                );
                return Ok(());
            }
            _ => bail!("Unknown argument: {argument}. Use --help for usage."),
        }
    }

    let hid = new_hidapi().context("Failed to initialize USB HID access")?;
    let devices: Vec<_> = list_devices(&hid)
        .into_iter()
        .filter(|(kind, _)| *kind == Kind::Mk2)
        .collect();
    let (kind, serial) = match devices.as_slice() {
        [device] => device,
        [] => bail!("No Stream Deck MK.2 found. Check its USB connection."),
        _ => bail!("Multiple Stream Deck MK.2 devices found; connect only the one to use."),
    };
    let deck = StreamDeck::connect(&hid, *kind, serial).context(
        "Cannot open the Stream Deck. Close other Stream Deck apps and check USB permissions \
         (see README.md)",
    )?;
    let running = Arc::new(AtomicBool::new(true));
    let signal_running = Arc::clone(&running);
    ctrlc::set_handler(move || signal_running.store(false, Ordering::Relaxed))
        .context("Failed to install Ctrl+C handler")?;

    println!("Connected to Stream Deck MK.2. Displaying local time; Ctrl+C to stop.");
    let mut previous = Vec::new();
    let mut colour = ColourCycle::default();
    while running.load(Ordering::Relaxed) {
        let now = Local::now().time();
        let tiles = key_images(&render_clock(now, COLOURS[colour.index]));
        for (key, tile) in tiles.iter().enumerate() {
            if previous.get(key) != Some(tile) {
                deck.set_button_image(u8::try_from(key)?, tile.clone().into())
                    .with_context(|| format!("Failed to update key {key}"))?;
            }
        }
        deck.flush()
            .context("Failed to send clock images over USB")?;
        if once {
            println!("Clock written at {}.", now.format("%H:%M:%S"));
            return Ok(());
        }
        previous = tiles;
        colour.handle_input(
            deck.read_input(None)
                .context("Failed to read Stream Deck buttons")?,
        );
        thread::sleep(Duration::from_millis(100));
    }
    deck.clear_all_button_images()
        .context("Failed to clear the clock")?;
    deck.flush()
        .context("Failed to send cleared keys over USB")?;
    Ok(())
}

fn render_clock(time: NaiveTime, colour: Rgb<u8>) -> RgbImage {
    let mut canvas = RgbImage::from_pixel(KEY_SIZE * COLUMNS, KEY_SIZE * ROWS, BACKGROUND);
    let digits = [
        (0, time.hour() / 10),
        (1, time.hour() % 10),
        (3, time.minute() / 10),
        (4, time.minute() % 10),
    ];

    // Bits run clockwise from the top segment, with the middle segment last.
    const DIGITS: [u8; 10] = [0x3f, 0x06, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 0x07, 0x7f, 0x6f];
    const SEGMENTS: [(u32, u32, u32, u32); 7] = [
        (8, 8, 64, 18),
        (54, 18, 64, 103),
        (54, 113, 64, 198),
        (8, 198, 64, 208),
        (8, 113, 18, 198),
        (8, 18, 18, 103),
        (8, 103, 64, 113),
    ];
    for (column, digit) in digits {
        for (bit, &(left, top, right, bottom)) in SEGMENTS.iter().enumerate() {
            if DIGITS[digit as usize] & (1 << bit) != 0 {
                for y in top..bottom {
                    for x in left..right {
                        canvas.put_pixel(column * KEY_SIZE + x, y, colour);
                    }
                }
            }
        }
    }
    if time.second().is_multiple_of(2) {
        for top in [86, 120] {
            for y in top..top + 10 {
                for x in 31..41 {
                    canvas.put_pixel(2 * KEY_SIZE + x, y, colour);
                }
            }
        }
    }
    canvas
}

fn key_images(canvas: &RgbImage) -> Vec<RgbImage> {
    (0..ROWS)
        .flat_map(|row| {
            (0..COLUMNS).map(move |column| {
                imageops::crop_imm(
                    canvas,
                    column * KEY_SIZE,
                    row * KEY_SIZE,
                    KEY_SIZE,
                    KEY_SIZE,
                )
                .to_image()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_renders_leading_zero_and_day_boundaries() {
        // Sample top, upper-right, lower-right, bottom, lower-left, upper-left, middle.
        let samples = [
            (30, 12),
            (60, 40),
            (60, 150),
            (30, 202),
            (12, 150),
            (12, 40),
            (30, 108),
        ];
        for (hour, minute, expected) in [(0, 0, [0, 0, 0, 0]), (23, 59, [2, 3, 5, 9])] {
            let frame = render_clock(NaiveTime::from_hms_opt(hour, minute, 0).unwrap(), INK);
            for (column, digit) in [0, 1, 3, 4].into_iter().zip(expected) {
                let lit: Vec<_> = samples
                    .iter()
                    .map(|&(x, y)| *frame.get_pixel(column * KEY_SIZE + x, y) == INK)
                    .collect();
                let expected_segments = match digit {
                    0 => [true, true, true, true, true, true, false],
                    2 => [true, true, false, true, true, false, true],
                    3 => [true, true, true, true, false, false, true],
                    5 => [true, false, true, true, false, true, true],
                    9 => [true, true, true, true, false, true, true],
                    _ => unreachable!(),
                };
                assert_eq!(lit, expected_segments, "digit {digit}");
            }
        }
    }

    #[test]
    fn blinking_only_changes_the_center_key() {
        let even = key_images(&render_clock(
            NaiveTime::from_hms_opt(12, 34, 0).unwrap(),
            INK,
        ));
        let odd = key_images(&render_clock(
            NaiveTime::from_hms_opt(12, 34, 1).unwrap(),
            INK,
        ));
        let changed: Vec<_> = (0..even.len())
            .filter(|&key| even[key] != odd[key])
            .collect();
        assert_eq!(changed, [7]);
        assert!(odd[7].pixels().all(|pixel| *pixel == BACKGROUND));
    }

    #[test]
    fn tiles_preserve_every_pixel_in_row_major_order() {
        let frame = render_clock(NaiveTime::from_hms_opt(18, 42, 0).unwrap(), INK);
        let tiles = key_images(&frame);
        assert_eq!(tiles.len(), 15);
        for (index, tile) in tiles.iter().enumerate() {
            assert_eq!(tile.dimensions(), (72, 72));
            let column = index as u32 % COLUMNS;
            let row = index as u32 / COLUMNS;
            for (x, y, pixel) in tile.enumerate_pixels() {
                assert_eq!(
                    pixel,
                    frame.get_pixel(column * KEY_SIZE + x, row * KEY_SIZE + y)
                );
            }
        }
    }

    fn buttons(top_left: bool, top_right: bool) -> StreamDeckInput {
        let mut buttons = vec![false; 15];
        buttons[0] = top_left;
        buttons[4] = top_right;
        StreamDeckInput::ButtonStateChange(buttons)
    }

    #[test]
    fn colours_cycle_once_per_press_and_wrap() {
        let mut colour = ColourCycle::default();
        colour.handle_input(buttons(false, true));
        assert_eq!(colour.index, 0);

        for press in 1..=COLOURS.len() {
            colour.handle_input(buttons(true, false));
            assert_eq!(colour.index, press % COLOURS.len());
            colour.handle_input(StreamDeckInput::NoData);
            colour.handle_input(buttons(true, true));
            assert_eq!(colour.index, press % COLOURS.len());
            colour.handle_input(buttons(false, true));
            assert_eq!(colour.index, press % COLOURS.len());
        }
    }

    #[test]
    fn selected_colour_applies_to_digits_and_colon_without_changing_shape() {
        let time = NaiveTime::from_hms_opt(12, 34, 0).unwrap();
        let original = render_clock(time, INK);
        assert_eq!(*original.get_pixel(2 * KEY_SIZE + 31, 86), INK);
        for colour in COLOURS {
            let frame = render_clock(time, colour);
            for (before, after) in original.pixels().zip(frame.pixels()) {
                assert_eq!(*after, if *before == INK { colour } else { BACKGROUND });
            }
        }
    }
}
