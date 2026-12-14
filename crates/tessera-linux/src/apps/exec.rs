//! The `Exec` line of a desktop entry, turned into the program and its
//! arguments, as the Desktop Entry spec defines it; and the terminal that
//! runs entries with `Terminal=true`.
//!
//! No shell is involved: the spec's quoting is its own (double quotes, with
//! `\"`, `` \` ``, `\$` and `\\` inside them), and the field codes (`%u`,
//! `%F`, …) stand for files or links the launcher never passes, so they are
//! dropped.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// What the field codes `%i`, `%c` and `%k` stand for.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Context<'a> {
    /// `Icon` of the entry: `%i` becomes `--icon <icon>`.
    pub icon: Option<&'a str>,
    /// The translated `Name`: `%c`.
    pub name: &'a str,
    /// Path of the `.desktop` file: `%k`.
    pub file: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ExecError {
    #[error("the command line of the app has a quote that is not closed")]
    Unclosed,
    #[error("the app has no command line")]
    Empty,
}

/// An argument while it is read.
#[derive(Default)]
struct Arg {
    text: String,
    /// Quotes were part of it: `""` is an empty argument, not none.
    quoted: bool,
    /// A field code was dropped from it: if nothing else is left, the
    /// argument goes too (`%U`, `"%u"`).
    dropped: bool,
}

impl Arg {
    fn finish(&mut self, argv: &mut Vec<String>) {
        let arg = std::mem::take(self);
        if !arg.text.is_empty() || (arg.quoted && !arg.dropped) {
            argv.push(arg.text);
        }
    }
}

/// The program and its arguments for an `Exec` value (already unescaped as
/// a string, see [`keyfile::unescape`](super::keyfile::unescape)).
pub(crate) fn command_line(exec: &str, context: &Context) -> Result<Vec<String>, ExecError> {
    let mut argv = Vec::new();
    let mut arg = Arg::default();
    let mut quoted = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                arg.quoted = true;
            }
            '\\' if quoted => match chars.peek() {
                Some(&next @ ('"' | '`' | '$' | '\\')) => {
                    arg.text.push(next);
                    chars.next();
                }
                // Not an escape the spec knows: taken as it is.
                _ => arg.text.push('\\'),
            },
            ' ' | '\t' | '\n' if !quoted => arg.finish(&mut argv),
            '%' => match chars.next() {
                Some('%') => arg.text.push('%'),
                Some('i') => {
                    // Two arguments of their own.
                    if let Some(icon) = context.icon {
                        arg.finish(&mut argv);
                        argv.push("--icon".into());
                        argv.push(icon.into());
                    } else {
                        arg.dropped = true;
                    }
                }
                Some('c') => arg.text.push_str(context.name),
                Some('k') => match context.file {
                    Some(file) => arg.text.push_str(file),
                    None => arg.dropped = true,
                },
                // Files and links (`%f %F %u %U`), the deprecated `%d %D
                // %n %N %v %m`, and codes the spec reserves: nothing.
                _ => arg.dropped = true,
            },
            _ => arg.text.push(c),
        }
    }
    if quoted {
        return Err(ExecError::Unclosed);
    }
    arg.finish(&mut argv);
    if argv.is_empty() {
        return Err(ExecError::Empty);
    }
    Ok(argv)
}

/// The program a command line really starts, as the launcher shows and
/// finds it: `env VAR=x prog` starts `prog`, and a Flatpak export
/// (`flatpak run --command=x org.app.Id`) starts its `--command`, else the
/// app ID (which is also the app_id of its windows).
pub(crate) fn program(argv: &[String]) -> Option<&str> {
    let mut args = argv.iter().map(String::as_str);
    let mut first = args.next()?;
    if file_name(first) == "env" {
        loop {
            let arg = args.next()?;
            if matches!(arg, "-u" | "--unset" | "-C" | "--chdir") {
                // Options with a value of their own.
                args.next();
            } else if !arg.starts_with('-') && !arg.contains('=') {
                first = arg;
                break;
            }
        }
    }
    if file_name(first) != "flatpak" {
        return Some(first);
    }
    let mut args = args.skip_while(|a| *a != "run").skip(1);
    let mut app = None;
    for arg in args.by_ref() {
        if let Some(command) = arg.strip_prefix("--command=") {
            return Some(command);
        }
        if !arg.starts_with('-') {
            app = Some(arg);
            break;
        }
    }
    app.or(Some(first))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Terminals tried for `Terminal=true` when `$TERMINAL` is not set, best
/// first, with the arguments that come before the command to run in them.
const TERMINALS: &[(&str, &[&str])] = &[
    ("cosmic-term", &["-e"]),
    ("foot", &[]),
    ("alacritty", &["-e"]),
    ("kitty", &[]),
    ("gnome-terminal", &["--"]),
    ("xterm", &["-e"]),
];

/// The terminal to run a command in: `$TERMINAL` (`terminal`; with `-e`
/// unless it is one of the known ones), else the first known one that
/// `installed` finds. Returns the program and the arguments before the
/// command.
pub(crate) fn terminal(
    terminal: Option<&str>,
    installed: impl Fn(&str) -> bool,
) -> Option<Vec<String>> {
    let known = |program: &str| {
        TERMINALS
            .iter()
            .find(|(name, _)| *name == file_name(program))
            .map(|(_, args)| *args)
    };
    if let Some(program) = terminal.map(str::trim).filter(|t| !t.is_empty()) {
        let args = known(program).unwrap_or(&["-e"]);
        return Some(
            std::iter::once(program)
                .chain(args.iter().copied())
                .map(str::to_owned)
                .collect(),
        );
    }
    TERMINALS
        .iter()
        .find(|(name, _)| installed(name))
        .map(|(name, args)| {
            std::iter::once(*name)
                .chain(args.iter().copied())
                .map(str::to_owned)
                .collect()
        })
}

/// Where `program` is: a path as it is if it is an executable file,
/// otherwise looked up in the folders of `path` (the `PATH` variable).
pub(crate) fn find_program_in(program: &str, path: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let file = PathBuf::from(program);
        return is_executable(&file).then_some(file);
    }
    std::env::split_paths(path)
        .map(|dir| dir.join(program))
        .find(|file| is_executable(file))
}

/// [`find_program_in`] the folders of `$PATH`.
pub(crate) fn find_program(program: &str) -> Option<PathBuf> {
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
    find_program_in(program, &path)
}

fn is_executable(file: &Path) -> bool {
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(exec: &str) -> Result<Vec<String>, ExecError> {
        let context = Context {
            icon: Some("org.app.Icon"),
            name: "My App",
            file: Some("/usr/share/applications/app.desktop"),
        };
        command_line(exec, &context)
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn splits_at_spaces_and_drops_file_codes() {
        assert_eq!(parse("firefox %u").unwrap(), ["firefox"]);
        assert_eq!(
            parse("code --new-window %F").unwrap(),
            ["code", "--new-window"]
        );
        assert_eq!(parse("  a   b\tc ").unwrap(), ["a", "b", "c"]);
        for code in ["%f", "%F", "%u", "%U", "%d", "%D", "%n", "%N", "%v", "%m"] {
            assert_eq!(parse(&format!("app {code} x")).unwrap(), ["app", "x"]);
        }
    }

    #[test]
    fn expands_icon_name_file_and_percent() {
        assert_eq!(
            parse("app %i --title=%c %k 100%%").unwrap(),
            [
                "app",
                "--icon",
                "org.app.Icon",
                "--title=My App",
                "/usr/share/applications/app.desktop",
                "100%"
            ]
        );
        let bare = command_line("app %i %k", &Context::default()).unwrap();
        assert_eq!(bare, ["app"]);
    }

    #[test]
    fn unquotes_double_quotes_with_their_escapes() {
        assert_eq!(
            parse(r#""/opt/My App/run" "a b" "say \"hi\"" "\$HOME" "back\\slash""#).unwrap(),
            [
                "/opt/My App/run",
                "a b",
                r#"say "hi""#,
                "$HOME",
                r"back\slash"
            ]
        );
        // An empty quoted argument stays, a quoted field code goes.
        assert_eq!(parse(r#"app "" "%u""#).unwrap(), ["app", ""]);
        assert_eq!(
            parse(r#"sh -c "echo %c""#).unwrap(),
            ["sh", "-c", "echo My App"]
        );
        assert_eq!(parse(r#"app "unclosed"#), Err(ExecError::Unclosed));
        assert_eq!(parse("  %U "), Err(ExecError::Empty));
    }

    #[test]
    fn flatpak_exports_keep_their_forwarding_markers() {
        let exec = "/usr/bin/flatpak run --branch=stable --arch=x86_64 \
                    --command=firefox --file-forwarding org.mozilla.firefox @@u %u @@";
        let argv = parse(exec).unwrap();
        assert_eq!(argv.last().map(String::as_str), Some("@@"));
        assert!(argv.iter().any(|a| a == "@@u"));
        assert_eq!(program(&argv), Some("firefox"));
    }

    #[test]
    fn program_looks_through_env_and_flatpak() {
        assert_eq!(
            program(&strings(&["/usr/bin/steam"])),
            Some("/usr/bin/steam")
        );
        assert_eq!(
            program(&strings(&[
                "env",
                "WINEPREFIX=/x",
                "-u",
                "Y",
                "wine",
                "a.exe"
            ])),
            Some("wine")
        );
        assert_eq!(
            program(&strings(&[
                "flatpak",
                "run",
                "--branch=stable",
                "org.app.Id"
            ])),
            Some("org.app.Id")
        );
        assert_eq!(program(&strings(&["flatpak", "list"])), Some("flatpak"));
        assert_eq!(program(&[]), None);
    }

    #[test]
    fn terminal_prefers_the_variable_then_the_known_ones() {
        assert_eq!(
            terminal(Some("wezterm"), |_| true).unwrap(),
            ["wezterm", "-e"]
        );
        assert_eq!(
            terminal(Some("/usr/bin/foot"), |_| true).unwrap(),
            ["/usr/bin/foot"]
        );
        assert_eq!(
            terminal(None, |name| name == "gnome-terminal" || name == "xterm").unwrap(),
            ["gnome-terminal", "--"]
        );
        assert_eq!(
            terminal(Some(" "), |name| name == "cosmic-term").unwrap(),
            ["cosmic-term", "-e"]
        );
        assert_eq!(terminal(None, |_| false), None);
    }

    #[test]
    fn finds_programs_in_path_folders() {
        let dir = std::env::temp_dir().join(format!("tessera-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("tool");
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        let plain = dir.join("plain");
        std::fs::write(&plain, "").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        let path = format!("/nonexistent:{}", dir.display());
        assert_eq!(find_program_in("tool", &path), Some(tool.clone()));
        assert_eq!(find_program_in("plain", &path), None);
        assert_eq!(find_program_in("missing", &path), None);
        assert_eq!(find_program_in(tool.to_str().unwrap(), ""), Some(tool));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
