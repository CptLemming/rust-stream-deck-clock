use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{thread, time::Duration};

use ab_glyph::{Font, FontRef, ScaleFont, point};
use anyhow::{Context, Result, bail};
use chrono::{Local, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use elgato_streamdeck::{
    StreamDeck, StreamDeckInput, images::convert_image_with_format, info::Kind, list_devices,
    new_hidapi,
};
use image::{Rgb, RgbImage, imageops};

mod audio;
mod media;

use audio::AudioControls;
use media::MediaControls;

const KEY_SIZE: u32 = 72;
const COLUMNS: u32 = 5;
const ROWS: u32 = 3;
const TOUCH_WIDTH: u32 = 800;
const TOUCH_HEIGHT: u32 = 100;
const TOUCH_PADDING: u32 = 10;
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
    fn handle_input(&mut self, kind: Kind, input: StreamDeckInput) {
        match (kind, input) {
            (Kind::Mk2, StreamDeckInput::ButtonStateChange(buttons)) => {
                let pressed = buttons[0];
                if pressed && !self.top_left_down {
                    self.advance();
                }
                self.top_left_down = pressed;
            }
            (Kind::Plus, StreamDeckInput::TouchScreenPress(..)) => self.advance(),
            _ => {}
        }
    }

    fn advance(&mut self) {
        self.index = (self.index + 1) % COLOURS.len();
    }
}

fn main() -> Result<()> {
    let mut once = false;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--once" => once = true,
            "--help" | "-h" => {
                println!(
                    "Stream Deck clock (MK.2 and +)\n\n\
                     Usage: stream-deck-clock [--once]\n\n\
                     Displays local 24-hour time on MK.2 keys or the + touch strip.\n\
                     The + also displays the local date.\n\
                     Its first three keys control previous track, play/pause, and next track.\n\
                     Key 4 shows output volume and toggles mute; rotary 4 adjusts volume.\n\
                     Cycle colours with the MK.2 top-left key or a tap on the + touch strip.\n\
                     --once  Write one frame and exit, leaving it displayed.\n\
                     Ctrl+C clears the clock display and exits."
                );
                return Ok(());
            }
            _ => bail!("Unknown argument: {argument}. Use --help for usage."),
        }
    }

    let hid = new_hidapi().context("Failed to initialize USB HID access")?;
    let devices: Vec<_> = list_devices(&hid)
        .into_iter()
        .filter(|(kind, _)| matches!(kind, Kind::Mk2 | Kind::Plus))
        .collect();
    let (kind, serial) = match devices.as_slice() {
        [device] => device,
        [] => bail!("No supported Stream Deck found (MK.2 or +). Check its USB connection."),
        _ => bail!("Multiple supported Stream Deck devices found; connect only the one to use."),
    };
    let deck = StreamDeck::connect(&hid, *kind, serial).context(
        "Cannot open the Stream Deck. Close other Stream Deck apps and check USB permissions \
         (see README.md)",
    )?;
    let running = Arc::new(AtomicBool::new(true));
    let signal_running = Arc::clone(&running);
    ctrlc::set_handler(move || signal_running.store(false, Ordering::Relaxed))
        .context("Failed to install Ctrl+C handler")?;

    println!("Connected to Stream Deck {kind:?}. Displaying local time; Ctrl+C to stop.");
    let touchscreen = *kind == Kind::Plus;
    let mut media = if touchscreen {
        Some(MediaControls::new()?)
    } else {
        None
    };
    let mut audio = touchscreen.then(AudioControls::new).transpose()?;
    if once && let Some(audio) = &mut audio {
        audio.wait_for_initial_state();
    }
    let font = FontRef::try_from_slice(include_bytes!("../assets/FiraSans-Regular.ttf"))
        .context("Failed to load the bundled Fira Sans font")?;
    let mut previous = Vec::new();
    let mut previous_media = Vec::new();
    let mut previous_audio = None;
    let mut colour = ColourCycle::default();
    while running.load(Ordering::Relaxed) {
        let now = Local::now();
        let tiles = if touchscreen {
            vec![render_touchscreen(
                &font,
                now.naive_local(),
                COLOURS[colour.index],
            )]
        } else {
            key_images(&render_clock(now.time(), COLOURS[colour.index]))
        };
        for (key, tile) in tiles.iter().enumerate() {
            if previous.get(key) != Some(tile) {
                if touchscreen {
                    write_touchscreen(&deck, tile)?;
                } else {
                    deck.set_button_image(u8::try_from(key)?, tile.clone().into())
                        .with_context(|| format!("Failed to update key {key}"))?;
                }
            }
        }
        if let Some(media) = &mut media {
            media.update();
            let icons = media.images();
            for (key, icon) in icons.iter().enumerate() {
                if previous_media.get(key) != Some(icon) {
                    deck.set_button_image(u8::try_from(key)?, icon.clone().into())
                        .with_context(|| format!("Failed to update media key {key}"))?;
                }
            }
            previous_media = icons;
        }
        if let Some(audio) = &mut audio {
            audio.update();
            let image = audio.image(&font);
            if previous_audio.as_ref() != Some(&image) {
                deck.set_button_image(3, image.clone().into())
                    .context("Failed to update volume key")?;
            }
            previous_audio = Some(image);
        }
        deck.flush()
            .context("Failed to send clock images over USB")?;
        if once {
            println!("Clock written at {}.", now.format("%H:%M:%S"));
            return Ok(());
        }
        previous = tiles;
        let input = deck
            .read_input(None)
            .context("Failed to read Stream Deck input")?;
        if let Some(media) = &mut media {
            media.handle_input(&input);
        }
        if let Some(audio) = &mut audio {
            audio.handle_input(&input);
        }
        colour.handle_input(*kind, input);
        thread::sleep(Duration::from_millis(100));
    }
    if touchscreen {
        for key in 0..4 {
            deck.clear_button_image(key)
                .with_context(|| format!("Failed to clear media key {key}"))?;
        }
        write_touchscreen(
            &deck,
            &RgbImage::from_pixel(TOUCH_WIDTH, TOUCH_HEIGHT, BACKGROUND),
        )?;
    } else {
        deck.clear_all_button_images()
            .context("Failed to clear the clock")?;
    }
    deck.flush()
        .context("Failed to send cleared display over USB")?;
    Ok(())
}

fn write_touchscreen(deck: &StreamDeck, image: &RgbImage) -> Result<()> {
    let format = deck
        .kind()
        .lcd_image_format()
        .context("Connected Stream Deck has no LCD image format")?;
    let data = convert_image_with_format(format, image.clone().into())
        .context("Failed to encode the touchscreen image")?;
    deck.write_lcd_fill(&data)
        .context("Failed to send the touchscreen image over USB")
}

fn render_touchscreen(font: &FontRef<'_>, timestamp: NaiveDateTime, colour: Rgb<u8>) -> RgbImage {
    let mut canvas = RgbImage::from_pixel(TOUCH_WIDTH, TOUCH_HEIGHT, BACKGROUND);
    let clock_height = TOUCH_HEIGHT - 2 * TOUCH_PADDING;
    let clock = render_text(
        font,
        &timestamp.format("%H:%M").to_string(),
        clock_height * 3,
        clock_height,
        colour,
        !timestamp.second().is_multiple_of(2),
    );
    let date = render_date(font, timestamp.date(), colour);
    let gap = 40;
    let left = (TOUCH_WIDTH - clock.width() - gap - date.width()) / 2;
    imageops::replace(
        &mut canvas,
        &clock,
        i64::from(left),
        i64::from(TOUCH_PADDING),
    );
    imageops::replace(
        &mut canvas,
        &date,
        i64::from(left + clock.width() + gap),
        i64::from((TOUCH_HEIGHT - date.height()) / 2),
    );
    canvas
}

fn render_date(font: &FontRef<'_>, date: NaiveDate, colour: Rgb<u8>) -> RgbImage {
    render_text(
        font,
        &date.format("%a %d %b %Y").to_string(),
        360,
        40,
        colour,
        false,
    )
}

fn render_text(
    font: &FontRef<'_>,
    text: &str,
    width: u32,
    height: u32,
    colour: Rgb<u8>,
    hide_colon: bool,
) -> RgbImage {
    let scaled = font.as_scaled(height as f32);
    let text_width: f32 = text
        .chars()
        .map(|c| scaled.h_advance(scaled.glyph_id(c)))
        .sum();
    let scaled = font.as_scaled(height as f32 * (width as f32 / text_width).min(1.0));
    let text_width: f32 = text
        .chars()
        .map(|c| scaled.h_advance(scaled.glyph_id(c)))
        .sum();
    let mut cursor = (width as f32 - text_width) / 2.0;
    let baseline = (height as f32 - scaled.height()) / 2.0 + scaled.ascent();
    let mut image = RgbImage::from_pixel(width, height, BACKGROUND);
    for character in text.chars() {
        let mut glyph = scaled.scaled_glyph(character);
        glyph.position = point(cursor, baseline);
        cursor += scaled.h_advance(glyph.id);
        // Keep the colon's advance even while it is hidden so the digits do not move.
        if hide_colon && character == ':' {
            continue;
        }
        if let Some(outlined) = scaled.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|x, y, coverage| {
                let x = bounds.min.x as i32 + x as i32;
                let y = bounds.min.y as i32 + y as i32;
                if x >= 0 && y >= 0 && x < width as i32 && y < height as i32 {
                    image.put_pixel(
                        x as u32,
                        y as u32,
                        Rgb(colour
                            .0
                            .map(|channel| (f32::from(channel) * coverage).round() as u8)),
                    );
                }
            });
        }
    }
    image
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

    fn font() -> FontRef<'static> {
        FontRef::try_from_slice(include_bytes!("../assets/FiraSans-Regular.ttf")).unwrap()
    }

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
        colour.handle_input(Kind::Mk2, buttons(false, true));
        assert_eq!(colour.index, 0);

        for press in 1..=COLOURS.len() {
            colour.handle_input(Kind::Mk2, buttons(true, false));
            assert_eq!(colour.index, press % COLOURS.len());
            colour.handle_input(Kind::Mk2, StreamDeckInput::NoData);
            colour.handle_input(Kind::Mk2, buttons(true, true));
            assert_eq!(colour.index, press % COLOURS.len());
            colour.handle_input(Kind::Mk2, buttons(false, true));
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

    #[test]
    fn touchscreen_taps_cycle_colours_but_other_controls_do_not() {
        let mut colour = ColourCycle::default();
        for tap in 1..=COLOURS.len() {
            colour.handle_input(Kind::Plus, StreamDeckInput::TouchScreenPress(400, 50));
            assert_eq!(colour.index, tap % COLOURS.len());
            for input in [
                StreamDeckInput::NoData,
                buttons(true, false),
                buttons(false, false),
                StreamDeckInput::TouchScreenLongPress(400, 50),
                StreamDeckInput::TouchScreenSwipe((0, 50), (799, 50)),
                StreamDeckInput::EncoderTwist(vec![1, 0, 0, 0]),
            ] {
                colour.handle_input(Kind::Plus, input);
                assert_eq!(colour.index, tap % COLOURS.len());
            }
        }
        colour.handle_input(Kind::Mk2, StreamDeckInput::TouchScreenPress(400, 50));
        assert_eq!(colour.index, 0);
    }

    #[test]
    fn touchscreen_timestamp_has_padding_and_preserves_colour_and_blinking() {
        let font = font();
        let colour = COLOURS[1];
        let date = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
        let even = render_touchscreen(&font, date.and_hms_opt(12, 34, 0).unwrap(), colour);
        let odd = render_touchscreen(&font, date.and_hms_opt(12, 34, 1).unwrap(), colour);
        assert_eq!(even.dimensions(), (800, 100));
        let mut clock_lit = false;
        let mut date_lit = false;
        let mut clock_smoothed = false;
        let mut date_smoothed = false;
        let mut changed = 0;
        let mut blink_left = TOUCH_WIDTH;
        let mut blink_right = 0;
        for (x, y, pixel) in even.enumerate_pixels() {
            for channel in 0..3 {
                assert!(pixel[channel] <= colour[channel]);
            }
            if !(10..90).contains(&y) {
                assert_eq!(*pixel, BACKGROUND, "need 10px top and bottom padding");
            }
            if *pixel != BACKGROUND {
                assert!((80..720).contains(&x), "timestamp must be centered");
                if x < 320 {
                    clock_lit = true;
                    clock_smoothed |= *pixel != colour;
                } else {
                    assert!((360..720).contains(&x));
                    date_lit = true;
                    date_smoothed |= *pixel != colour;
                }
            }
            if pixel != odd.get_pixel(x, y) {
                assert!((80..320).contains(&x), "date must not blink");
                assert_eq!(*odd.get_pixel(x, y), BACKGROUND);
                blink_left = blink_left.min(x);
                blink_right = blink_right.max(x);
                changed += 1;
            }
        }
        assert!(clock_lit && date_lit);
        assert!(
            clock_smoothed && date_smoothed,
            "both fonts must be anti-aliased"
        );
        assert!(changed > 0);
        assert!(blink_right - blink_left < 30, "only the colon should blink");
    }

    #[test]
    fn touchscreen_date_updates_weekday_day_month_and_year() {
        let font = font();
        let before = NaiveDate::from_ymd_opt(2026, 12, 31)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let after = NaiveDate::from_ymd_opt(2027, 1, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        assert_eq!(
            render_date(&font, before.date(), INK),
            render_text(&font, "Thu 31 Dec 2026", 360, 40, INK, false),
        );
        assert_eq!(
            render_date(&font, after.date(), INK),
            render_text(&font, "Fri 01 Jan 2027", 360, 40, INK, false),
        );
        let before = render_touchscreen(&font, before, INK);
        let after = render_touchscreen(&font, after, INK);
        assert_eq!(
            imageops::crop_imm(&before, 80, 10, 240, 80).to_image(),
            imageops::crop_imm(&after, 80, 10, 240, 80).to_image(),
            "date changes must not affect clock digits",
        );
        assert_ne!(
            imageops::crop_imm(&before, 360, 30, 360, 40).to_image(),
            imageops::crop_imm(&after, 360, 30, 360, 40).to_image(),
            "date must reflect the new day",
        );
    }
}
