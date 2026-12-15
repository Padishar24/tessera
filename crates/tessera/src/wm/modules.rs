//! The task bar's modules that are read on threads of their own: volume,
//! network, the media playing and the output of commands
//! (`[[taskbar.modules]]`). Their readings come back through a channel and
//! wake the main thread; nothing here waits on it.

use std::io::{BufRead, BufReader, Read};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use platform::msgloop::Waker;
use platform::sensors::{
    Audio, ComThread, Media, MediaCommand, MediaReader, Network, NetworkReader, Volume,
};
use tessera_core::config::{BarPosition, TaskBar, TaskBarModule};
use tessera_core::launcher::split_command;
use tessera_core::scratchpad::expand_env;

/// How often each reading is taken.
const VOLUME_EVERY: Duration = Duration::from_millis(400);
const NETWORK_EVERY: Duration = Duration::from_secs(3);
const MEDIA_EVERY: Duration = Duration::from_secs(1);
/// What of a command's output is read; the first line of it is shown.
const MAX_OUTPUT: u64 = 64 * 1024;
const MAX_CHARS: usize = 200;
/// `CREATE_NO_WINDOW`: console programs get no window.
#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;

pub(super) enum Reading {
    Volume(Option<Volume>),
    Network(Option<Network>),
    Media(Option<Media>),
    /// Index in `[[taskbar.modules]]`; `None`: nothing to show.
    Custom(usize, Option<String>),
}

enum VolumeCommand {
    ToggleMute,
    Change(i32),
}

/// What the volume, microphone and media keys ask for. They work without
/// the task bar's modules: a worker of their own carries them out.
pub(super) enum KeyCommand {
    Volume(i32),
    Mute,
    MicMute,
    Media(MediaCommand),
}

/// What the workers were started for: they are started anew when it
/// changes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Setup {
    volume: bool,
    network: bool,
    media: bool,
    modules: Vec<TaskBarModule>,
}

/// Readings, each with the generation of the workers that took it.
type Channel = (Sender<(u32, Reading)>, Receiver<(u32, Reading)>);

#[derive(Default)]
pub(super) struct Modules {
    waker: Option<Waker>,
    readings: Option<Channel>,
    /// Counts the starts of the workers: readings of workers that were
    /// stopped meanwhile are dropped.
    generation: u32,
    setup: Setup,
    volume_commands: Option<Sender<VolumeCommand>>,
    media_commands: Option<Sender<MediaCommand>>,
    network_stop: Option<Sender<()>>,
    /// One per module: dropping it stops the module's thread.
    custom_stops: Vec<Sender<()>>,
    /// The programs of watched modules, killed when they stop.
    children: Vec<Arc<Mutex<Option<Child>>>>,
    /// The worker of the volume, microphone and media keys, started with
    /// the first of them; it lives as long as the modules.
    key_commands: Option<Sender<KeyCommand>>,
    pub volume: Option<Volume>,
    pub network: Option<Network>,
    pub media: Option<Media>,
    pub custom: Vec<Option<String>>,
}

impl Modules {
    pub fn init(&mut self, waker: Waker) {
        self.waker = Some(waker);
        self.readings = Some(mpsc::channel());
    }

    /// Starts and stops the workers as `taskbar` asks for (`on`: a task bar
    /// is shown). `true` if the readings changed.
    pub fn configure(&mut self, taskbar: &TaskBar, on: bool) -> bool {
        let shown = |at: BarPosition| on && at != BarPosition::Off;
        let setup = Setup {
            volume: shown(taskbar.volume),
            network: shown(taskbar.network),
            media: shown(taskbar.media),
            modules: if on {
                taskbar.modules.clone()
            } else {
                Vec::new()
            },
        };
        if setup == self.setup {
            return false;
        }
        self.stop();
        self.generation = self.generation.wrapping_add(1);
        let (Some(waker), Some((tx, _))) = (self.waker, &self.readings) else {
            return false;
        };
        let tx = Outbox {
            tx: tx.clone(),
            generation: self.generation,
            waker,
        };
        if setup.volume {
            let (commands, rx) = mpsc::channel();
            spawn("volume", watch_volume(rx, tx.clone()));
            self.volume_commands = Some(commands);
        }
        if setup.network {
            let (stop, rx) = mpsc::channel();
            spawn("network", watch_network(rx, tx.clone()));
            self.network_stop = Some(stop);
        }
        if setup.media {
            let (commands, rx) = mpsc::channel();
            spawn("media", watch_media(rx, tx.clone()));
            self.media_commands = Some(commands);
        }
        self.custom = vec![None; setup.modules.len()];
        for (index, module) in setup.modules.iter().enumerate() {
            if module.position == BarPosition::Off || module.command.trim().is_empty() {
                continue;
            }
            let (stop, rx) = mpsc::channel();
            let child = Arc::new(Mutex::new(None));
            let run = run_module(index, module.clone(), rx, Arc::clone(&child), tx.clone());
            spawn("module", run);
            self.custom_stops.push(stop);
            self.children.push(child);
        }
        self.setup = setup;
        true
    }

    /// Stops every worker; their readings are forgotten.
    fn stop(&mut self) {
        self.volume_commands = None;
        self.media_commands = None;
        self.network_stop = None;
        self.custom_stops.clear();
        for child in self.children.drain(..) {
            if let Some(mut child) = child.lock().unwrap_or_else(PoisonError::into_inner).take() {
                // With what it started: a watch module runs under `sh -c`.
                stop(&mut child);
            }
        }
        self.volume = None;
        self.network = None;
        self.media = None;
        self.custom.clear();
        self.setup = Setup::default();
    }

    /// Takes the readings that came. `true` if any changed.
    pub fn poll(&mut self) -> bool {
        let Some((_, rx)) = &self.readings else {
            return false;
        };
        let mut changed = false;
        while let Ok((generation, reading)) = rx.try_recv() {
            if generation != self.generation {
                continue;
            }
            match reading {
                Reading::Volume(v) => changed |= replace(&mut self.volume, v),
                Reading::Network(n) => changed |= replace(&mut self.network, n),
                Reading::Media(m) => changed |= replace(&mut self.media, m),
                Reading::Custom(i, text) => {
                    if let Some(slot) = self.custom.get_mut(i) {
                        changed |= replace(slot, text);
                    }
                }
            }
        }
        changed
    }

    pub fn toggle_mute(&self) {
        if let Some(commands) = &self.volume_commands {
            let _ = commands.send(VolumeCommand::ToggleMute);
        }
    }

    pub fn change_volume(&self, percent: i32) {
        if let Some(commands) = &self.volume_commands {
            let _ = commands.send(VolumeCommand::Change(percent));
        }
    }

    pub fn media(&self, command: MediaCommand) {
        if let Some(commands) = &self.media_commands {
            let _ = commands.send(command);
        }
    }

    /// A volume, microphone or media key. The volume goes through the
    /// volume module if it runs, so that it shows the change at once.
    pub fn key(&mut self, command: KeyCommand) {
        let command = match (command, &self.volume_commands) {
            (KeyCommand::Volume(percent), Some(_)) => return self.change_volume(percent),
            (KeyCommand::Mute, Some(_)) => return self.toggle_mute(),
            (command, _) => command,
        };
        let command = match &self.key_commands {
            Some(commands) => match commands.send(command) {
                Ok(()) => return,
                // The worker ended (no sound server when it started): a new
                // one.
                Err(mpsc::SendError(unsent)) => unsent,
            },
            None => command,
        };
        let (commands, rx) = mpsc::channel();
        let _ = commands.send(command);
        spawn("keys", run_keys(rx));
        self.key_commands = Some(commands);
    }
}

impl Drop for Modules {
    fn drop(&mut self) {
        self.stop();
    }
}

fn replace<T: PartialEq>(slot: &mut T, value: T) -> bool {
    let changed = *slot != value;
    *slot = value;
    changed
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new()
        .name(format!("taskbar-{name}"))
        .spawn(work)
    {
        tracing::warn!("Task bar module {name} not started: {e}");
    }
}

/// Where a worker sends its readings.
#[derive(Clone)]
struct Outbox {
    tx: Sender<(u32, Reading)>,
    generation: u32,
    waker: Waker,
}

impl Outbox {
    /// Sends `reading` if it differs from the last one sent. `false` once
    /// nobody takes readings any more.
    fn send<T: PartialEq + Clone>(
        &self,
        last: &mut Option<Option<T>>,
        reading: Option<T>,
        wrap: impl Fn(Option<T>) -> Reading,
    ) -> bool {
        if last.as_ref() == Some(&reading) {
            return true;
        }
        *last = Some(reading.clone());
        let sent = self.tx.send((self.generation, wrap(reading))).is_ok();
        self.waker.wake();
        sent
    }
}

fn watch_volume(commands: Receiver<VolumeCommand>, tx: Outbox) -> impl FnOnce() + Send {
    move || {
        let _com = ComThread::init();
        let audio = match Audio::new() {
            Ok(audio) => audio,
            Err(e) => {
                tracing::warn!("Volume not readable: {e}");
                return;
            }
        };
        let mut last = None;
        loop {
            if !tx.send(&mut last, audio.read(), Reading::Volume) {
                return;
            }
            match commands.recv_timeout(VOLUME_EVERY) {
                Ok(VolumeCommand::ToggleMute) => audio.toggle_mute(),
                Ok(VolumeCommand::Change(percent)) => audio.change(percent),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// Carries out the volume, microphone and media keys until the modules
/// are dropped. The sound server is reached at the first key for it.
fn run_keys(commands: Receiver<KeyCommand>) -> impl FnOnce() + Send {
    move || {
        let _com = ComThread::init();
        let mut audio: Option<Audio> = None;
        let mut media = MediaReader::new();
        while let Ok(command) = commands.recv() {
            if let KeyCommand::Media(command) = command {
                media.command(command);
                continue;
            }
            if audio.is_none() {
                match Audio::new() {
                    Ok(found) => audio = Some(found),
                    Err(e) => {
                        tracing::warn!("Volume keys: no sound server: {e}");
                        return;
                    }
                }
            }
            let Some(audio) = &audio else {
                continue;
            };
            match command {
                KeyCommand::Volume(percent) => audio.change(percent),
                KeyCommand::Mute => audio.toggle_mute(),
                KeyCommand::MicMute => audio.toggle_mic_mute(),
                KeyCommand::Media(_) => {}
            }
        }
    }
}

fn watch_network(stop: Receiver<()>, tx: Outbox) -> impl FnOnce() + Send {
    move || {
        let _com = ComThread::init();
        let reader = match NetworkReader::new() {
            Ok(reader) => reader,
            Err(e) => {
                tracing::warn!("Network not readable: {e}");
                return;
            }
        };
        let mut last = None;
        loop {
            if !tx.send(&mut last, reader.read(), Reading::Network) {
                return;
            }
            if !matches!(
                stop.recv_timeout(NETWORK_EVERY),
                Err(RecvTimeoutError::Timeout)
            ) {
                return;
            }
        }
    }
}

fn watch_media(commands: Receiver<MediaCommand>, tx: Outbox) -> impl FnOnce() + Send {
    move || {
        let _com = ComThread::init();
        let mut reader = MediaReader::new();
        let mut last = None;
        loop {
            if !tx.send(&mut last, reader.read(), Reading::Media) {
                return;
            }
            match commands.recv_timeout(MEDIA_EVERY) {
                Ok(command) => {
                    reader.command(command);
                    // The player needs a moment before it reports the change.
                    std::thread::sleep(Duration::from_millis(150));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// The program and the rest of `line`, with `%VARIABLES%` expanded, as a
/// process that prints into a pipe and shows no window.
#[cfg(windows)]
fn command_for(line: &str) -> Option<Command> {
    let expanded = expand_env(line, |name| std::env::var(name).ok());
    let (program, parameters) = split_command(&expanded)?;
    let mut command = Command::new(program);
    command
        .raw_arg(parameters)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(NO_WINDOW);
    Some(command)
}

/// `line`, with `%VARIABLES%` expanded, as a command line for `sh` (which
/// expands `$VARIABLES` itself) that prints into a pipe. It runs in a process
/// group of its own, so that [`stop`] also ends what it started.
#[cfg(unix)]
fn command_for(line: &str) -> Option<Command> {
    let expanded = expand_env(line, |name| std::env::var(name).ok());
    split_command(&expanded)?;
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(expanded)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    Some(command)
}

/// Stops a command that took too long.
#[cfg(windows)]
fn stop(child: &mut Child) {
    let _ = child.kill();
}

/// Stops a command that took too long, with everything it started (its
/// process group, see [`command_for`]): `sh -c` runs pipelines and scripts
/// in processes of their own.
#[cfg(unix)]
fn stop(child: &mut Child) {
    let group = format!("-{}", child.id());
    let killed = Command::new("kill")
        .args(["-KILL", "--", &group])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !killed {
        let _ = child.kill();
    }
}

/// The text a module shows of `output`: its first line that is not empty,
/// at most [`MAX_CHARS`] characters.
fn shown_text(output: &str) -> Option<String> {
    let line = output.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().take(MAX_CHARS).collect())
}

fn run_module(
    index: usize,
    module: TaskBarModule,
    stop: Receiver<()>,
    child_slot: Arc<Mutex<Option<Child>>>,
    tx: Outbox,
) -> impl FnOnce() + Send {
    move || {
        let every =
            Duration::from_secs(u64::from(module.interval.max(TaskBarModule::MIN_INTERVAL)));
        let limit = Duration::from_secs(u64::from(
            module
                .interval
                .clamp(TaskBarModule::MIN_INTERVAL, TaskBarModule::MAX_RUN),
        ));
        let mut last = None;
        let report = |last: &mut Option<Option<String>>, text| {
            tx.send(last, text, |t| Reading::Custom(index, t))
        };
        loop {
            let Some(mut command) = command_for(&module.command) else {
                tracing::warn!(command = module.command, "Task bar module: nothing to run");
                return;
            };
            match command.spawn() {
                Err(e) => {
                    tracing::warn!(command = module.command, "Task bar module not started: {e}");
                    report(&mut last, None);
                }
                Ok(mut child) => {
                    let stdout = child.stdout.take().expect("piped");
                    if module.watch {
                        *child_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(child);
                        // Stopped before the program was in its slot: nobody
                        // else kills it.
                        if matches!(stop.try_recv(), Err(mpsc::TryRecvError::Disconnected)) {
                            if let Some(mut child) = child_slot
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .take()
                            {
                                self::stop(&mut child);
                                let _ = child.wait();
                            }
                            return;
                        }
                        // Each line replaces the last, until the program ends
                        // (or is killed when the module stops); an empty line
                        // leaves the module out until the next one.
                        for line in BufReader::new(stdout).lines() {
                            let Ok(line) = line else { break };
                            if !report(&mut last, shown_text(&line)) {
                                break;
                            }
                        }
                        if let Some(mut child) = child_slot
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .take()
                        {
                            self::stop(&mut child);
                            let _ = child.wait();
                        }
                    } else {
                        let text = run_once(child, stdout, limit, &module.command);
                        if !report(&mut last, text) {
                            return;
                        }
                    }
                }
            }
            if !matches!(stop.recv_timeout(every), Err(RecvTimeoutError::Timeout)) {
                return;
            }
        }
    }
}

/// Waits up to `limit` for the program to end and returns what it shows.
fn run_once(
    mut child: Child,
    stdout: std::process::ChildStdout,
    limit: Duration,
    line: &str,
) -> Option<String> {
    let (done, output) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.take(MAX_OUTPUT).read_to_string(&mut text);
        let _ = done.send(text);
    });
    let text = match output.recv_timeout(limit) {
        Ok(text) => Some(text),
        Err(_) => {
            tracing::info!(
                command = line,
                "Task bar module took too long and was stopped"
            );
            stop(&mut child);
            None
        }
    };
    let _ = child.wait();
    shown_text(&text?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_line_with_text_is_shown() {
        assert_eq!(shown_text("\r\n  12 °C  \r\nrest"), Some("12 °C".into()));
        assert_eq!(shown_text("\n \n"), None);
        assert_eq!(shown_text(&"x".repeat(500)).unwrap().len(), MAX_CHARS);
    }

    #[test]
    fn a_command_runs_without_a_window_and_its_output_is_read() {
        let line = if cfg!(windows) {
            "cmd /c echo hello %USERNAME%"
        } else {
            "echo hello %HOME%"
        };
        let mut command = command_for(line).unwrap();
        let mut child = command.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let text = run_once(child, stdout, Duration::from_secs(10), "test").unwrap();
        assert!(text.starts_with("hello "), "{text}");
        assert!(!text.contains('%'), "{text}");
    }

    #[test]
    fn a_command_that_takes_too_long_is_stopped() {
        let line = if cfg!(windows) {
            "ping -n 30 127.0.0.1"
        } else {
            "sleep 30; echo late"
        };
        let mut command = command_for(line).unwrap();
        let mut child = command.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let started = std::time::Instant::now();
        assert_eq!(
            run_once(child, stdout, Duration::from_millis(500), "test"),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
