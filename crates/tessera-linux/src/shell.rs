//! Opening files and links, running programs and apps, telling the user
//! something.

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::Context as _;

use crate::apps::{self, DesktopEntry, ExecContext, keyfile};

/// Prefix of the Windows shell's app folder (see [`open`]).
const APPS_FOLDER: &str = "shell:AppsFolder\\";

/// Opens a file or folder with its default program.
pub fn open_path(path: &Path) -> anyhow::Result<()> {
    spawn(Command::new("xdg-open").arg(path))
}

/// Opens a file, folder or link (`https://…`) with its default program.
/// An app's [`launch_target`](crate::apps::App::launch_target)
/// (`desktop:<id>`) and the path of a `.desktop` file start that app, as a
/// shortcut does on Windows.
///
/// `shell:AppsFolder\<app>`, which the daemon uses on Windows to open the
/// media player by its app id, starts the app with that desktop entry name
/// here (the media module gives MPRIS's `DesktopEntry`, e.g. `firefox`).
pub fn open(target: &str) -> anyhow::Result<()> {
    if let Some(id) = target.strip_prefix(apps::LAUNCH_SCHEME) {
        let file = apps::entry_file(id).with_context(|| format!("there is no app {id}"))?;
        return launch(&file);
    }
    if let Some(name) = target.strip_prefix(APPS_FOLDER) {
        let file = apps::entry_file(name)
            .or_else(|| apps::entry_file(&format!("{name}.desktop")))
            .with_context(|| format!("there is no app {name}"))?;
        return launch(&file);
    }
    let path = Path::new(target);
    if path.extension().is_some_and(|e| e == "desktop") && path.is_file() {
        return launch(path);
    }
    spawn(Command::new("xdg-open").arg(target))
}

/// Starts the app of the desktop entry in `file`: its `Exec` line (see
/// [`apps::command_line`]), in a terminal if it has `Terminal=true`, in its
/// `Path` if it names one.
pub(crate) fn launch(file: &Path) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(file)
        .with_context(|| format!("{} is not readable", file.display()))?;
    let entry = DesktopEntry::parse(&text, &keyfile::current_locales())
        .with_context(|| format!("{} is no app", file.display()))?;
    let exec = entry
        .exec
        .as_deref()
        .with_context(|| format!("{} has no command line", file.display()))?;
    let context = ExecContext {
        icon: entry.icon.as_deref(),
        name: &entry.name,
        file: file.to_str(),
    };
    let mut argv = apps::command_line(exec, &context)?;
    if entry.terminal {
        let variable = std::env::var("TERMINAL").ok();
        let mut terminal = apps::terminal(variable.as_deref(), |program| {
            apps::find_program(program).is_some()
        })
        .context("no terminal found to run it in (set $TERMINAL)")?;
        terminal.append(&mut argv);
        argv = terminal;
    }
    let (program, arguments) = argv.split_first().context("nothing to run")?;
    let mut command = Command::new(program);
    command.args(arguments);
    if let Some(dir) = entry.path.as_deref().filter(|d| Path::new(d).is_dir()) {
        command.current_dir(dir);
    }
    tracing::debug!(?argv, "Starting {}", file.display());
    spawn(&mut command).with_context(|| format!("{program} could not be started"))
}

/// System monitors with a window of their own, in the order they are looked
/// for: the desktops' own first, then those that run anywhere.
const TASK_MANAGERS: [&str; 9] = [
    "gnome-system-monitor",
    "plasma-systemmonitor",
    "ksysguard",
    "xfce4-taskmanager",
    "mate-system-monitor",
    "lxtask",
    "missioncenter",
    "io.missioncenter.MissionCenter",
    "observatory",
];
/// Shown in a terminal when none of [`TASK_MANAGERS`] is installed.
const TERMINAL_MONITORS: [&str; 3] = ["btop", "htop", "top"];

/// Opens a program that shows what runs, like the Task Manager on Windows
/// (Ctrl+Shift+Escape): the first system monitor installed, else `btop`,
/// `htop` or `top` in a terminal.
pub fn open_task_manager() -> anyhow::Result<()> {
    if let Some(program) = TASK_MANAGERS.iter().find_map(|p| apps::find_program(p)) {
        return spawn(&mut Command::new(program));
    }
    let monitor = TERMINAL_MONITORS
        .iter()
        .find_map(|p| apps::find_program(p))
        .context("no system monitor installed (e.g. gnome-system-monitor or htop)")?;
    let variable = std::env::var("TERMINAL").ok();
    let mut argv = apps::terminal(variable.as_deref(), |program| {
        apps::find_program(program).is_some()
    })
    .context("no terminal found to run it in (set $TERMINAL)")?;
    argv.push(monitor.to_string_lossy().into_owned());
    let (program, arguments) = argv.split_first().context("nothing to run")?;
    spawn(Command::new(program).args(arguments))
}

/// Runs a program with parameters as one command line for the shell, like
/// `ShellExecute` with its parameter string.
pub fn run(program: &str, parameters: &str) -> anyhow::Result<()> {
    let line = if parameters.is_empty() {
        program.to_owned()
    } else {
        format!("{program} {parameters}")
    };
    spawn(Command::new("sh").arg("-c").arg(line))
}

/// Starts a program detached from Tessera: no inherited input or output,
/// and in a process group of its own, so that a signal to Tessera's group
/// (Ctrl+C in the terminal it was started from) does not end it too.
/// Without the request to start the autostart entries, which is for this
/// Tessera only (a Tessera started from a terminal it opened must not
/// start them again).
fn spawn(command: &mut Command) -> anyhow::Result<()> {
    let mut child = command
        .env_remove(crate::xdg_autostart::VARIABLE)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    // Waited for, so that it does not stay a zombie once it ends. A thread
    // that sleeps in `wait` costs next to nothing.
    let waiting = std::thread::Builder::new()
        .name("child".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let _ = child.wait();
        });
    if let Err(e) = waiting {
        tracing::debug!("Not waiting for a started program: {e}");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub enum MessageKind {
    Info,
    Warning,
    Error,
}

/// Tells the user something: in the log and as a desktop notification
/// (`notify-send`). Does not wait for an answer.
pub fn message_box(title: &str, text: &str, kind: MessageKind) {
    match kind {
        MessageKind::Info => tracing::info!("{title}: {text}"),
        MessageKind::Warning => tracing::warn!("{title}: {text}"),
        MessageKind::Error => tracing::error!("{title}: {text}"),
    }
    let urgency = match kind {
        MessageKind::Info => "low",
        MessageKind::Warning => "normal",
        MessageKind::Error => "critical",
    };
    let _ = spawn(
        Command::new("notify-send")
            .args(["--app-name=Tessera", "--urgency", urgency])
            .arg(title)
            .arg(text),
    );
}

/// Like [`message_box`], which does not block on Linux either.
pub fn message_box_async(title: &str, text: &str, kind: MessageKind) {
    message_box(title, text, kind);
}
