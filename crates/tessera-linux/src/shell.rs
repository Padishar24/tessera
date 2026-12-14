//! Opening files and links, running programs, telling the user something.

use std::path::Path;
use std::process::{Command, Stdio};

/// Opens a file or folder with its default program.
pub fn open_path(path: &Path) -> anyhow::Result<()> {
    spawn(Command::new("xdg-open").arg(path))
}

/// Opens a file, folder or link (`https://…`) with its default program.
pub fn open(target: &str) -> anyhow::Result<()> {
    spawn(Command::new("xdg-open").arg(target))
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

/// Starts a program detached from Tessera: no inherited output, and it does
/// not end with Tessera.
fn spawn(command: &mut Command) -> anyhow::Result<()> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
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
