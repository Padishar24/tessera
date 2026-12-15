//! Changing the shortcuts and the general settings in `config.toml`
//! without touching comments or other settings.

use anyhow::{Context, bail};
use tessera_core::action::Action;
use tessera_core::config::{Config, LoadedConfig, MonitorConfig};
use tessera_core::keys::{KeyCombo, windows_function};
use tessera_core::shortcuts::{Overview, Source};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Key, Table, value};

/// Binds `combo` to `action`. With `replace`, that binding of the action
/// gets the new combination (in its place in the file); otherwise one is
/// added. Whatever else `combo` was bound to loses it. Returns the new file
/// content after it has been validated against `layouts` (`layouts.toml`).
pub fn bind(
    text: &str,
    layouts: &str,
    combo: KeyCombo,
    action: Action,
    replace: Option<&Source>,
) -> anyhow::Result<String> {
    let mut doc = parse(text)?;
    let (config, _) = Config::from_toml(text).context("config.toml is invalid")?;
    if let Some((_, other)) = Overview::new(&config).find(combo)
        && Some(&other.source) != replace
    {
        match &other.source {
            // A [keybindings] entry for win+e takes precedence anyway, and
            // one for a desktop key too.
            Source::ExplorerTabs | Source::DesktopKeys => {}
            // So it does over a key that workspaces take, once the entry
            // they override is gone.
            Source::Workspaces { replaces } => {
                if let Some(key) = replaces {
                    remove_key(keybindings(&mut doc)?, key);
                }
            }
            source => remove(&mut doc, source)?,
        }
    }

    let canonical = combo.to_string();
    match replace {
        Some(Source::Keybindings(key)) => {
            let table = keybindings(&mut doc)?;
            if !table.contains_key(key) {
                bail!("The shortcut `{key}` is no longer in config.toml.");
            }
            rename(table, key, &canonical);
            table[canonical.as_str()] = value(action.to_string());
            mark_windows_function(&mut table[canonical.as_str()], combo);
        }
        Some(Source::Scratchpad(i)) => {
            scratchpad(&mut doc, *i)?["key"] = value(canonical);
        }
        Some(Source::ExplorerTabs | Source::Workspaces { .. } | Source::DesktopKeys) | None => {
            // The first shortcut of a scratchpad goes into its own entry.
            let free_scratchpad = match action {
                Action::ToggleScratchpad(n) => scratchpad(&mut doc, usize::from(n) - 1)
                    .ok()
                    .filter(|pad| !pad.contains_key("key"))
                    .is_some()
                    .then_some(usize::from(n) - 1),
                _ => None,
            };
            match free_scratchpad {
                Some(i) => scratchpad(&mut doc, i)?["key"] = value(canonical),
                None => {
                    let table = keybindings(&mut doc)?;
                    table[canonical.as_str()] = value(action.to_string());
                    mark_windows_function(&mut table[canonical.as_str()], combo);
                }
            }
        }
    }
    validated(text, doc, layouts)
}

/// The sections the settings window shows.
const OPTION_SECTIONS: [&str; 9] = [
    "general",
    "gaps",
    "appearance",
    "taskbar",
    "drag",
    "displays",
    "restore",
    "scenes",
    "privacy",
];

/// Writes the general settings that differ between `before` (as the file
/// was read) and `after` (as edited) into `text`, the file as it is now:
/// only those keys, each in its place and with its comments. Keys nobody
/// touched are not written, also when the file leaves them out.
pub fn set_options(
    text: &str,
    layouts: &str,
    before: &Config,
    after: &Config,
) -> anyhow::Result<String> {
    let mut doc = parse(text)?;
    for (section, key, new) in option_changes(before, after)? {
        let table = doc
            .entry(section)
            .or_insert(Item::Table(Table::new()))
            .as_table_mut()
            .with_context(|| format!("`{section}` must be a table"))?;
        match table.get_mut(&key).and_then(Item::as_value_mut) {
            Some(old) => {
                let decor = old.decor().clone();
                *old = new;
                *old.decor_mut() = decor;
            }
            None => table[key.as_str()] = Item::Value(new),
        }
    }
    if before.monitors != after.monitors {
        // They are written anew: entries or options this version left out
        // (of a newer version) would be lost.
        let (_, warnings) = Config::from_toml(text)?;
        if warnings.iter().any(|w| w.starts_with("`monitors")) {
            bail!(
                "config.toml has [[monitors]] entries with options that this version of \
                 Tessera does not know; change them in the file."
            );
        }
        set_monitors(&mut doc, &after.monitors)?;
    }
    validated(text, doc, layouts)
}

/// Writes the `[[monitors]]` entries anew (comments within them do not
/// stay); none: the key goes.
fn set_monitors(doc: &mut DocumentMut, monitors: &[MonitorConfig]) -> anyhow::Result<()> {
    if monitors.is_empty() {
        doc.remove("monitors");
        return Ok(());
    }
    let mut entries = ArrayOfTables::new();
    for monitor in monitors {
        // Keys in the order of the fields, not sorted.
        let written: DocumentMut = toml::to_string(monitor)?.parse()?;
        let mut table = written.as_table().clone();
        table.decor_mut().set_prefix("\n");
        entries.push(table);
    }
    doc.insert("monitors", Item::ArrayOfTables(entries));
    Ok(())
}

/// `section.key` of every general setting that differs, e.g. for the log.
pub fn changed_options(before: &Config, after: &Config) -> Vec<String> {
    let mut changed: Vec<String> = option_changes(before, after)
        .map(|changes| {
            changes
                .into_iter()
                .map(|(section, key, _)| format!("{section}.{key}"))
                .collect()
        })
        .unwrap_or_default();
    if before.monitors != after.monitors {
        changed.push("monitors".into());
    }
    changed
}

/// (section, key, new value) of every general setting that changed.
fn option_changes(
    before: &Config,
    after: &Config,
) -> anyhow::Result<Vec<(&'static str, String, toml_edit::Value)>> {
    let before = toml::Value::try_from(before)?;
    let after = toml::Value::try_from(after)?;
    let mut changes = Vec::new();
    for section in OPTION_SECTIONS {
        let (Some(old), Some(new)) = (
            before.get(section).and_then(toml::Value::as_table),
            after.get(section).and_then(toml::Value::as_table),
        ) else {
            continue;
        };
        for (key, value) in new {
            // Lists of tables (`[[taskbar.modules]]`) are left to the file:
            // the settings window does not change them.
            if matches!(value, toml::Value::Array(_) | toml::Value::Table(_)) {
                continue;
            }
            if old.get(key) != Some(value) {
                changes.push((section, key.clone(), edit_value(value)?));
            }
        }
    }
    Ok(changes)
}

fn edit_value(value: &toml::Value) -> anyhow::Result<toml_edit::Value> {
    Ok(match value {
        toml::Value::String(s) => s.as_str().into(),
        toml::Value::Integer(i) => (*i).into(),
        toml::Value::Boolean(b) => (*b).into(),
        // An f32 such as 0.45 would otherwise be written as
        // 0.44999998807907104.
        toml::Value::Float(f) => ((f * 1000.0).round() / 1000.0).into(),
        other => bail!("unexpected setting value `{other}`"),
    })
}

/// Removes the binding at `source` (for `explorer_tabs`: turns it off).
pub fn unbind(text: &str, layouts: &str, source: &Source) -> anyhow::Result<String> {
    let mut doc = parse(text)?;
    remove(&mut doc, source)?;
    validated(text, doc, layouts)
}

fn parse(text: &str) -> anyhow::Result<DocumentMut> {
    text.parse().context("config.toml is not valid TOML")
}

fn remove(doc: &mut DocumentMut, source: &Source) -> anyhow::Result<()> {
    match source {
        Source::Keybindings(key) => remove_key(keybindings(doc)?, key),
        Source::Scratchpad(i) => {
            scratchpad(doc, *i)?.remove("key");
        }
        // It would be taken again.
        Source::Workspaces { .. } => bail!(
            "This shortcut comes with workspaces (general.workspaces). Bind the key to another \
             action to free it."
        ),
        Source::DesktopKeys => bail!(
            "This is one of the usual desktop keys (general.desktop_keys). Bind the key to \
             another action to free it, or turn the desktop keys off in the settings."
        ),
        Source::ExplorerTabs => {
            let general = doc
                .entry("general")
                .or_insert(Item::Table(Table::new()))
                .as_table_mut()
                .context("`general` must be a table")?;
            match general
                .get_mut("explorer_tabs")
                .and_then(Item::as_value_mut)
            {
                Some(old) => {
                    let decor = old.decor().clone();
                    *old = false.into();
                    *old.decor_mut() = decor;
                }
                None => general["explorer_tabs"] = value(false),
            }
        }
    }
    Ok(())
}

fn keybindings(doc: &mut DocumentMut) -> anyhow::Result<&mut Table> {
    doc.entry("keybindings")
        .or_insert(Item::Table(Table::new()))
        .as_table_mut()
        .context("`keybindings` must be a table")
}

fn scratchpad(doc: &mut DocumentMut, index: usize) -> anyhow::Result<&mut Table> {
    doc.get_mut("scratchpads")
        .and_then(Item::as_array_of_tables_mut)
        .and_then(|pads: &mut ArrayOfTables| pads.get_mut(index))
        .with_context(|| format!("Scratchpad {} is no longer in config.toml.", index + 1))
}

/// Renames `old` to `new` in its place, keeping the comments above it.
fn rename(table: &mut Table, old: &str, new: &str) {
    if old == new {
        return;
    }
    let keys: Vec<String> = table.iter().map(|(k, _)| k.to_owned()).collect();
    let Some(position) = keys.iter().position(|k| k == old) else {
        return;
    };
    // Items can only be appended, so everything from `old` on is put back
    // in order.
    let tail: Vec<(Key, Item)> = keys[position..]
        .iter()
        .filter_map(|k| {
            let key = table.key(k)?.clone();
            Some((key, table.remove(k)?))
        })
        .collect();
    for (i, (key, item)) in tail.into_iter().enumerate() {
        let key = if i == 0 {
            Key::new(new).with_leaf_decor(key.leaf_decor().clone())
        } else {
            key
        };
        table.insert_formatted(&key, item);
    }
}

/// Removes `key`. Comments above it move to the next key if that one
/// follows directly (same block), e.g. a comment about Win+Alt+number.
fn remove_key(table: &mut Table, key: &str) {
    let keys: Vec<String> = table.iter().map(|(k, _)| k.to_owned()).collect();
    let Some(position) = keys.iter().position(|k| k == key) else {
        return;
    };
    let prefix = table
        .key(key)
        .and_then(|k| k.leaf_decor().prefix())
        .and_then(|p| p.as_str())
        .map(str::to_owned);
    table.remove(key);
    let (Some(prefix), Some(next)) = (prefix, keys.get(position + 1)) else {
        return;
    };
    if let Some(mut next) = table.key_mut(next) {
        let own = next
            .leaf_decor()
            .prefix()
            .and_then(|p| p.as_str())
            .unwrap_or("");
        if prefix.contains('#') && !own.contains('\n') {
            next.leaf_decor_mut().set_prefix(prefix);
        }
    }
}

/// Puts `# ⚠ <Windows function>` behind the value if `combo` takes one
/// over, and removes such a note that no longer fits. Other comments stay.
fn mark_windows_function(item: &mut Item, combo: KeyCombo) {
    let Some(value) = item.as_value_mut() else {
        return;
    };
    let suffix = value
        .decor()
        .suffix()
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_owned();
    if suffix.contains('#') && !suffix.contains('⚠') {
        return;
    }
    match windows_function(combo) {
        Some(function) => value.decor_mut().set_suffix(format!("   # ⚠ {function}")),
        None if suffix.contains('⚠') => value.decor_mut().set_suffix(""),
        None => {}
    }
}

/// The new content, if it is a valid configuration. A file that was invalid
/// before may stay invalid: otherwise it could not be repaired here. New
/// lines get the line endings of the file (toml_edit writes `\n`).
fn validated(before: &str, doc: DocumentMut, layouts: &str) -> anyhow::Result<String> {
    let mut text = doc.to_string();
    if before.contains("\r\n") {
        text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if let Err(e) = LoadedConfig::parse_with_layouts(&text, layouts)
        && LoadedConfig::parse_with_layouts(before, layouts).is_ok()
    {
        return Err(anyhow::Error::new(e).context("The result would be invalid"));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessera_core::action::Direction;
    use tessera_core::config::DEFAULT_CONFIG;
    use tessera_core::layout::DEFAULT_LAYOUTS;

    fn combo(text: &str) -> KeyCombo {
        text.parse().unwrap()
    }

    fn keybindings_of(text: &str) -> Vec<(String, String)> {
        let config: Config = toml::from_str(text).unwrap();
        config.keybindings.into_iter().collect()
    }

    fn line_of<'a>(text: &'a str, key: &str) -> &'a str {
        text.lines()
            .find(|l| l.starts_with(&format!("\"{key}\"")))
            .unwrap()
    }

    #[test]
    fn replacing_keeps_position_comments_and_marks_windows_functions() {
        let text = bind(
            DEFAULT_CONFIG,
            DEFAULT_LAYOUTS,
            combo("win+alt+shift+u"),
            Action::Focus(Direction::Up),
            Some(&Source::Keybindings("win+alt+k".into())),
        )
        .unwrap();
        // In place of the old line, the ⚠ note of win+alt+k is gone.
        let lines: Vec<&str> = text.lines().collect();
        let at = lines
            .iter()
            .position(|l| l.starts_with("\"win+alt+shift+u\""))
            .unwrap();
        assert!(lines[at - 1].starts_with("\"win+alt+j\""));
        assert_eq!(lines[at], "\"win+alt+shift+u\" = \"focus up\"");
        assert!(!text.contains("\"win+alt+k\""));
        // Everything else, including the header comment, is unchanged.
        assert!(text.starts_with(DEFAULT_CONFIG.lines().next().unwrap()));
        assert_eq!(
            keybindings_of(&text).len(),
            keybindings_of(DEFAULT_CONFIG).len()
        );

        let text = bind(
            &text,
            DEFAULT_LAYOUTS,
            combo("win+alt+d"),
            Action::Quit,
            None,
        )
        .unwrap();
        // Only Windows has a function there to take over.
        let expected = if cfg!(windows) {
            "\"win+alt+d\" = \"quit\"   # ⚠ Show date and time"
        } else {
            "\"win+alt+d\" = \"quit\""
        };
        assert_eq!(line_of(&text, "win+alt+d"), expected);
    }

    /// Key modes and a rule's monitor are not the editor's business: a
    /// shortcut or a setting it saves leaves them as they are.
    #[test]
    fn saving_keeps_key_modes_and_rules_with_a_monitor() {
        let extra = r#"
[key_modes.resize]
"h" = "resize shrink"   # smaller

[[rules]]
exe = "spotify\\.exe"
monitor = { internal = true }
workspace = 3
"#;
        let with_mode = DEFAULT_CONFIG.replace(
            "\"win+alt+p\" = \"toggle-pause\"",
            "\"win+alt+p\" = \"toggle-pause\"\n\"win+alt+shift+m\" = \"key-mode resize\"",
        ) + extra;
        let before: Config = toml::from_str(&with_mode).unwrap();
        let text = bind(
            &with_mode,
            DEFAULT_LAYOUTS,
            combo("win+alt+shift+u"),
            Action::Focus(Direction::Up),
            None,
        )
        .unwrap();
        let mut after: Config = toml::from_str(&text).unwrap();
        after.general.cursor_follows_focus = !before.general.cursor_follows_focus;
        let text = set_options(&text, DEFAULT_LAYOUTS, &before, &after).unwrap();
        let saved: Config = toml::from_str(&text).unwrap();
        assert!(text.contains("\"h\" = \"resize shrink\"   # smaller"));
        assert_eq!(saved.key_modes, before.key_modes);
        assert_eq!(saved.rules, before.rules);
        let rule = saved.rules.last().unwrap();
        assert_eq!(rule.workspace, Some(3));
        assert_eq!(rule.monitor.as_ref().and_then(|m| m.internal), Some(true));
        let entered = ("win+alt+shift+m".to_owned(), "key-mode resize".to_owned());
        assert!(keybindings_of(&text).contains(&entered));
        assert!(saved.general.cursor_follows_focus);
    }

    #[test]
    fn exec_bindings_keep_their_command_line() {
        let line = r#"exec "C:\Program Files\App\App.exe" --Open 'x y'"#;
        let with_exec = DEFAULT_CONFIG.replace(
            "\"win+alt+p\" = \"toggle-pause\"",
            &format!("\"win+alt+p\" = {}", toml_edit::Value::from(line)),
        );
        assert!(keybindings_of(&with_exec).contains(&("win+alt+p".into(), line.into())));
        let action: Action = line.parse().unwrap();
        // Another key for it.
        let text = bind(
            &with_exec,
            DEFAULT_LAYOUTS,
            combo("win+alt+shift+p"),
            action,
            Some(&Source::Keybindings("win+alt+p".into())),
        )
        .unwrap();
        let bindings = keybindings_of(&text);
        assert!(bindings.contains(&("win+alt+shift+p".into(), line.into())));
        assert!(!bindings.iter().any(|(k, _)| k == "win+alt+p"));
        // And removed.
        let text = unbind(
            &text,
            DEFAULT_LAYOUTS,
            &Source::Keybindings("win+alt+shift+p".into()),
        )
        .unwrap();
        assert!(!keybindings_of(&text).iter().any(|(_, a)| a == line));
    }

    #[test]
    fn a_combination_moves_from_its_old_action() {
        let text = bind(
            DEFAULT_CONFIG,
            DEFAULT_LAYOUTS,
            combo("win+alt+f"),
            Action::ToggleStack,
            Some(&Source::Keybindings("win+alt+s".into())),
        )
        .unwrap();
        let bindings = keybindings_of(&text);
        assert!(bindings.contains(&("win+alt+f".into(), "toggle-stack".into())));
        assert!(!bindings.iter().any(|(_, a)| a == "toggle-float"));
        assert!(!bindings.iter().any(|(k, _)| k == "win+alt+s"));
    }

    #[test]
    fn a_key_that_workspaces_take_can_be_bound_to_another_action() {
        let on = DEFAULT_CONFIG.replace("workspaces = false", "workspaces = true");
        let text = bind(&on, DEFAULT_LAYOUTS, combo("win+alt+3"), Action::Quit, None).unwrap();
        let bindings = keybindings_of(&text);
        assert!(bindings.contains(&("win+alt+3".into(), "quit".into())));
        assert!(!bindings.iter().any(|(_, a)| a == "move-to-zone 3"));
        // Unbinding it would not free it.
        assert!(
            unbind(
                &on,
                DEFAULT_LAYOUTS,
                &Source::Workspaces {
                    replaces: Some("win+alt+4".into())
                }
            )
            .is_err()
        );
    }

    #[test]
    fn removing_moves_a_block_comment_to_the_next_line() {
        let text = unbind(
            DEFAULT_CONFIG,
            DEFAULT_LAYOUTS,
            &Source::Keybindings("win+alt+1".into()),
        )
        .unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let at = lines
            .iter()
            .position(|l| l.starts_with("\"win+alt+2\""))
            .unwrap();
        assert!(lines[at - 1].starts_with("# ⚠ Win+Alt+number"));
        assert!(!text.contains("\"win+alt+1\""));
    }

    #[test]
    fn scratchpad_keys_and_explorer_tabs() {
        let config = format!(
            "{DEFAULT_CONFIG}\n[[scratchpads]]\nname = \"notes\"\nexe = \"notepad\\\\.exe\"\n"
        );
        let config = config.replace("explorer_tabs = false", "explorer_tabs = true");
        // The first shortcut of a scratchpad goes into its entry...
        let text = bind(
            &config,
            DEFAULT_LAYOUTS,
            combo("win+alt+y"),
            Action::ToggleScratchpad(1),
            None,
        )
        .unwrap();
        assert!(text.contains("key = \"win+alt+y\""));
        // ...further ones into [keybindings].
        let text = bind(
            &text,
            DEFAULT_LAYOUTS,
            combo("win+alt+shift+y"),
            Action::ToggleScratchpad(1),
            None,
        )
        .unwrap();
        assert_eq!(
            line_of(&text, "win+alt+shift+y"),
            "\"win+alt+shift+y\" = \"toggle-scratchpad 1\""
        );
        let text = unbind(&text, DEFAULT_LAYOUTS, &Source::Scratchpad(0)).unwrap();
        assert!(!text.contains("key = \"win+alt+y\""));

        let text = unbind(&text, DEFAULT_LAYOUTS, &Source::ExplorerTabs).unwrap();
        assert!(text.contains("explorer_tabs = false"));
        assert!(text.contains("# ⚠ Win+E opens a new tab"));
    }

    #[test]
    fn keeps_the_line_endings_of_the_file() {
        let unix = DEFAULT_CONFIG.replace("\r\n", "\n");
        let windows = unix.replace('\n', "\r\n");
        for before in [unix, windows] {
            let text = bind(
                &before,
                DEFAULT_LAYOUTS,
                combo("win+alt+d"),
                Action::Quit,
                None,
            )
            .unwrap();
            let crlf = before.contains("\r\n");
            assert_eq!(text.contains("\r\n"), crlf);
            if crlf {
                assert!(
                    !text.replace("\r\n", "").contains('\n'),
                    "mixed line endings"
                );
            }
        }
    }

    fn config_of(text: &str) -> Config {
        Config::from_toml(text).unwrap().0
    }

    #[test]
    fn options_change_only_what_was_edited_and_keep_comments() {
        let before = config_of(DEFAULT_CONFIG);
        let mut after = before.clone();
        after.general.auto_tile = false;
        after.appearance.zone_opacity = 0.3;
        after.taskbar.attention = false;
        after.drag.modifier = tessera_core::config::DragModifier::Always;
        let text = set_options(DEFAULT_CONFIG, DEFAULT_LAYOUTS, &before, &after).unwrap();
        assert_eq!(config_of(&text), after);
        // Apart from the key that was added, three lines changed.
        let lines_without_new: Vec<&str> =
            text.lines().filter(|l| *l != "attention = false").collect();
        assert_eq!(lines_without_new.len(), DEFAULT_CONFIG.lines().count());
        let changed: Vec<(&str, &str)> = DEFAULT_CONFIG
            .lines()
            .zip(lines_without_new)
            .filter(|(a, b)| a != b)
            .collect();
        assert_eq!(
            changed,
            vec![
                ("auto_tile = true", "auto_tile = false"),
                ("zone_opacity = 0.45", "zone_opacity = 0.3"),
                ("modifier = \"shift\"", "modifier = \"always\""),
            ]
        );
        // The key the file did not have yet goes at the end of its section.
        let lines: Vec<&str> = text.lines().collect();
        let at = lines
            .iter()
            .position(|l| *l == "attention = false")
            .unwrap();
        assert_eq!(lines[at - 1], "zone_mode_buttons = false");
        // Comments stay where they were. (CI checks the files out with CRLF.)
        let text = text.replace("\r\n", "\n");
        assert!(text.contains("# Tile new windows automatically.\nauto_tile = false"));
    }

    #[test]
    fn monitor_options_are_written_into_their_sections() {
        use tessera_core::config::{AutoApply, Memory};
        let before = config_of(DEFAULT_CONFIG);
        let mut after = before.clone();
        after.restore.memory = Memory::Session;
        after.scenes.auto_apply = AutoApply::OnConnect;
        after.displays.settle_ms = 800;
        let text = set_options(DEFAULT_CONFIG, DEFAULT_LAYOUTS, &before, &after).unwrap();
        assert_eq!(config_of(&text), after);
        let text = text.replace("\r\n", "\n");
        assert!(text.contains("[restore]\nmemory = \"session\"\n"));
        assert!(text.contains("[scenes]\nauto_apply = \"on-connect\"\n"));
        assert!(text.contains("settle_ms = 800\n"));
        // A file from before these sections existed gets them.
        let text = "[gaps]\ninner = 4\n";
        let before = config_of(text);
        let mut after = before.clone();
        after.restore.memory = Memory::Session;
        let saved = set_options(text, DEFAULT_LAYOUTS, &before, &after).unwrap();
        assert_eq!(
            saved,
            "[gaps]\ninner = 4\n\n[restore]\nmemory = \"session\"\n"
        );
    }

    #[test]
    fn monitor_defaults_are_written_as_entries() {
        use tessera_core::config::MonitorConfig;
        use tessera_core::tree::ZoneMode;
        let text = "# Mine\n[gaps]\ninner = 4\n";
        let before = config_of(text);
        let mut after = before.clone();
        after.monitors.push(MonitorConfig {
            model: Some("DELD12C".into()),
            serial: Some("GSR6KK3".into()),
            layout: "columns-2".into(),
            zones: vec![ZoneMode::Auto, ZoneMode::Stack],
            ..MonitorConfig::default()
        });
        after.monitors.push(MonitorConfig {
            internal: Some(true),
            zones: vec![ZoneMode::Stack],
            ..MonitorConfig::default()
        });
        assert_eq!(changed_options(&before, &after), ["monitors"]);
        let saved = set_options(text, DEFAULT_LAYOUTS, &before, &after).unwrap();
        assert_eq!(config_of(&saved), after);
        assert!(saved.starts_with("# Mine\n[gaps]\ninner = 4\n"));
        assert!(
            saved.contains("[[monitors]]\nmodel = \"DELD12C\""),
            "{saved}"
        );
        assert!(saved.contains("zones = [\"auto\", \"stack\"]"));

        // The last one goes: the other stays, without the entries' order changing.
        let before = config_of(&saved);
        let mut fewer = before.clone();
        fewer.monitors.pop();
        let saved = set_options(&saved, DEFAULT_LAYOUTS, &before, &fewer).unwrap();
        assert_eq!(config_of(&saved), fewer);
        // None left: the key goes.
        let before = config_of(&saved);
        let mut none = before.clone();
        none.monitors.clear();
        let saved = set_options(&saved, DEFAULT_LAYOUTS, &before, &none).unwrap();
        assert!(!saved.contains("monitors"));
        assert_eq!(config_of(&saved), none);
    }

    #[test]
    fn privacy_options_are_written_next_to_the_private_windows() {
        let text = "[privacy]\nhide = \"desktop\"\n\n[[privacy.windows]]\nexe = 'OUTLOOK\\.EXE'\n";
        let before = config_of(text);
        let mut after = before.clone();
        after.privacy.auto = false;
        after.privacy.hide = tessera_core::privacy::HideMode::Minimize;
        let saved = set_options(text, DEFAULT_LAYOUTS, &before, &after).unwrap();
        assert_eq!(config_of(&saved), after);
        assert!(saved.starts_with("[privacy]\nhide = \"minimize\"\nauto = false\n"));
        assert!(saved.ends_with("[[privacy.windows]]\nexe = 'OUTLOOK\\.EXE'\n"));
        // Without a [privacy] header the section is made.
        let text = "[[privacy.windows]]\ntitle = 'Salary'\n";
        let before = config_of(text);
        let mut after = before.clone();
        after.privacy.auto = false;
        let saved = set_options(text, DEFAULT_LAYOUTS, &before, &after).unwrap();
        assert_eq!(config_of(&saved), after);
    }

    #[test]
    fn untouched_options_are_not_written() {
        // `attention` is missing and stays missing: older versions of
        // Tessera reject keys they do not know.
        let before = config_of(DEFAULT_CONFIG);
        let text = set_options(DEFAULT_CONFIG, DEFAULT_LAYOUTS, &before, &before).unwrap();
        assert_eq!(text, DEFAULT_CONFIG);
        // A color in capitals is the same color.
        let upper = DEFAULT_CONFIG.replace("#62a0ea", "#62A0EA");
        let before = config_of(&upper);
        let mut after = before.clone();
        after.gaps.inner = 4;
        let text = set_options(&upper, DEFAULT_LAYOUTS, &before, &after).unwrap();
        assert!(text.contains("active_border_color = \"#62A0EA\""));
        assert!(text.lines().any(|l| l == "inner = 4"));
    }

    #[test]
    fn options_go_into_missing_sections_and_are_validated() {
        let before = config_of("");
        let mut after = before.clone();
        after.gaps.outer = 0;
        let text = set_options("", DEFAULT_LAYOUTS, &before, &after).unwrap();
        assert_eq!(config_of(&text).gaps.outer, 0);
        assert!(text.contains("[gaps]"));
        let mut unknown = before.clone();
        unknown.general.default_layout = "nowhere".into();
        assert!(set_options("", DEFAULT_LAYOUTS, &before, &unknown).is_err());
        // Changes made in the file since it was read stay.
        let elsewhere = "[gaps]\ninner = 20\n";
        let text = set_options(elsewhere, DEFAULT_LAYOUTS, &before, &after).unwrap();
        assert_eq!(
            config_of(&text).gaps,
            tessera_core::config::Gaps {
                inner: 20,
                outer: 0
            }
        );
    }

    #[test]
    fn options_keep_the_line_endings_of_the_file() {
        let windows = DEFAULT_CONFIG.replace("\r\n", "\n").replace('\n', "\r\n");
        let before = config_of(&windows);
        let mut after = before.clone();
        after.taskbar.preview = false;
        after.taskbar.attention = false;
        let text = set_options(&windows, DEFAULT_LAYOUTS, &before, &after).unwrap();
        assert!(
            !text.replace("\r\n", "").contains('\n'),
            "mixed line endings"
        );
        assert!(text.contains("preview = false\r\n"));
        assert!(text.contains("zone_mode_buttons = false\r\nattention = false\r\n"));
    }

    #[test]
    fn options_are_saved_beside_task_bar_modules() {
        let text = DEFAULT_CONFIG.replace("\r\n", "\n").replace(
            "zone_mode_buttons = false\n",
            "zone_mode_buttons = false\n\n[[taskbar.modules]]\ncommand = 'a.exe'\n",
        );
        let before = config_of(&text);
        assert_eq!(before.taskbar.modules.len(), 1);
        let mut after = before.clone();
        after.taskbar.volume = tessera_core::config::BarPosition::Left;
        // Even a change to them does not stop the others from being saved.
        after.taskbar.modules.clear();
        let saved = set_options(&text, DEFAULT_LAYOUTS, &before, &after).unwrap();
        let read = config_of(&saved);
        assert_eq!(read.taskbar.volume, tessera_core::config::BarPosition::Left);
        assert_eq!(read.taskbar.modules, before.taskbar.modules);
    }

    #[test]
    fn scratchpad_keys_go_into_the_right_entry_beside_newer_options() {
        let text = "[[scratchpads]]\nname = \"a\"\nexe = \"a\\\\.exe\"\ndock = \"left\"\n\n\
                    [[scratchpads]]\nname = \"b\"\nexe = \"b\\\\.exe\"\n";
        let text = bind(
            text,
            DEFAULT_LAYOUTS,
            combo("win+alt+t"),
            Action::ToggleScratchpad(2),
            None,
        )
        .unwrap();
        let second = &text[text.find("name = \"b\"").unwrap()..];
        assert!(second.contains("key = \"win+alt+t\""), "{text}");
        assert!(text.contains("dock = \"left\""));
    }

    #[test]
    fn what_a_newer_version_wrote_stays_when_saving() {
        let newer = DEFAULT_CONFIG
            .replace("\r\n", "\n")
            .replace("[taskbar]\n", "[taskbar]\nfuture_option = true\n")
            .replace(
                "workspace_mode = \"monitor\"",
                "workspace_mode = \"galaxy\"",
            )
            .replace(
                "[keybindings]\n",
                "[keybindings]\n\"win+ctrl+alt+y\" = \"teleport\"\n",
            )
            + "\n[[monitors]]\nmodel = \"DELD12C\"\nlayout = \"columns-2\"\nrotation = 90\n";
        let kept = |text: &str| {
            for line in [
                "future_option = true",
                "workspace_mode = \"galaxy\"",
                "\"win+ctrl+alt+y\" = \"teleport\"",
                "rotation = 90",
            ] {
                assert!(text.contains(line), "`{line}` is gone");
            }
        };
        let before = config_of(&newer);
        let mut after = before.clone();
        after.taskbar.preview = false;
        let text = set_options(&newer, DEFAULT_LAYOUTS, &before, &after).unwrap();
        kept(&text);
        assert!(text.contains("preview = false"));
        let text = bind(
            &newer,
            DEFAULT_LAYOUTS,
            combo("win+ctrl+alt+u"),
            Action::Quit,
            None,
        )
        .unwrap();
        kept(&text);
        // The monitors would be written anew without what this version
        // does not know: not allowed.
        assert!(before.monitors.is_empty(), "the entry is left out");
        let mut monitors = before.clone();
        monitors.monitors.push(MonitorConfig {
            internal: Some(true),
            ..MonitorConfig::default()
        });
        assert!(set_options(&newer, DEFAULT_LAYOUTS, &before, &monitors).is_err());
    }

    #[test]
    fn rejects_results_that_would_be_invalid_but_allows_repairs() {
        let clash = format!(
            "{DEFAULT_CONFIG}\n[[scratchpads]]\nname = \"a\"\nexe = \"a\\\\.exe\"\n\
             key = \"win+alt+h\"\n"
        );
        // Invalid before (win+alt+h twice): removing one of them is allowed.
        let fixed = unbind(&clash, DEFAULT_LAYOUTS, &Source::Scratchpad(0)).unwrap();
        assert!(LoadedConfig::parse_with_layouts(&fixed, DEFAULT_LAYOUTS).is_ok());
        assert!(
            bind(
                DEFAULT_CONFIG,
                DEFAULT_LAYOUTS,
                combo("win+alt+h"),
                Action::ToggleScratchpad(5),
                None,
            )
            .is_ok(),
            "an action without a scratchpad is accepted, like in config.toml"
        );
        assert!(
            bind(
                DEFAULT_CONFIG,
                DEFAULT_LAYOUTS,
                combo("win+alt+h"),
                Action::Quit,
                Some(&Source::Keybindings("not-there".into())),
            )
            .is_err()
        );
    }
}
