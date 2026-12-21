use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{Receiver, RecvTimeoutError, Sender},
};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use libpulse_binding::{
    callbacks::ListResult,
    context::{Context, FlagSet, State, subscribe::InterestMaskSet},
    mainloop::standard::{IterateResult, Mainloop},
    volume::{ChannelVolumes, Volume},
};

use super::{AudioCommand, AudioState};

const TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_secs(5);

struct Sink {
    index: u32,
    volume: ChannelVolumes,
    muted: bool,
}

impl Sink {
    fn state(&self) -> AudioState {
        AudioState {
            percent: (f64::from(self.volume.max().0) * 100.0 / f64::from(Volume::NORMAL.0)).round()
                as u32,
            muted: self.muted,
        }
    }
}

fn adjusted_volume(mut volume: ChannelVolumes, ticks: i8) -> Result<ChannelVolumes> {
    ensure!(
        volume.is_valid() && !volume.get().is_empty(),
        "Invalid output channel volumes"
    );
    let current = f64::from(volume.max().0) / f64::from(Volume::NORMAL.0);
    let target = (current + f64::from(ticks) * 0.02).clamp(0.0, 1.0);
    volume
        .scale(Volume((target * f64::from(Volume::NORMAL.0)).round() as u32))
        .context("Failed to scale output channel volumes")?;
    Ok(volume)
}

struct Client {
    // The context must be destroyed before its mainloop.
    context: Context,
    mainloop: Mainloop,
    dirty: Rc<Cell<bool>>,
    running: Arc<AtomicBool>,
}

impl Client {
    fn connect(running: Arc<AtomicBool>, server: Option<&str>) -> Result<Self> {
        let mainloop = Mainloop::new().context("Failed to create PulseAudio mainloop")?;
        let context = Context::new(&mainloop, "stream-deck-clock")
            .context("Failed to create PulseAudio context")?;
        let mut client = Self {
            context,
            mainloop,
            dirty: Rc::new(Cell::new(true)),
            running,
        };
        client
            .context
            .connect(server, FlagSet::NOAUTOSPAWN, None)
            .context("Failed to connect to the PulseAudio-compatible server")?;
        let deadline = Instant::now() + TIMEOUT;
        while client.context.get_state() != State::Ready {
            client.pump()?;
            ensure!(
                Instant::now() < deadline,
                "Timed out connecting to the audio server"
            );
            thread::sleep(Duration::from_millis(5));
        }
        let dirty = Rc::clone(&client.dirty);
        client
            .context
            .set_subscribe_callback(Some(Box::new(move |_, _, _| dirty.set(true))));
        let reply = Rc::new(RefCell::new(None));
        let result = Rc::clone(&reply);
        let _operation = client.context.subscribe(
            InterestMaskSet::SERVER | InterestMaskSet::SINK,
            move |success| *result.borrow_mut() = Some(success),
        );
        ensure!(
            client.wait(&reply)?,
            "Audio server rejected change subscriptions"
        );
        Ok(client)
    }

    fn pump(&mut self) -> Result<()> {
        ensure!(self.running.load(Ordering::Relaxed), "Audio worker stopped");
        for _ in 0..32 {
            match self.mainloop.iterate(false) {
                IterateResult::Success(0) => break,
                IterateResult::Success(_) => {}
                IterateResult::Err(error) => bail!("PulseAudio mainloop failed: {error}"),
                IterateResult::Quit(_) => bail!("PulseAudio mainloop quit"),
            }
        }
        ensure!(
            !matches!(self.context.get_state(), State::Failed | State::Terminated),
            "Audio connection lost: {}",
            self.context.errno(),
        );
        Ok(())
    }

    fn wait<T>(&mut self, reply: &RefCell<Option<T>>) -> Result<T> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.pump()?;
            if let Some(result) = reply.borrow_mut().take() {
                return Ok(result);
            }
            ensure!(
                Instant::now() < deadline,
                "Timed out waiting for the audio server"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn default_sink(&mut self) -> Result<Sink> {
        let reply = Rc::new(RefCell::new(None));
        let result = Rc::clone(&reply);
        let _operation = self.context.introspect().get_server_info(move |info| {
            *result.borrow_mut() =
                Some(info.default_sink_name.as_ref().map(|name| name.to_string()));
        });
        let name = self
            .wait(&reply)?
            .context("No default audio output available")?;
        let reply = Rc::new(RefCell::new(None));
        let result = Rc::clone(&reply);
        let _operation = self
            .context
            .introspect()
            .get_sink_info_by_name(&name, move |info| match info {
                ListResult::Item(info) => {
                    *result.borrow_mut() = Some(Ok(Sink {
                        index: info.index,
                        volume: info.volume,
                        muted: info.mute,
                    }));
                }
                ListResult::Error => {
                    *result.borrow_mut() = Some(Err("Failed to read the default audio output"));
                }
                ListResult::End if result.borrow().is_none() => {
                    *result.borrow_mut() = Some(Err("Default audio output disappeared"));
                }
                ListResult::End => {}
            });
        let sink = self.wait(&reply)?.map_err(anyhow::Error::msg)?;
        ensure!(
            sink.volume.is_valid() && !sink.volume.get().is_empty(),
            "Invalid output channel volumes"
        );
        Ok(sink)
    }

    fn execute(&mut self, sink: &Sink, command: AudioCommand) -> Result<()> {
        let reply = Rc::new(RefCell::new(None));
        let result = Rc::clone(&reply);
        let callback: Option<Box<dyn FnMut(bool)>> = Some(Box::new(move |success: bool| {
            *result.borrow_mut() = Some(success)
        }));
        let _operation = match command {
            AudioCommand::ToggleMute => {
                self.context
                    .introspect()
                    .set_sink_mute_by_index(sink.index, !sink.muted, callback)
            }
            AudioCommand::AdjustVolume(ticks) => {
                self.context.introspect().set_sink_volume_by_index(
                    sink.index,
                    &adjusted_volume(sink.volume, ticks)?,
                    callback,
                )
            }
        };
        ensure!(self.wait(&reply)?, "Audio server rejected {command:?}");
        Ok(())
    }

    fn run(
        &mut self,
        commands: &Receiver<AudioCommand>,
        updates: &Sender<Result<AudioState, String>>,
    ) -> Result<()> {
        let mut previous = None;
        while self.running.load(Ordering::Relaxed) {
            self.pump()?;
            let command = match commands.try_recv() {
                Ok(command) => Some(command),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(()),
            };
            if self.dirty.replace(false) || command.is_some() {
                let mut sink = self.default_sink()?;
                if let Some(command) = command {
                    self.execute(&sink, command)?;
                    sink = self.default_sink()?;
                }
                let state = sink.state();
                if previous != Some(state) {
                    updates
                        .send(Ok(state))
                        .context("Audio display disconnected")?;
                    previous = Some(state);
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.context.set_subscribe_callback(None);
        self.context.disconnect();
    }
}

pub(super) fn run(
    commands: Receiver<AudioCommand>,
    updates: Sender<Result<AudioState, String>>,
    running: Arc<AtomicBool>,
) {
    while running.load(Ordering::Relaxed) {
        let result = Client::connect(Arc::clone(&running), None)
            .and_then(|mut client| client.run(&commands, &updates));
        if !running.load(Ordering::Relaxed) || result.is_ok() {
            return;
        }
        if let Err(error) = result
            && updates.send(Err(format!("{error:#}"))).is_err()
        {
            return;
        }
        let retry = Instant::now() + RETRY_DELAY;
        while running.load(Ordering::Relaxed) && Instant::now() < retry {
            match commands.recv_timeout(Duration::from_millis(50)) {
                Ok(command) => {
                    if updates
                        .send(Err(format!(
                            "Cannot send {command:?}; audio server unavailable"
                        )))
                        .is_err()
                    {
                        return;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volumes(levels: &[f64]) -> ChannelVolumes {
        let mut volume = ChannelVolumes::default();
        volume.set_len(levels.len() as u8);
        for (channel, level) in volume.get_mut().iter_mut().zip(levels) {
            *channel = Volume((level * f64::from(Volume::NORMAL.0)).round() as u32);
        }
        volume
    }

    #[test]
    fn volume_steps_preserve_balance_and_enforce_bounds() {
        for (start, ticks, expected) in [
            (0.5, 1, 0.52),
            (0.5, -3, 0.44),
            (0.99, 1, 1.0),
            (0.01, -1, 0.0),
            (0.5, -128, 0.0),
            (0.0, 1, 0.02),
            (1.25, 1, 1.0),
        ] {
            let updated = adjusted_volume(volumes(&[start, start]), ticks).unwrap();
            let actual = f64::from(updated.max().0) / f64::from(Volume::NORMAL.0);
            assert!(
                (actual - expected).abs() < 0.0001,
                "{start}, {ticks}: {actual}"
            );
            assert!(
                updated
                    .get()
                    .iter()
                    .all(|channel| *channel <= Volume::NORMAL)
            );
        }
        let balanced = adjusted_volume(volumes(&[0.5, 0.25]), 1).unwrap();
        assert!(
            (f64::from(balanced.get()[0].0) / f64::from(balanced.get()[1].0) - 2.0).abs() < 0.001
        );
        assert!(adjusted_volume(ChannelVolumes::default(), 1).is_err());
    }

    #[test]
    fn snapshots_report_actual_volume_even_above_a_hundred_percent() {
        let sink = Sink {
            index: 0,
            volume: volumes(&[1.25, 0.5]),
            muted: true,
        };
        assert_eq!(
            sink.state(),
            AudioState {
                percent: 125,
                muted: true
            }
        );
    }

    #[test]
    #[ignore = "requires an isolated two-output PipeWire server; see README"]
    fn native_commands_and_subscriptions_follow_host_audio_changes() {
        let runtime = std::env::var("STREAM_DECK_CLOCK_TEST_AUDIO_RUNTIME")
            .expect("Set STREAM_DECK_CLOCK_TEST_AUDIO_RUNTIME to the private pulse-test directory");
        assert!(
            runtime.contains("pulse-test"),
            "Refusing to modify a non-test audio server"
        );
        let server = format!("unix:{runtime}/native");
        let running = Arc::new(AtomicBool::new(true));
        let mut client = Client::connect(Arc::clone(&running), Some(&server)).unwrap();
        let mut external = Client::connect(running, Some(&server)).unwrap();

        let select = |name| {
            assert!(
                std::process::Command::new("pw-metadata")
                    .env("PIPEWIRE_RUNTIME_DIR", &runtime)
                    .args([
                        "-r",
                        "clock-test",
                        "-n",
                        "default",
                        "0",
                        "default.audio.sink",
                        &format!("{{\"name\":\"{name}\"}}"),
                        "Spa:String:JSON"
                    ])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        let changed = |client: &mut Client| {
            let deadline = Instant::now() + TIMEOUT;
            while !client.dirty.get() {
                client.pump().unwrap();
                assert!(
                    Instant::now() < deadline,
                    "Expected an audio change notification"
                );
                thread::sleep(Duration::from_millis(5));
            }
        };
        select("clock-test-one");
        let mut sink = client.default_sink().unwrap();
        let first = sink.index;
        let reply = Rc::new(RefCell::new(None));
        let result = Rc::clone(&reply);
        let _operation = external.context.introspect().set_sink_volume_by_index(
            first,
            &volumes(&[0.5, 0.25]),
            Some(Box::new(move |success| {
                *result.borrow_mut() = Some(success)
            })),
        );
        assert!(external.wait(&reply).unwrap());
        sink = client.default_sink().unwrap();
        assert_eq!(sink.state().percent, 50);
        client.dirty.set(false);
        external
            .execute(&sink, AudioCommand::AdjustVolume(1))
            .unwrap();
        changed(&mut client);
        sink = client.default_sink().unwrap();
        assert_eq!(sink.state().percent, 52);
        assert!(
            (f64::from(sink.volume.get()[0].0) / f64::from(sink.volume.get()[1].0) - 2.0).abs()
                < 0.001
        );
        let muted = sink.muted;
        client.execute(&sink, AudioCommand::ToggleMute).unwrap();
        sink = client.default_sink().unwrap();
        assert_eq!(sink.muted, !muted);
        client.execute(&sink, AudioCommand::ToggleMute).unwrap();
        sink = client.default_sink().unwrap();
        assert_eq!(sink.muted, muted);
        client
            .execute(&sink, AudioCommand::AdjustVolume(127))
            .unwrap();
        sink = client.default_sink().unwrap();
        assert_eq!(sink.state().percent, 100);
        assert!(sink.volume.max() <= Volume::NORMAL);
        client
            .execute(&sink, AudioCommand::AdjustVolume(-128))
            .unwrap();
        sink = client.default_sink().unwrap();
        assert_eq!(sink.state().percent, 0);
        client
            .execute(&sink, AudioCommand::AdjustVolume(1))
            .unwrap();
        assert_eq!(client.default_sink().unwrap().state().percent, 2);

        client.dirty.set(false);
        select("clock-test-two");
        changed(&mut client);
        let second = client.default_sink().unwrap();
        assert_ne!(first, second.index, "Follow default-output changes");
    }
}
