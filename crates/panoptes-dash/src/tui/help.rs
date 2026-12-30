//! Content of the help overlay: every key of the [`keymap`](super::keymap) tables, grouped by
//! view, with what it does; or the errors of this run ([`error_lines`]).
//!
//! The keys are read from the tables and each command describes itself here, so the overlay
//! cannot drift from what the keys do: a new command does not compile without a description.

use super::keymap::{
    ASSIGN_TAB_GROUP, AssignCommand, Binding, COMPOSER, CONFIRM, ComposerCommand, ConfirmCommand,
    DASHBOARD, DETAIL, DashboardCommand, DetailCommand, EditCommand, GLOBAL, GlobalCommand, HELP,
    HelpCommand, KeySpec, ModelActionCommand, NEW_SESSION, NEW_TAB_GROUP, NewSessionCommand,
    NewTabGroupCommand, RESTART_SESSION, SEARCH, SearchCommand, Target, merged_label,
};
use super::state::{ErrorLog, failures};
use crate::format::format_relative_age;
use crate::text::{display_width, wrap_text_lines};

/// Columns before the keys, which sit below the name of their view.
pub const INDENT: usize = 2;
/// Width of the key column, indent included; the text of a longer key label starts on the next
/// line.
pub const KEY_COLUMN: usize = 16;

/// Keys that do the same thing, and what that is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpRow {
    /// Key label, e.g. `hjkl/←↓↑→`.
    pub keys: String,
    /// What the keys do.
    pub text: &'static str,
}

/// The keys of one view or dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpSection {
    /// Name of the view.
    pub title: &'static str,
    /// Its keys, in table order.
    pub rows: Vec<HelpRow>,
}

/// One line of the overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelpLine {
    /// Name of a view.
    Title(&'static str),
    /// Keys and what they do, or an error and when it happened.
    Row {
        /// Key label or time (empty on a continuation line).
        label: String,
        /// The text beside it.
        text: String,
    },
    /// Space between two views.
    Blank,
}

/// Every section, starting with the view the overlay was opened from.
pub fn sections(from_detail: bool) -> Vec<HelpSection> {
    let mut grid = vec![
        section("Dashboard", DASHBOARD, |c| Some(dashboard(c))),
        section("Search", SEARCH, search),
    ];
    let mut conversation = vec![
        section("Conversation window", DETAIL, |c| Some(detail(c))),
        section("Message composer", COMPOSER, composer),
    ];
    let mut out = Vec::new();
    if from_detail {
        out.append(&mut conversation);
        out.append(&mut grid);
    } else {
        out.append(&mut grid);
        out.append(&mut conversation);
    }
    out.extend([
        section("Group picker", ASSIGN_TAB_GROUP, |c| Some(assign(c))),
        section("New session dialog", NEW_SESSION, new_session),
        section("New group dialog", NEW_TAB_GROUP, new_tab_group),
        section("Restart and model dialogs", RESTART_SESSION, model_action),
        section("Confirmation dialogs", CONFIRM, |c| Some(confirm(c))),
        section("Text fields", COMPOSER, |c| match c {
            ComposerCommand::Edit(command) => Some(edit(command)),
            _ => None,
        }),
        section("This help and the errors", HELP, |c| Some(help(c))),
        section("Everywhere", GLOBAL, |c| Some(global(c))),
    ]);
    out
}

/// `sections` as lines of at most `width` columns.
pub fn lines(sections: &[HelpSection], width: usize) -> Vec<HelpLine> {
    let text_width = width.saturating_sub(KEY_COLUMN);
    let mut out = Vec::new();
    for section in sections {
        if !out.is_empty() {
            out.push(HelpLine::Blank);
        }
        out.push(HelpLine::Title(section.title));
        for row in &section.rows {
            push_row(&mut out, &row.keys, row.text, text_width);
        }
    }
    out
}

/// The errors of this run, one after the other: the failures among `current`, which last, those
/// of `log`, and the warnings from the start.
pub fn error_lines(
    current: &[String],
    log: &ErrorLog,
    startup: &[String],
    now_ms: u64,
    width: usize,
) -> Vec<HelpLine> {
    let text_width = width.saturating_sub(KEY_COLUMN);
    let mut out = Vec::new();
    for text in failures(current) {
        push_row(&mut out, "now", text, text_width);
    }
    for error in log.iter() {
        let age = format_relative_age(now_ms, error.at_ms);
        push_row(&mut out, &age, &error.text, text_width);
    }
    for text in startup {
        push_row(&mut out, "at the start", text, text_width);
    }
    if out.is_empty() {
        out.push(HelpLine::Title("No errors since the dashboard started"));
    }
    out
}

/// Adds `label` with `text` beside it, wrapped to `text_width`. A label that fills its column
/// gets a line of its own.
fn push_row(out: &mut Vec<HelpLine>, label: &str, text: &str, text_width: usize) {
    let mut label = label.to_string();
    if INDENT + display_width(&label) >= KEY_COLUMN {
        out.push(HelpLine::Row {
            label: std::mem::take(&mut label),
            text: String::new(),
        });
    }
    for text in wrap_text_lines(text, text_width) {
        out.push(HelpLine::Row {
            label: std::mem::take(&mut label),
            text,
        });
    }
}

/// The section of `table`. Consecutive bindings described alike share a row; those without a
/// description are listed in another section.
fn section<C: Copy>(
    title: &'static str,
    table: &[Binding<C>],
    describe: impl Fn(C) -> Option<&'static str>,
) -> HelpSection {
    let mut groups: Vec<(&'static str, Vec<&[KeySpec]>)> = Vec::new();
    for binding in table {
        let command = match binding.target {
            Target::Fixed(command) => command,
            Target::Digit(build) => build(1),
        };
        let Some(text) = describe(command) else {
            continue;
        };
        match groups.last_mut() {
            Some((last, keys)) if *last == text => keys.push(binding.keys),
            _ => groups.push((text, vec![binding.keys])),
        }
    }
    let rows = groups
        .into_iter()
        .map(|(text, keys)| HelpRow {
            keys: merged_label(&keys),
            text,
        })
        .collect();
    HelpSection { title, rows }
}

fn global(command: GlobalCommand) -> &'static str {
    match command {
        GlobalCommand::ForceQuit => "Quit, whatever is open",
    }
}

fn dashboard(command: DashboardCommand) -> &'static str {
    use DashboardCommand as C;
    match command {
        C::PrevTab => "Previous tab (S-Tab is Shift+Tab)",
        C::NextTab => "Next tab",
        C::JumpToTab(_) => "Jump to the tab with this number",
        C::Quit => "Quit",
        C::MoveLeft | C::MoveDown | C::MoveUp | C::MoveRight => "Move between tiles",
        C::First => "Go to the first tile",
        C::Last => "Go to the last tile",
        C::PageUp | C::PageDown => "Move one screen up or down",
        C::OpenDetail => "Open the conversation, or start a session on the + tile",
        C::ComposeMessage => "Write a message to the session",
        C::AssignTabGroup => "Assign the session to a group, or manage the groups",
        C::NewTabGroup => "Create a group",
        C::DeleteTabGroup => "Delete the active group tab (asks first)",
        C::NewSession => "Start a new session",
        C::SwitchTo => "Switch to the session's terminal, or resume a closed session",
        C::RestartSession => "Restart the session, or all open sessions in the tab",
        C::SelectModel => "Change the model of the session, or of all in the tab",
        C::Hide => "Hide the session until the dashboard ends (asks first)",
        C::ToggleClosed => "Hide or show all closed sessions",
        C::CycleFilter => "Show only one status: next in the list",
        C::ToggleSort => "Sort by status, or keep every session in its place",
        C::ToggleAppCreated => "Show only the sessions started here, or all",
        C::Search => "Search by title, folder, id, peer name or agent",
        C::ClearSearch => "Clear the search",
        C::Errors => "Show the errors since the dashboard started, in full",
        C::Help => "Show this help",
    }
}

fn search(command: SearchCommand) -> Option<&'static str> {
    use SearchCommand as C;
    Some(match command {
        C::Keep => "Keep the search and return to the tiles",
        C::Clear => "Clear the search",
        C::Edit(_) => return None,
    })
}

fn detail(command: DetailCommand) -> &'static str {
    use DetailCommand as C;
    match command {
        C::ScrollDown | C::ScrollUp => "Scroll",
        C::PageUp | C::PageDown => "Scroll half a page",
        C::Top => "Go to the first message",
        C::Bottom => "Go to the end and follow new messages",
        C::ToggleTools => "Show or hide tool calls",
        C::ComposeMessage => "Write a message",
        C::SwitchTo => "Switch to the session's terminal, or resume it if it is closed",
        C::RestartSession => "Restart the session",
        C::SelectModel => "Change the model",
        C::Errors => "Show the errors since the dashboard started, in full",
        C::Help => "Show this help",
        C::Close => "Back to the dashboard",
    }
}

/// Editing keys are the same in every text field and have their own section.
fn composer(command: ComposerCommand) -> Option<&'static str> {
    use ComposerCommand as C;
    Some(match command {
        C::Submit => "Send the message (after a \\ at the end: insert a newline)",
        C::Newline => "Insert a newline",
        C::Indent => "Insert four spaces",
        C::Cancel => "Discard the message",
        C::Edit(_) => return None,
    })
}

fn confirm(command: ConfirmCommand) -> &'static str {
    match command {
        ConfirmCommand::Confirm => "Do it",
        ConfirmCommand::Cancel => "Leave everything as it is",
    }
}

fn assign(command: AssignCommand) -> &'static str {
    use AssignCommand as C;
    match command {
        C::SelectNext | C::SelectPrev => "Move the highlight",
        C::Apply => "Assign the session to the highlighted group",
        C::NewTabGroup => "Create a group and assign the session to it",
        C::DeleteTabGroup => "Delete the highlighted group (asks first)",
        C::Cancel => "Close the picker",
        C::Unassign => "Take the session out of its group",
        C::AssignNumber(_) => "Assign the session to the group with this number",
    }
}

fn new_tab_group(command: NewTabGroupCommand) -> Option<&'static str> {
    use NewTabGroupCommand as C;
    Some(match command {
        C::Create => "Create the group",
        C::NextField => "Next field",
        C::PrevField => "Previous field",
        C::Cancel => "Close without creating it",
        C::Edit(_) => return None,
    })
}

fn new_session(command: NewSessionCommand) -> Option<&'static str> {
    use NewSessionCommand as C;
    Some(match command {
        C::Submit => "Start the session",
        C::NextField => "Next field",
        C::PrevField => "Previous field",
        C::Cancel => "Close without starting it",
        C::Edit(_) => return None,
    })
}

fn model_action(command: ModelActionCommand) -> Option<&'static str> {
    use ModelActionCommand as C;
    Some(match command {
        C::Submit => "Restart, or apply the model",
        C::NextField => "Next field",
        C::PrevField => "Previous field",
        C::SelectNext | C::SelectPrev => "Choose a model from the list",
        C::Cancel => "Close without changing anything",
        C::Edit(_) => return None,
    })
}

fn edit(command: EditCommand) -> &'static str {
    use EditCommand as C;
    match command {
        C::DeleteBack => "Delete the character before the cursor",
        C::DeleteForward => "Delete the character under the cursor",
        C::Left | C::Right => "Move the cursor, or change the choice in a field without text",
        C::Up | C::Down => "Move the cursor to another line",
        C::LineStart => "Go to the start of the line",
        C::LineEnd => "Go to the end of the line",
        C::Clear => "Clear the text",
        C::DeleteWord => "Delete the word before the cursor",
    }
}

fn help(command: HelpCommand) -> &'static str {
    use HelpCommand as C;
    match command {
        C::ScrollDown | C::ScrollUp => "Scroll",
        C::PageUp | C::PageDown => "Scroll half a page",
        C::Top => "Go to the first line",
        C::Bottom => "Go to the last line",
        C::Close => "Close it",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::keymap::SELECT_MODEL;

    /// Checks that every binding of `table` has a description, and that the overlay shows all
    /// its keys beside it, in the section called `title` or else among the text field keys.
    fn assert_covered<C: Copy>(
        title: &str,
        table: &[Binding<C>],
        describe: impl Fn(C) -> Option<&'static str>,
        as_edit: impl Fn(C) -> Option<EditCommand>,
    ) {
        let all = sections(false);
        for binding in table {
            let command = match binding.target {
                Target::Fixed(command) => command,
                Target::Digit(build) => build(1),
            };
            let (title, text) = match as_edit(command) {
                Some(command) => ("Text fields", Some(edit(command))),
                None => (title, describe(command)),
            };
            let labels: Vec<String> = binding.keys.iter().map(|key| key.label()).collect();
            let text = text.unwrap_or_default();
            assert!(
                !text.trim().is_empty(),
                "{labels:?} in {title:?} says nothing"
            );
            let section = all
                .iter()
                .find(|s| s.title == title)
                .unwrap_or_else(|| panic!("no section {title:?}"));
            for label in labels {
                assert!(
                    section
                        .rows
                        .iter()
                        .any(|row| row.text == text && row.keys.contains(&label)),
                    "{label:?} ({text}) is missing from {title:?}: {section:?}"
                );
            }
        }
    }

    #[test]
    fn every_binding_is_described_and_listed() {
        assert_covered("Everywhere", GLOBAL, |c| Some(global(c)), |_| None);
        assert_covered("Dashboard", DASHBOARD, |c| Some(dashboard(c)), |_| None);
        assert_covered("Conversation window", DETAIL, |c| Some(detail(c)), |_| None);
        assert_covered("Search", SEARCH, search, |c| match c {
            SearchCommand::Edit(command) => Some(command),
            _ => None,
        });
        assert_covered("Message composer", COMPOSER, composer, |c| match c {
            ComposerCommand::Edit(command) => Some(command),
            _ => None,
        });
        assert_covered(
            "Group picker",
            ASSIGN_TAB_GROUP,
            |c| Some(assign(c)),
            |_| None,
        );
        assert_covered(
            "New session dialog",
            NEW_SESSION,
            new_session,
            |c| match c {
                NewSessionCommand::Edit(command) => Some(command),
                _ => None,
            },
        );
        assert_covered(
            "New group dialog",
            NEW_TAB_GROUP,
            new_tab_group,
            |c| match c {
                NewTabGroupCommand::Edit(command) => Some(command),
                _ => None,
            },
        );
        for table in [RESTART_SESSION, SELECT_MODEL] {
            assert_covered(
                "Restart and model dialogs",
                table,
                model_action,
                |c| match c {
                    ModelActionCommand::Edit(command) => Some(command),
                    _ => None,
                },
            );
        }
        assert_covered(
            "Confirmation dialogs",
            CONFIRM,
            |c| Some(confirm(c)),
            |_| None,
        );
        assert_covered(
            "This help and the errors",
            HELP,
            |c| Some(help(c)),
            |_| None,
        );
    }

    #[test]
    fn keys_that_do_the_same_share_a_row() {
        let rows = &sections(false)[0].rows;
        let row = rows
            .iter()
            .find(|r| r.text == "Move between tiles")
            .unwrap();
        assert_eq!(row.keys, "hjkl/←↓↑→");
        let row = rows
            .iter()
            .find(|r| r.text == "Start a new session")
            .unwrap();
        assert_eq!(row.keys, "n/+", "aliases are listed too");
    }

    #[test]
    fn the_view_the_help_was_opened_from_comes_first() {
        let titles = |from_detail| -> Vec<&str> {
            let sections = sections(from_detail);
            sections.iter().take(3).map(|s| s.title).collect()
        };
        assert_eq!(
            titles(false),
            ["Dashboard", "Search", "Conversation window"]
        );
        assert_eq!(
            titles(true),
            ["Conversation window", "Message composer", "Dashboard"]
        );
    }

    #[test]
    fn long_descriptions_wrap_beside_their_keys() {
        let sections = [HelpSection {
            title: "T",
            rows: vec![
                HelpRow {
                    keys: "x".into(),
                    text: "one two three",
                },
                HelpRow {
                    keys: "Ctrl+J/Shift+Enter".into(),
                    text: "four",
                },
            ],
        }];
        let line = |label: &str, text: &str| HelpLine::Row {
            label: label.into(),
            text: text.into(),
        };
        assert_eq!(
            lines(&sections, KEY_COLUMN + 8),
            [
                HelpLine::Title("T"),
                line("x", "one two"),
                line("", "three"),
                line("Ctrl+J/Shift+Enter", ""),
                line("", "four"),
            ]
        );
    }
}
