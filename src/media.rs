use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use elgato_streamdeck::StreamDeckInput;
use image::{Rgb, RgbImage, imageops};
use mpris::{FindingError, PlaybackStatus, Player, PlayerFinder};

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const COMMANDS: [MediaCommand; 3] = [
    MediaCommand::Previous,
    MediaCommand::PlayPause,
    MediaCommand::Next,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaCommand {
    Previous,
    PlayPause,
    Next,
}

impl MediaCommand {
    fn send(self, player: &Player) -> Result<()> {
        match self {
            Self::Previous => player.previous(),
            Self::PlayPause => player.play_pause(),
            Self::Next => player.next(),
        }
        .with_context(|| format!("Failed to send {self:?} to {}", player.identity()))
    }
}

#[derive(Default)]
struct MediaButtons {
    down: [bool; 3],
}

impl MediaButtons {
    fn handle_input(&mut self, input: &StreamDeckInput) -> Vec<MediaCommand> {
        let mut commands = Vec::new();
        if let StreamDeckInput::ButtonStateChange(buttons) = input {
            for (key, &pressed) in buttons.iter().take(3).enumerate() {
                if pressed && !self.down[key] {
                    commands.push(COMMANDS[key]);
                }
                self.down[key] = pressed;
            }
        }
        commands
    }
}

pub struct MediaControls {
    finder: PlayerFinder,
    player: Option<Player>,
    playback: Option<PlaybackStatus>,
    buttons: MediaButtons,
    last_poll: Option<Instant>,
    problem: Option<String>,
}

impl MediaControls {
    pub fn new() -> Result<Self> {
        let mut finder =
            PlayerFinder::new().context("Failed to connect to the session media bus")?;
        finder.set_player_timeout_ms(500);
        Ok(Self {
            finder,
            player: None,
            playback: None,
            buttons: MediaButtons::default(),
            last_poll: None,
            problem: None,
        })
    }

    pub fn update(&mut self) {
        if self
            .last_poll
            .is_some_and(|last| last.elapsed() < POLL_INTERVAL)
        {
            return;
        }
        self.last_poll = Some(Instant::now());
        match self.find_player() {
            Ok(Some((player, playback))) => {
                self.player = Some(player);
                self.playback = Some(playback);
                self.report_problem(None);
            }
            Ok(None) => {
                self.player = None;
                self.playback = None;
                self.report_problem(Some(
                    "No MPRIS player available; media keys disabled".into(),
                ));
            }
            Err(error) => {
                self.player = None;
                self.playback = None;
                self.report_problem(Some(format!("Failed to query media state: {error:#}")));
            }
        }
    }

    fn find_player(&self) -> Result<Option<(Player, PlaybackStatus)>> {
        let player = match self.finder.find_active() {
            Ok(player) => player,
            Err(FindingError::NoPlayerFound) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let playback = player.get_playback_status().with_context(|| {
            format!("Failed to read playback status from {}", player.identity())
        })?;
        Ok(Some((player, playback)))
    }

    fn report_problem(&mut self, problem: Option<String>) {
        if problem != self.problem {
            if let Some(message) = &problem {
                eprintln!("Media controls: {message}");
            }
            self.problem = problem;
        }
    }

    pub fn handle_input(&mut self, input: &StreamDeckInput) {
        for command in self.buttons.handle_input(input) {
            if let Some(player) = &self.player {
                if let Err(error) = command.send(player) {
                    eprintln!("Media controls: {error:#}");
                }
            } else {
                eprintln!("Media controls: Cannot send {command:?}; no player available");
            }
            // Read the real host state after a command rather than guessing that it succeeded.
            self.last_poll = None;
        }
    }

    pub fn images(&self) -> Vec<RgbImage> {
        COMMANDS
            .into_iter()
            .map(|command| render_icon(command, self.playback))
            .collect()
    }
}

fn render_icon(command: MediaCommand, playback: Option<PlaybackStatus>) -> RgbImage {
    let colour = if playback.is_some() {
        Rgb([235, 235, 235])
    } else {
        Rgb([85, 85, 85])
    };
    // Supersample the simple geometric icons for smooth edges on the 120px keys.
    let scale = 3;
    let mut image = RgbImage::new(120 * scale, 120 * scale);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let x = (x as f32 + 0.5) / scale as f32;
        let y = (y as f32 + 0.5) / scale as f32;
        let lit = match command {
            MediaCommand::Previous => {
                ((30.0..38.0).contains(&x) && (32.0..88.0).contains(&y))
                    || ((42.0..88.0).contains(&x) && (y - 60.0).abs() <= (x - 42.0) * 28.0 / 46.0)
            }
            MediaCommand::Next => {
                ((82.0..90.0).contains(&x) && (32.0..88.0).contains(&y))
                    || ((32.0..78.0).contains(&x) && (y - 60.0).abs() <= (78.0 - x) * 28.0 / 46.0)
            }
            MediaCommand::PlayPause if playback == Some(PlaybackStatus::Playing) => {
                ((38.0..52.0).contains(&x) || (68.0..82.0).contains(&x))
                    && (32.0..88.0).contains(&y)
            }
            MediaCommand::PlayPause => {
                (40.0..86.0).contains(&x) && (y - 60.0).abs() <= (86.0 - x) * 28.0 / 46.0
            }
        };
        if lit {
            *pixel = colour;
        }
    }
    imageops::resize(&image, 120, 120, imageops::FilterType::Triangle)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };
    use std::thread::{self, JoinHandle};

    use dbus::{MessageType, arg::Variant, ffidisp::Connection};

    use super::*;

    struct TestBus(Child);

    impl TestBus {
        fn new() -> (Self, String) {
            let child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("MPRIS integration test requires dbus-daemon");
            let mut bus = Self(child);
            let mut address = String::new();
            BufReader::new(bus.0.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            assert!(
                !address.trim().is_empty(),
                "D-Bus did not return an address"
            );
            (bus, address.trim().to_owned())
        }
    }

    impl Drop for TestBus {
        fn drop(&mut self) {
            self.0.kill().unwrap();
            self.0.wait().unwrap();
        }
    }

    #[derive(Default)]
    struct MockState {
        playing: bool,
        commands: Vec<String>,
        fail_status: bool,
        fail_commands: bool,
    }

    struct TestPlayer {
        running: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
        state: Arc<Mutex<MockState>>,
    }

    impl TestPlayer {
        fn new(address: String) -> Self {
            let running = Arc::new(AtomicBool::new(true));
            let state = Arc::new(Mutex::new(MockState::default()));
            let worker_running = Arc::clone(&running);
            let worker_state = Arc::clone(&state);
            let (ready, wait) = mpsc::channel();
            let worker = thread::spawn(move || {
                let connection = Connection::open_private(&address).unwrap();
                connection.register().unwrap();
                connection
                    .register_object_path("/org/mpris/MediaPlayer2")
                    .unwrap();
                connection
                    .register_name("org.mpris.MediaPlayer2.Test", 0)
                    .unwrap();
                ready.send(()).unwrap();
                while worker_running.load(Ordering::Relaxed) {
                    let Some(message) = connection.incoming(10).next() else {
                        continue;
                    };
                    if message.msg_type() != MessageType::MethodCall {
                        continue;
                    }
                    let mut state = worker_state.lock().unwrap();
                    let reply = match message.member().unwrap().as_ref() {
                        "Get" => {
                            let (_, property) = message.read2::<String, String>().unwrap();
                            if property == "PlaybackStatus" && state.fail_status {
                                connection
                                    .send(message.error(
                                        &"org.freedesktop.DBus.Error.Failed".into(),
                                        c"Test playback query failure",
                                    ))
                                    .unwrap();
                                continue;
                            }
                            let value = match property.as_str() {
                                "Identity" => "Test player",
                                "PlaybackStatus" if state.playing => "Playing",
                                "PlaybackStatus" => "Paused",
                                other => panic!("Unexpected property: {other}"),
                            };
                            message.method_return().append1(Variant(value))
                        }
                        "Introspect" => message.method_return().append1("<node/>"),
                        method @ ("Previous" | "PlayPause" | "Next") => {
                            if state.fail_commands {
                                connection
                                    .send(message.error(
                                        &"org.freedesktop.DBus.Error.Failed".into(),
                                        c"Test media command failure",
                                    ))
                                    .unwrap();
                                continue;
                            }
                            state.commands.push(method.to_owned());
                            if method == "PlayPause" {
                                state.playing = !state.playing;
                            }
                            message.method_return()
                        }
                        other => panic!("Unexpected method: {other}"),
                    };
                    connection.send(reply).unwrap();
                }
            });
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            Self {
                running,
                worker: Some(worker),
                state,
            }
        }
    }

    impl Drop for TestPlayer {
        fn drop(&mut self) {
            self.running.store(false, Ordering::Relaxed);
            self.worker.take().unwrap().join().unwrap();
        }
    }

    #[test]
    fn mpris_commands_and_external_state_changes_use_the_same_player() {
        let (_bus, address) = TestBus::new();
        let connection = Connection::open_private(&address).unwrap();
        connection.register().unwrap();
        let mut controls = MediaControls {
            finder: PlayerFinder::for_connection(connection),
            player: None,
            playback: None,
            buttons: MediaButtons::default(),
            last_poll: None,
            problem: None,
        };
        controls.finder.set_player_timeout_ms(500);
        controls.update();
        assert!(controls.playback.is_none());
        assert!(
            controls
                .problem
                .as_deref()
                .unwrap()
                .contains("No MPRIS player")
        );

        let player = TestPlayer::new(address);
        controls.last_poll = None;
        controls.update();
        assert_eq!(controls.playback, Some(PlaybackStatus::Paused));
        assert!(controls.problem.is_none());
        let play_icon = controls.images()[1].clone();
        controls.handle_input(&buttons(&[1]));
        controls.handle_input(&buttons(&[1]));
        controls.handle_input(&StreamDeckInput::NoData);
        assert_eq!(
            controls.playback,
            Some(PlaybackStatus::Paused),
            "do not guess host state"
        );
        controls.update();
        assert_eq!(controls.playback, Some(PlaybackStatus::Playing));
        assert_ne!(controls.images()[1], play_icon);
        controls.handle_input(&buttons(&[]));
        controls.handle_input(&buttons(&[0]));
        controls.handle_input(&buttons(&[]));
        controls.handle_input(&buttons(&[2]));
        assert_eq!(
            player.state.lock().unwrap().commands,
            ["PlayPause", "Previous", "Next"]
        );

        player.state.lock().unwrap().playing = false;
        controls.last_poll = Some(Instant::now() - POLL_INTERVAL);
        controls.update();
        assert_eq!(controls.playback, Some(PlaybackStatus::Paused));
        assert_eq!(controls.images()[1], play_icon);

        player.state.lock().unwrap().fail_commands = true;
        controls.handle_input(&buttons(&[]));
        controls.handle_input(&buttons(&[1]));
        controls.update();
        assert_eq!(controls.playback, Some(PlaybackStatus::Paused));
        assert_eq!(
            controls.images()[1],
            play_icon,
            "failed commands must not change the icon"
        );

        player.state.lock().unwrap().fail_status = true;
        controls.last_poll = None;
        controls.update();
        assert!(controls.playback.is_none());
        assert!(
            controls
                .problem
                .as_deref()
                .unwrap()
                .contains("Test playback query failure")
        );
        player.state.lock().unwrap().fail_status = false;
        controls.last_poll = None;
        controls.update();
        assert_eq!(controls.playback, Some(PlaybackStatus::Paused));
        assert!(
            controls.problem.is_none(),
            "media polling must recover from errors"
        );

        drop(player);
        controls.last_poll = None;
        controls.update();
        assert!(controls.player.is_none());
        assert!(controls.playback.is_none());
        assert_ne!(controls.images()[1], play_icon);
    }

    fn buttons(pressed: &[usize]) -> StreamDeckInput {
        let mut buttons = vec![false; 8];
        for &key in pressed {
            buttons[key] = true;
        }
        StreamDeckInput::ButtonStateChange(buttons)
    }

    #[test]
    fn first_three_keys_send_the_right_commands_once_per_press() {
        let mut input = MediaButtons::default();
        for (key, command) in COMMANDS.into_iter().enumerate() {
            assert_eq!(input.handle_input(&buttons(&[key])), [command]);
            assert!(input.handle_input(&StreamDeckInput::NoData).is_empty());
            assert!(input.handle_input(&buttons(&[key, 7])).is_empty());
            assert!(input.handle_input(&buttons(&[])).is_empty());
            assert_eq!(input.handle_input(&buttons(&[key])), [command]);
            input.handle_input(&buttons(&[]));
        }
        assert!(input.handle_input(&buttons(&[3, 4, 5, 6, 7])).is_empty());
        assert_eq!(input.handle_input(&buttons(&[0, 1, 2])), COMMANDS);
        assert!(
            input
                .handle_input(&StreamDeckInput::TouchScreenPress(10, 10))
                .is_empty()
        );
    }

    #[test]
    fn icons_have_correct_shapes_and_follow_playback_state() {
        let paused = Some(PlaybackStatus::Paused);
        let previous = render_icon(MediaCommand::Previous, paused);
        let next = render_icon(MediaCommand::Next, paused);
        let play = render_icon(MediaCommand::PlayPause, paused);
        let pause = render_icon(MediaCommand::PlayPause, Some(PlaybackStatus::Playing));
        let lit = Rgb([235, 235, 235]);
        let black = Rgb([0, 0, 0]);
        assert_eq!(*previous.get_pixel(34, 36), lit);
        assert_eq!(*previous.get_pixel(48, 60), lit);
        assert_eq!(*previous.get_pixel(48, 38), black);
        assert_eq!(*next.get_pixel(86, 36), lit);
        assert_eq!(*next.get_pixel(72, 60), lit);
        assert_eq!(*next.get_pixel(72, 38), black);
        assert_eq!(*play.get_pixel(60, 60), lit);
        assert_eq!(*pause.get_pixel(60, 60), black);
        assert_eq!(*pause.get_pixel(44, 36), lit);
        assert_eq!(*pause.get_pixel(76, 36), lit);
        assert_eq!(
            play,
            render_icon(MediaCommand::PlayPause, Some(PlaybackStatus::Stopped))
        );
        for icon in [previous, play, pause, next] {
            assert_eq!(icon.dimensions(), (120, 120));
            assert!(icon.pixels().any(|pixel| *pixel != black && *pixel != lit));
            assert!(icon.enumerate_pixels().all(|(x, y, pixel)| {
                (20..100).contains(&x) && (20..100).contains(&y) || *pixel == black
            }));
        }
        let disabled = render_icon(MediaCommand::PlayPause, None);
        assert_eq!(*disabled.get_pixel(60, 60), Rgb([85, 85, 85]));
    }
}
