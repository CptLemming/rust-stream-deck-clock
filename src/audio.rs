use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender, TryRecvError},
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ab_glyph::FontRef;
use anyhow::{Context, Result};
use elgato_streamdeck::StreamDeckInput;
use image::{Rgb, RgbImage, imageops};

use crate::{BACKGROUND, render_text};

mod pulse;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AudioState {
    percent: u32,
    muted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AudioCommand {
    ToggleMute,
    AdjustVolume(i8),
}

#[derive(Default)]
struct AudioInput {
    button_down: bool,
}

impl AudioInput {
    fn handle_input(&mut self, input: &StreamDeckInput) -> Option<AudioCommand> {
        match input {
            StreamDeckInput::ButtonStateChange(buttons) => {
                let &pressed = buttons.get(3)?;
                let command = (pressed && !self.button_down).then_some(AudioCommand::ToggleMute);
                self.button_down = pressed;
                command
            }
            StreamDeckInput::EncoderTwist(ticks) => ticks
                .get(3)
                .copied()
                .filter(|&ticks| ticks != 0)
                .map(AudioCommand::AdjustVolume),
            _ => None,
        }
    }
}

pub struct AudioControls {
    state: Option<AudioState>,
    input: AudioInput,
    problem: Option<String>,
    commands: Sender<AudioCommand>,
    updates: Receiver<Result<AudioState, String>>,
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl AudioControls {
    pub fn new() -> Result<Self> {
        let (commands, requests) = mpsc::channel();
        let (updates, replies) = mpsc::channel();
        let running = Arc::new(AtomicBool::new(true));
        let worker_running = Arc::clone(&running);
        let worker = thread::Builder::new()
            .name("host-audio".into())
            .spawn(move || pulse::run(requests, updates, worker_running))
            .context("Failed to start native audio worker")?;
        Ok(Self {
            state: None,
            input: AudioInput::default(),
            problem: None,
            commands,
            updates: replies,
            running,
            worker: Some(worker),
        })
    }

    pub fn wait_for_initial_state(&mut self) {
        let update = self
            .updates
            .recv_timeout(Duration::from_secs(3))
            .unwrap_or_else(|error| {
                Err(format!("Waiting for initial audio state failed: {error}"))
            });
        self.apply_update(update);
    }

    pub fn update(&mut self) {
        loop {
            match self.updates.try_recv() {
                Ok(update) => self.apply_update(update),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.apply_update(Err("Native audio worker disconnected".into()));
                    break;
                }
            }
        }
    }

    fn apply_update(&mut self, update: Result<AudioState, String>) {
        match update {
            Ok(state) => {
                self.state = Some(state);
                self.problem = None;
            }
            Err(error) => {
                self.state = None;
                let problem = format!("Native host audio unavailable: {error}");
                if self.problem.as_ref() != Some(&problem) {
                    eprintln!("Audio controls: {problem}");
                }
                self.problem = Some(problem);
            }
        }
    }

    pub fn handle_input(&mut self, input: &StreamDeckInput) {
        if let Some(command) = self.input.handle_input(input)
            && let Err(error) = self.commands.send(command)
        {
            eprintln!("Audio controls: Failed to send {command:?}: {error:#}");
        }
    }

    pub fn image(&self, font: &FontRef<'_>) -> RgbImage {
        render_volume(font, self.state)
    }
}

impl Drop for AudioControls {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if self
            .worker
            .take()
            .is_some_and(|worker| worker.join().is_err())
        {
            eprintln!("Audio controls: Native audio worker panicked");
        }
    }
}

fn render_volume(font: &FontRef<'_>, state: Option<AudioState>) -> RgbImage {
    let colour = match state {
        Some(AudioState { muted: true, .. }) => Rgb([255, 170, 80]),
        Some(_) => Rgb([235, 235, 235]),
        None => Rgb([85, 85, 85]),
    };
    let scale = 3;
    let mut icon = RgbImage::from_pixel(120 * scale, 120 * scale, BACKGROUND);
    for (x, y, pixel) in icon.enumerate_pixels_mut() {
        let x = (x as f32 + 0.5) / scale as f32;
        let y = (y as f32 + 0.5) / scale as f32;
        let speaker = ((28.0..42.0).contains(&x) && (30.0..50.0).contains(&y))
            || ((40.0..60.0).contains(&x) && (y - 40.0).abs() <= x - 36.0);
        let indicator = if state.is_some_and(|state| state.muted) {
            (72.0..94.0).contains(&x)
                && ((y - 40.0 - (x - 83.0)).abs() < 2.0 || (y - 40.0 + (x - 83.0)).abs() < 2.0)
        } else {
            let radius = ((x - 60.0).powi(2) + (y - 40.0).powi(2)).sqrt();
            x > 68.0 && ((17.0..20.0).contains(&radius) || (29.0..32.0).contains(&radius))
        };
        if speaker || indicator {
            *pixel = colour;
        }
    }
    let mut image = imageops::resize(&icon, 120, 120, imageops::FilterType::Triangle);
    let label = match state {
        Some(AudioState { muted: true, .. }) => "MUTED",
        Some(_) => "VOLUME",
        None => "NO AUDIO",
    };
    let percent = state.map_or_else(|| "--%".into(), |state| format!("{}%", state.percent));
    imageops::replace(
        &mut image,
        &render_text(font, label, 120, 20, colour, false),
        0,
        62,
    );
    imageops::replace(
        &mut image,
        &render_text(font, &percent, 120, 32, colour, false),
        0,
        82,
    );
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "read-only smoke test requiring a running desktop audio server"]
    fn native_worker_reads_host_state_and_stops_cleanly() {
        let mut audio = AudioControls::new().unwrap();
        audio.wait_for_initial_state();
        assert!(audio.problem.is_none(), "{:?}", audio.problem);
        assert!(audio.state.is_some());
        let started = std::time::Instant::now();
        drop(audio);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "Audio worker must stop promptly"
        );
    }

    fn buttons(pressed: &[usize]) -> StreamDeckInput {
        let mut buttons = vec![false; 8];
        for &key in pressed {
            buttons[key] = true;
        }
        StreamDeckInput::ButtonStateChange(buttons)
    }

    #[test]
    fn only_fourth_button_and_rotary_control_host_audio() {
        let mut input = AudioInput::default();
        assert_eq!(input.handle_input(&buttons(&[0, 1, 2, 4, 5, 6, 7])), None);
        assert_eq!(
            input.handle_input(&buttons(&[3])),
            Some(AudioCommand::ToggleMute)
        );
        assert_eq!(input.handle_input(&StreamDeckInput::NoData), None);
        assert_eq!(input.handle_input(&buttons(&[0, 3])), None);
        assert_eq!(input.handle_input(&buttons(&[])), None);
        assert_eq!(
            input.handle_input(&buttons(&[3])),
            Some(AudioCommand::ToggleMute)
        );
        for ticks in [-128, -3, 1, 127] {
            assert_eq!(
                input.handle_input(&StreamDeckInput::EncoderTwist(vec![0, 0, 0, ticks])),
                Some(AudioCommand::AdjustVolume(ticks)),
            );
        }
        for event in [
            StreamDeckInput::EncoderTwist(vec![1, -1, 2, 0]),
            StreamDeckInput::EncoderStateChange(vec![false, false, false, true]),
            StreamDeckInput::TouchScreenPress(700, 50),
        ] {
            assert_eq!(input.handle_input(&event), None);
        }
    }

    #[test]
    fn volume_key_shows_level_mute_and_unavailable_states() {
        let font =
            FontRef::try_from_slice(include_bytes!("../assets/FiraSans-Regular.ttf")).unwrap();
        let normal = render_volume(
            &font,
            Some(AudioState {
                percent: 42,
                muted: false,
            }),
        );
        let muted = render_volume(
            &font,
            Some(AudioState {
                percent: 42,
                muted: true,
            }),
        );
        let other_level = render_volume(
            &font,
            Some(AudioState {
                percent: 84,
                muted: false,
            }),
        );
        let unavailable = render_volume(&font, None);
        for image in [&normal, &muted, &other_level, &unavailable] {
            assert_eq!(image.dimensions(), (120, 120));
            assert!(image.pixels().any(|pixel| *pixel != BACKGROUND));
        }
        assert_ne!(
            imageops::crop_imm(&normal, 0, 82, 120, 32).to_image(),
            imageops::crop_imm(&other_level, 0, 82, 120, 32).to_image(),
        );
        assert_ne!(
            imageops::crop_imm(&normal, 0, 0, 120, 82).to_image(),
            imageops::crop_imm(&muted, 0, 0, 120, 82).to_image(),
        );
        assert_ne!(unavailable, normal);
        assert_ne!(unavailable, muted);
    }
}
