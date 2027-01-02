//! Single source of truth for key bindings.
//!
//! Every interaction mode (dashboard grid, detail view, message composer, the three modals)
//! has one static table of [`Binding`]s. Key dispatch resolves a [`KeyEvent`] against that
//! table, and every on-screen hint (footer, tab bar, modal hint lines, empty-state prose) is
//! derived from the same table, so hints can no longer drift from the actual bindings.

use super::theme::HintTone;
use crate::text::display_width;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// What part of a key event a [`KeySpec`] compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyMatch {
    /// An exact key code.
    Code(KeyCode),
    /// A character, compared case-insensitively.
    AnyCase(char),
    /// Any character in an inclusive range (used for digit shortcuts).
    Range(char, char),
}

/// A key chord: a key plus required and forbidden modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySpec {
    matcher: KeyMatch,
    require: KeyModifiers,
    forbid: KeyModifiers,
}

impl KeySpec {
    /// A key code, with any modifiers.
    pub const fn key(code: KeyCode) -> Self {
        Self {
            matcher: KeyMatch::Code(code),
            require: KeyModifiers::NONE,
            forbid: KeyModifiers::NONE,
        }
    }

    /// A character key, with any modifiers.
    pub const fn ch(c: char) -> Self {
        Self::key(KeyCode::Char(c))
    }

    /// A letter in either case, with any modifiers.
    pub const fn any_case(c: char) -> Self {
        Self {
            matcher: KeyMatch::AnyCase(c),
            require: KeyModifiers::NONE,
            forbid: KeyModifiers::NONE,
        }
    }

    /// `Ctrl` + a character.
    pub const fn ctrl(c: char) -> Self {
        Self {
            require: KeyModifiers::CONTROL,
            ..Self::ch(c)
        }
    }

    /// `Shift` + a key code.
    pub const fn shift(code: KeyCode) -> Self {
        Self {
            require: KeyModifiers::SHIFT,
            ..Self::key(code)
        }
    }

    /// `Alt` + a key code.
    pub const fn alt(code: KeyCode) -> Self {
        Self {
            require: KeyModifiers::ALT,
            ..Self::key(code)
        }
    }

    /// Any digit between `first` and `last` (inclusive), with any modifiers.
    pub const fn digits(first: char, last: char) -> Self {
        Self {
            matcher: KeyMatch::Range(first, last),
            require: KeyModifiers::NONE,
            forbid: KeyModifiers::NONE,
        }
    }

    /// The same chord, but not matching while any of `modifiers` is held.
    pub const fn without(self, modifiers: KeyModifiers) -> Self {
        Self {
            forbid: modifiers,
            ..self
        }
    }

    /// Whether `key` triggers this chord.
    pub fn matches(&self, key: &KeyEvent) -> bool {
        if !key.modifiers.contains(self.require) || key.modifiers.intersects(self.forbid) {
            return false;
        }
        match self.matcher {
            KeyMatch::Code(code) => key.code == code,
            KeyMatch::AnyCase(c) => {
                matches!(key.code, KeyCode::Char(k) if k.eq_ignore_ascii_case(&c))
            }
            KeyMatch::Range(first, last) => {
                matches!(key.code, KeyCode::Char(k) if (first..=last).contains(&k))
            }
        }
    }

    /// Human-readable label used in hints: `q`, `Enter`, `Ctrl+J`, `S-Tab`, `1-9`…
    pub fn label(&self) -> String {
        let base = match self.matcher {
            KeyMatch::Code(code) => code_label(code),
            KeyMatch::AnyCase(c) => c.to_ascii_lowercase().to_string(),
            KeyMatch::Range(first, last) => format!("{first}-{last}"),
        };
        if self.require.contains(KeyModifiers::CONTROL) {
            format!("Ctrl+{}", base.to_uppercase())
        } else if self.require.contains(KeyModifiers::SHIFT) {
            if self.matcher == KeyMatch::Code(KeyCode::Tab) {
                code_label(KeyCode::BackTab)
            } else {
                format!("Shift+{base}")
            }
        } else if self.require.contains(KeyModifiers::ALT) {
            format!("Alt+{base}")
        } else {
            base
        }
    }
}

fn code_label(code: KeyCode) -> String {
    let label = match code {
        KeyCode::Char(' ') => "Space",
        KeyCode::Char(c) => return c.to_string(),
        KeyCode::Enter => "Enter",
        KeyCode::Esc => "Esc",
        KeyCode::Tab => "Tab",
        KeyCode::BackTab => "S-Tab",
        KeyCode::Backspace => "Bksp",
        KeyCode::Delete => "Del",
        KeyCode::Left => "←",
        KeyCode::Right => "→",
        KeyCode::Up => "↑",
        KeyCode::Down => "↓",
        KeyCode::Home => "Home",
        KeyCode::End => "End",
        KeyCode::PageUp => "PgUp",
        KeyCode::PageDown => "PgDn",
        other => return format!("{other:?}"),
    };
    label.to_string()
}

/// Where a dashboard hint is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// The footer (and the hint line of modals, which only have one place).
    Footer,
    /// The tab bar's trailing hint area.
    TabBar,
    /// Both the footer and the tab bar.
    Both,
}

impl Placement {
    fn shows_in(self, area: Placement) -> bool {
        self == Placement::Both || self == area
    }
}

/// Text of a hint: fixed, or switching with a toggle's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintLabel {
    /// A fixed label.
    Text(&'static str),
    /// A label reflecting a toggle (`on` when the toggle is active).
    Toggle {
        /// Label while the toggle is active.
        on: &'static str,
        /// Label while the toggle is inactive.
        off: &'static str,
    },
}

/// How a binding is advertised in hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hint {
    /// What the hint says the keys do. Consecutive bindings with the same label merge into one
    /// hint (`h`,`j`,`k`,`l` → `hjkl: Move`).
    pub label: HintLabel,
    /// How many of the binding's keys to show (the rest are aliases).
    pub shown_keys: usize,
    /// Emphasis of the key label.
    pub tone: HintTone,
    /// Where the hint appears.
    pub placement: Placement,
}

/// What a binding produces when one of its keys is pressed.
#[derive(Debug, Clone, Copy)]
pub enum Target<C: 'static> {
    /// A fixed command.
    Fixed(C),
    /// A command built from the pressed digit (`1`..`9` → `1`..`9`).
    Digit(fn(usize) -> C),
}

/// Keys bound to a command, and how the binding is advertised.
#[derive(Debug, Clone, Copy)]
pub struct Binding<C: 'static> {
    /// Chords that trigger the command.
    pub keys: &'static [KeySpec],
    /// The command produced.
    pub target: Target<C>,
    /// Optional hint advertising the binding.
    pub hint: Option<Hint>,
}

const ALL_KEYS: usize = usize::MAX;

impl<C: Copy> Binding<C> {
    /// Binds `keys` to a fixed command, without a hint.
    pub const fn new(keys: &'static [KeySpec], command: C) -> Self {
        Self {
            keys,
            target: Target::Fixed(command),
            hint: None,
        }
    }

    /// Binds digit `keys` to a command built from the pressed digit.
    pub const fn digit(keys: &'static [KeySpec], command: fn(usize) -> C) -> Self {
        Self {
            keys,
            target: Target::Digit(command),
            hint: None,
        }
    }

    /// Advertises the binding in hints with a fixed label.
    pub const fn hint(self, label: &'static str) -> Self {
        self.with_label(HintLabel::Text(label))
    }

    /// Advertises the binding with a label that reflects a toggle's state.
    pub const fn toggle_hint(self, on: &'static str, off: &'static str) -> Self {
        self.with_label(HintLabel::Toggle { on, off })
    }

    const fn with_label(mut self, label: HintLabel) -> Self {
        self.hint = Some(Hint {
            label,
            shown_keys: ALL_KEYS,
            tone: HintTone::Normal,
            placement: Placement::Footer,
        });
        self
    }

    /// Shows only the first `count` keys in the hint.
    pub const fn show_keys(mut self, count: usize) -> Self {
        if let Some(hint) = &mut self.hint {
            hint.shown_keys = count;
        }
        self
    }

    /// Sets the emphasis of the hint's key label.
    pub const fn tone(mut self, tone: HintTone) -> Self {
        if let Some(hint) = &mut self.hint {
            hint.tone = tone;
        }
        self
    }

    /// Sets where the hint is shown.
    pub const fn placement(mut self, placement: Placement) -> Self {
        if let Some(hint) = &mut self.hint {
            hint.placement = placement;
        }
        self
    }

    fn command_for(&self, key: &KeyEvent) -> C {
        match self.target {
            Target::Fixed(command) => command,
            Target::Digit(build) => {
                let digit = match key.code {
                    KeyCode::Char(c) => c.to_digit(10).unwrap_or(0),
                    _ => 0,
                };
                build(usize::try_from(digit).unwrap_or(0))
            }
        }
    }
}

/// Resolves `key` against a binding table.
pub fn resolve<C: Copy>(bindings: &[Binding<C>], key: &KeyEvent) -> Option<C> {
    bindings
        .iter()
        .find(|binding| binding.keys.iter().any(|spec| spec.matches(key)))
        .map(|binding| binding.command_for(key))
}

/// All key labels of the first binding producing `command`, joined with `/`.
pub fn keys_for<C: Copy + PartialEq>(bindings: &[Binding<C>], command: C) -> String {
    bindings
        .iter()
        .find(|b| matches!(b.target, Target::Fixed(c) if c == command))
        .map(|b| join_labels(b.keys.iter().map(KeySpec::label)))
        .unwrap_or_default()
}

/// Label of the first key of the binding producing `command`.
pub fn primary_key<C: Copy + PartialEq>(bindings: &[Binding<C>], command: C) -> String {
    bindings
        .iter()
        .find(|b| matches!(b.target, Target::Fixed(c) if c == command))
        .and_then(|b| b.keys.first())
        .map(KeySpec::label)
        .unwrap_or_default()
}

fn join_labels(labels: impl Iterator<Item = String>) -> String {
    let mut seen: Vec<String> = Vec::new();
    for label in labels {
        if !seen.contains(&label) {
            seen.push(label);
        }
    }
    seen.join("/")
}

/// One rendered hint: `keys: label`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HintEntry {
    /// Key label, e.g. `hjkl` or `Esc/Enter/q`.
    pub keys: String,
    /// What the keys do.
    pub label: String,
    /// Emphasis of the key label.
    pub tone: HintTone,
}

/// Derives the hints of a binding table for one placement.
///
/// `toggle_on` reports whether a toggle command is currently active, to pick the label of
/// [`HintLabel::Toggle`] hints.
pub fn hints<C: Copy>(
    bindings: &[Binding<C>],
    placement: Placement,
    toggle_on: impl Fn(C) -> bool,
) -> Vec<HintEntry> {
    let advertised: Vec<(&Binding<C>, Hint)> = bindings
        .iter()
        .filter_map(|b| b.hint.map(|h| (b, h)))
        .filter(|(_, h)| h.placement.shows_in(placement))
        .collect();

    let mut out = Vec::new();
    let mut start = 0;
    while start < advertised.len() {
        let label = advertised[start].1.label;
        let end = advertised[start..]
            .iter()
            .position(|(_, h)| h.label != label)
            .map_or(advertised.len(), |offset| start + offset);
        let group = &advertised[start..end];
        let (first, hint) = group[0];
        let text = match label {
            HintLabel::Text(text) => text,
            HintLabel::Toggle { on, off } => match first.target {
                Target::Fixed(command) if toggle_on(command) => on,
                _ => off,
            },
        };
        out.push(HintEntry {
            keys: group_keys(group),
            label: text.to_string(),
            tone: hint.tone,
        });
        start = end;
    }
    out
}

/// Derived key label of the hint group called `label` (e.g. `S-Tab/Tab/[]` for `Tabs`).
pub fn hint_keys<C: Copy>(bindings: &[Binding<C>], label: &str) -> String {
    hints(bindings, Placement::Both, |_| false)
        .into_iter()
        .chain(hints(bindings, Placement::Footer, |_| false))
        .chain(hints(bindings, Placement::TabBar, |_| false))
        .find(|h| h.label == label)
        .map(|h| h.keys)
        .unwrap_or_default()
}

/// Merges the shown keys of a hint group position by position: single-character labels in the
/// same position are concatenated (`h`,`j`,`k`,`l` → `hjkl`), everything else joined by `/`.
fn group_keys<C: Copy>(group: &[(&Binding<C>, Hint)]) -> String {
    let shown: Vec<&[KeySpec]> = group
        .iter()
        .map(|(b, h)| &b.keys[..h.shown_keys.min(b.keys.len())])
        .collect();
    let positions = shown.iter().map(|keys| keys.len()).max().unwrap_or(0);
    let mut parts = Vec::new();
    for pos in 0..positions {
        let labels: Vec<String> = shown
            .iter()
            .filter_map(|keys| keys.get(pos))
            .map(KeySpec::label)
            .collect();
        let all_single = labels
            .iter()
            .all(|l| l.chars().count() == 1 && display_width(l) == 1);
        if all_single && labels.len() > 1 {
            parts.push(labels.concat());
        } else {
            parts.extend(labels);
        }
    }
    join_labels(parts.into_iter())
}

/// Bindings active in every mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalCommand {
    /// Quit immediately, even from inside a modal or text input.
    ForceQuit,
}

/// Bindings active in every mode, checked first.
pub static GLOBAL: &[Binding<GlobalCommand>] = &[Binding::new(
    &[KeySpec::ctrl('c')],
    GlobalCommand::ForceQuit,
)];

/// Commands of the tile grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardCommand {
    /// Previous tab.
    PrevTab,
    /// Next tab.
    NextTab,
    /// Jump to the tab with this one-based number.
    JumpToTab(usize),
    /// Quit the dashboard.
    Quit,
    /// Move the selection left.
    MoveLeft,
    /// Move the selection down.
    MoveDown,
    /// Move the selection up.
    MoveUp,
    /// Move the selection right.
    MoveRight,
    /// Open the selected session's conversation.
    OpenDetail,
    /// Open the conversation with the message composer.
    ComposeMessage,
    /// Assign the selected tile to a tab group.
    AssignTabGroup,
    /// Create a new tab group.
    NewTabGroup,
    /// Open the factory blueprints modal.
    OpenFactories,
    /// Delete the active tab group (asks first).
    DeleteTabGroup,
    /// Open the "start new session" dialog.
    NewSession,
    /// Focus the terminal running the selected session, or resume it if it is closed.
    SwitchTo,
    /// Open the restart-session dialog (single or all in tab).
    RestartSession,
    /// Open the select-model dialog (single or all in tab).
    SelectModel,
    /// Remove the selected session from the dashboard (asks first).
    Delete,
    /// Show or hide closed sessions.
    ToggleClosed,
    /// Cycle the status filter.
    CycleFilter,
    /// Toggle stable/priority sort.
    ToggleSort,
    /// Toggle showing only sessions created through the app.
    ToggleAppCreated,
    /// Advance the animation frame.
    Refresh,
}

/// Tile grid bindings; table order is hint order.
pub static DASHBOARD: &[Binding<DashboardCommand>] = {
    use DashboardCommand as C;
    use KeySpec as K;
    &[
        Binding::new(
            &[K::key(KeyCode::BackTab), K::ch('['), K::shift(KeyCode::Tab)],
            C::PrevTab,
        )
        .hint("Tabs")
        .show_keys(2)
        .placement(Placement::TabBar),
        Binding::new(
            &[
                K::key(KeyCode::Tab).without(KeyModifiers::SHIFT),
                K::ch(']'),
            ],
            C::NextTab,
        )
        .hint("Tabs")
        .show_keys(2)
        .placement(Placement::TabBar),
        Binding::digit(
            &[K::digits('1', '9').without(KeyModifiers::CONTROL.union(KeyModifiers::ALT))],
            C::JumpToTab,
        )
        .hint("Jump")
        .placement(Placement::TabBar),
        Binding::new(&[K::ch('q'), K::key(KeyCode::Esc)], C::Quit)
            .hint("Quit")
            .show_keys(1),
        Binding::new(&[K::ch('h'), K::key(KeyCode::Left)], C::MoveLeft)
            .hint("Move")
            .show_keys(1),
        Binding::new(&[K::ch('j'), K::key(KeyCode::Down)], C::MoveDown)
            .hint("Move")
            .show_keys(1),
        Binding::new(&[K::ch('k'), K::key(KeyCode::Up)], C::MoveUp)
            .hint("Move")
            .show_keys(1),
        Binding::new(&[K::ch('l'), K::key(KeyCode::Right)], C::MoveRight)
            .hint("Move")
            .show_keys(1),
        Binding::new(&[K::key(KeyCode::Enter), K::ch(' ')], C::OpenDetail)
            .hint("Open")
            .show_keys(1),
        Binding::new(&[K::ch('m'), K::ch('i')], C::ComposeMessage)
            .hint("Msg")
            .show_keys(1),
        Binding::new(&[K::ch('g')], C::AssignTabGroup)
            .hint("Grp")
            .placement(Placement::TabBar),
        Binding::new(&[K::ch('n')], C::NewTabGroup)
            .hint("New")
            .placement(Placement::TabBar),
        Binding::new(&[K::ch('F')], C::OpenFactories)
            .hint("Factory")
            .placement(Placement::TabBar),
        Binding::new(&[K::ch('D')], C::DeleteTabGroup)
            .hint("Del")
            .placement(Placement::TabBar),
        Binding::new(&[K::ch('s')], C::SwitchTo).toggle_hint("Resume", "Switch"),
        Binding::new(&[K::ch('R')], C::RestartSession).hint("Restart"),
        Binding::new(&[K::ch('M')], C::SelectModel).hint("Model"),
        Binding::new(&[K::ch('x')], C::Delete).hint("Delete"),
        Binding::new(&[K::ch('c')], C::ToggleClosed).toggle_hint("Show", "Close"),
        Binding::new(&[K::ch('f')], C::CycleFilter).hint("Filter"),
        Binding::new(&[K::ch('o')], C::ToggleSort).hint("Sort"),
        Binding::new(&[K::ch('a')], C::ToggleAppCreated).toggle_hint("All", "App-only"),
        Binding::new(&[K::ch('+')], C::NewSession).hint("Start"),
        Binding::new(&[K::ch('r')], C::Refresh),
    ]
};

/// Commands of the conversation detail view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailCommand {
    /// Scroll one line down.
    ScrollDown,
    /// Scroll one line up.
    ScrollUp,
    /// Scroll half a page up.
    PageUp,
    /// Scroll half a page down.
    PageDown,
    /// Jump to the first line.
    Top,
    /// Jump to the end and follow new messages.
    Bottom,
    /// Show or hide tool calls.
    ToggleTools,
    /// Open the message composer.
    ComposeMessage,
    /// Focus the session's terminal.
    SwitchTo,
    /// Restart the session.
    RestartSession,
    /// Select a model for the session.
    SelectModel,
    /// Close the detail view.
    Close,
}

/// Detail view bindings; table order is hint order.
pub static DETAIL: &[Binding<DetailCommand>] = {
    use DetailCommand as C;
    use KeySpec as K;
    &[
        Binding::new(&[K::ch('j'), K::key(KeyCode::Down)], C::ScrollDown).hint("Scroll"),
        Binding::new(&[K::ch('k'), K::key(KeyCode::Up)], C::ScrollUp).hint("Scroll"),
        Binding::new(&[K::ch('u'), K::key(KeyCode::PageUp)], C::PageUp)
            .hint("Page")
            .show_keys(1),
        Binding::new(&[K::ch('d'), K::key(KeyCode::PageDown)], C::PageDown)
            .hint("Page")
            .show_keys(1),
        Binding::new(&[K::ch('g'), K::key(KeyCode::Home)], C::Top)
            .hint("Top/Live-End")
            .show_keys(1),
        Binding::new(&[K::ch('G'), K::key(KeyCode::End)], C::Bottom)
            .hint("Top/Live-End")
            .show_keys(1),
        Binding::new(&[K::ch('t')], C::ToggleTools).toggle_hint("Tools(on)", "Tools(off)"),
        Binding::new(&[K::ch('i'), K::ch('m')], C::ComposeMessage)
            .hint("Message")
            .tone(HintTone::Primary),
        Binding::new(&[K::ch('s')], C::SwitchTo).toggle_hint("Resume", "Switch"),
        Binding::new(&[K::ch('R')], C::RestartSession).hint("Restart"),
        Binding::new(&[K::ch('M')], C::SelectModel).hint("Model"),
        Binding::new(
            &[K::key(KeyCode::Esc), K::key(KeyCode::Enter), K::ch('q')],
            C::Close,
        )
        .hint("Close"),
    ]
};

/// Cursor movement and deletion shared by the text inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditCommand {
    /// Delete the character before the cursor.
    DeleteBack,
    /// Delete the character under the cursor.
    DeleteForward,
    /// Move one character left.
    Left,
    /// Move one character right.
    Right,
    /// Move to the previous line.
    Up,
    /// Move to the next line.
    Down,
    /// Move to the start of the line.
    LineStart,
    /// Move to the end of the line.
    LineEnd,
    /// Clear the whole input.
    Clear,
    /// Delete the word before the cursor.
    DeleteWord,
}

/// Commands of the message composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerCommand {
    /// Send the message (or turn a trailing `\` into a newline).
    Submit,
    /// Insert a newline.
    Newline,
    /// Insert four spaces.
    Indent,
    /// Close the composer.
    Cancel,
    /// Edit the text.
    Edit(EditCommand),
}

/// Message composer bindings. Plain characters are inserted when no binding matches.
pub static COMPOSER: &[Binding<ComposerCommand>] = {
    use ComposerCommand as C;
    use EditCommand as E;
    use KeySpec as K;
    &[
        Binding::new(
            &[K::key(KeyCode::Enter).without(KeyModifiers::SHIFT.union(KeyModifiers::ALT))],
            C::Submit,
        )
        .hint("Send")
        .tone(HintTone::Primary),
        Binding::new(
            &[
                K::ctrl('j'),
                K::shift(KeyCode::Enter),
                K::alt(KeyCode::Enter),
            ],
            C::Newline,
        )
        .hint("Newline (or \\+Enter)")
        .show_keys(1),
        Binding::new(&[K::ctrl('u')], C::Edit(E::Clear)).hint("Clear"),
        Binding::new(&[K::key(KeyCode::Esc)], C::Cancel).hint("Cancel"),
        Binding::new(&[K::key(KeyCode::Backspace)], C::Edit(E::DeleteBack)),
        Binding::new(&[K::key(KeyCode::Delete)], C::Edit(E::DeleteForward)),
        Binding::new(&[K::key(KeyCode::Left)], C::Edit(E::Left)),
        Binding::new(&[K::key(KeyCode::Right)], C::Edit(E::Right)),
        Binding::new(&[K::key(KeyCode::Up)], C::Edit(E::Up)),
        Binding::new(&[K::key(KeyCode::Down)], C::Edit(E::Down)),
        Binding::new(
            &[K::key(KeyCode::Home), K::ctrl('a')],
            C::Edit(E::LineStart),
        ),
        Binding::new(&[K::key(KeyCode::End), K::ctrl('e')], C::Edit(E::LineEnd)),
        Binding::new(&[K::ctrl('w')], C::Edit(E::DeleteWord)),
        Binding::new(&[K::key(KeyCode::Tab)], C::Indent),
    ]
};

/// Commands of the delete confirmation dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmCommand {
    /// Remove the session.
    Confirm,
    /// Keep the session.
    Cancel,
}

/// Delete confirmation bindings.
pub static CONFIRM_DELETE: &[Binding<ConfirmCommand>] = {
    use ConfirmCommand as C;
    use KeySpec as K;
    &[
        Binding::new(&[K::any_case('y'), K::key(KeyCode::Enter)], C::Confirm)
            .hint("Confirm")
            .tone(HintTone::Danger),
        Binding::new(
            &[K::any_case('n'), K::key(KeyCode::Esc), K::ch('q')],
            C::Cancel,
        )
        .hint("Cancel"),
    ]
};

/// Commands of the assign-to-tab-group picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignCommand {
    /// Highlight the next option.
    SelectNext,
    /// Highlight the previous option.
    SelectPrev,
    /// Apply the highlighted option.
    Apply,
    /// Create a new tab group and assign the tile to it.
    NewTabGroup,
    /// Delete the highlighted tab group.
    DeleteTabGroup,
    /// Close the picker.
    Cancel,
    /// Remove the tile from its tab group.
    Unassign,
    /// Assign the tile to the tab group with this one-based number.
    AssignNumber(usize),
}

/// Assign-to-tab-group picker bindings.
pub static ASSIGN_TAB_GROUP: &[Binding<AssignCommand>] = {
    use AssignCommand as C;
    use KeySpec as K;
    &[
        Binding::new(&[K::ch('j'), K::key(KeyCode::Down)], C::SelectNext).hint("Select"),
        Binding::new(&[K::ch('k'), K::key(KeyCode::Up)], C::SelectPrev).hint("Select"),
        Binding::new(&[K::key(KeyCode::Enter), K::ch(' ')], C::Apply)
            .hint("Apply")
            .show_keys(1)
            .tone(HintTone::Primary),
        Binding::new(&[K::ch('n')], C::NewTabGroup).hint("New"),
        Binding::new(
            &[
                K::ch('D'),
                K::key(KeyCode::Delete),
                K::key(KeyCode::Backspace),
            ],
            C::DeleteTabGroup,
        )
        .hint("Del")
        .show_keys(1),
        Binding::new(&[K::key(KeyCode::Esc), K::ch('q')], C::Cancel)
            .hint("Cancel")
            .show_keys(1),
        Binding::new(&[K::ch('0'), K::ch('u')], C::Unassign),
        Binding::digit(&[K::digits('1', '9')], C::AssignNumber),
    ]
};

/// Commands of the new-tab-group dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewTabGroupCommand {
    /// Create the tab group (and optionally start its control plane).
    Create,
    /// Focus the next field.
    NextField,
    /// Focus the previous field.
    PrevField,
    /// Close the dialog.
    Cancel,
    /// Edit the focused text field (or toggle/cycle the focused control).
    Edit(EditCommand),
}

/// New-tab-group dialog bindings. Plain characters are inserted when no binding matches.
pub static NEW_TAB_GROUP: &[Binding<NewTabGroupCommand>] = {
    use EditCommand as E;
    use KeySpec as K;
    use NewTabGroupCommand as C;
    &[
        Binding::new(&[K::key(KeyCode::Enter)], C::Create)
            .hint("Create")
            .tone(HintTone::Primary),
        Binding::new(
            &[
                K::key(KeyCode::Tab).without(KeyModifiers::SHIFT),
                K::key(KeyCode::Down),
            ],
            C::NextField,
        )
        .hint("Field")
        .show_keys(1),
        Binding::new(
            &[
                K::key(KeyCode::BackTab),
                K::shift(KeyCode::Tab),
                K::key(KeyCode::Up),
            ],
            C::PrevField,
        ),
        Binding::new(&[K::key(KeyCode::Esc)], C::Cancel).hint("Cancel"),
        Binding::new(&[K::key(KeyCode::Backspace)], C::Edit(E::DeleteBack)),
        Binding::new(&[K::key(KeyCode::Delete)], C::Edit(E::DeleteForward)),
        Binding::new(&[K::key(KeyCode::Left)], C::Edit(E::Left)),
        Binding::new(&[K::key(KeyCode::Right)], C::Edit(E::Right)),
        Binding::new(
            &[K::key(KeyCode::Home), K::ctrl('a')],
            C::Edit(E::LineStart),
        ),
        Binding::new(&[K::key(KeyCode::End), K::ctrl('e')], C::Edit(E::LineEnd)),
        Binding::new(&[K::ctrl('u')], C::Edit(E::Clear)),
        Binding::new(&[K::ctrl('w')], C::Edit(E::DeleteWord)),
    ]
};

/// Commands of the "restart session" / "select model" dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelActionCommand {
    /// Execute the restart or model change.
    Submit,
    /// Focus the next field (or cycle scope/mode).
    NextField,
    /// Focus the previous field.
    PrevField,
    /// Highlight the next model in the list.
    SelectNext,
    /// Highlight the previous model in the list.
    SelectPrev,
    /// Close the dialog.
    Cancel,
    /// Edit the custom model input (or step the effort, scope or mode when focused).
    Edit(EditCommand),
}

/// Restart-session dialog bindings.
pub static RESTART_SESSION: &[Binding<ModelActionCommand>] = {
    use EditCommand as E;
    use KeySpec as K;
    use ModelActionCommand as C;
    &[
        Binding::new(&[K::key(KeyCode::Enter)], C::Submit)
            .hint("Restart")
            .tone(HintTone::Primary),
        Binding::new(
            &[K::key(KeyCode::Tab).without(KeyModifiers::SHIFT)],
            C::NextField,
        )
        .hint("Field"),
        Binding::new(
            &[K::key(KeyCode::BackTab), K::shift(KeyCode::Tab)],
            C::PrevField,
        ),
        Binding::new(&[K::key(KeyCode::Down)], C::SelectNext).hint("Select"),
        Binding::new(&[K::key(KeyCode::Up)], C::SelectPrev),
        Binding::new(&[K::key(KeyCode::Esc)], C::Cancel).hint("Cancel"),
        Binding::new(&[K::key(KeyCode::Backspace)], C::Edit(E::DeleteBack)),
        Binding::new(&[K::key(KeyCode::Delete)], C::Edit(E::DeleteForward)),
        Binding::new(&[K::key(KeyCode::Left)], C::Edit(E::Left)).hint("Change"),
        Binding::new(&[K::key(KeyCode::Right)], C::Edit(E::Right)).hint("Change"),
        Binding::new(
            &[K::key(KeyCode::Home), K::ctrl('a')],
            C::Edit(E::LineStart),
        ),
        Binding::new(&[K::key(KeyCode::End), K::ctrl('e')], C::Edit(E::LineEnd)),
        Binding::new(&[K::ctrl('u')], C::Edit(E::Clear)),
        Binding::new(&[K::ctrl('w')], C::Edit(E::DeleteWord)),
    ]
};

/// Select-model dialog bindings.
pub static SELECT_MODEL: &[Binding<ModelActionCommand>] = {
    use EditCommand as E;
    use KeySpec as K;
    use ModelActionCommand as C;
    &[
        Binding::new(&[K::key(KeyCode::Enter)], C::Submit)
            .hint("Apply")
            .tone(HintTone::Primary),
        Binding::new(
            &[K::key(KeyCode::Tab).without(KeyModifiers::SHIFT)],
            C::NextField,
        )
        .hint("Field"),
        Binding::new(
            &[K::key(KeyCode::BackTab), K::shift(KeyCode::Tab)],
            C::PrevField,
        ),
        Binding::new(&[K::key(KeyCode::Down)], C::SelectNext).hint("Select"),
        Binding::new(&[K::key(KeyCode::Up)], C::SelectPrev),
        Binding::new(&[K::key(KeyCode::Esc)], C::Cancel).hint("Cancel"),
        Binding::new(&[K::key(KeyCode::Backspace)], C::Edit(E::DeleteBack)),
        Binding::new(&[K::key(KeyCode::Delete)], C::Edit(E::DeleteForward)),
        Binding::new(&[K::key(KeyCode::Left)], C::Edit(E::Left)).hint("Change"),
        Binding::new(&[K::key(KeyCode::Right)], C::Edit(E::Right)).hint("Change"),
        Binding::new(
            &[K::key(KeyCode::Home), K::ctrl('a')],
            C::Edit(E::LineStart),
        ),
        Binding::new(&[K::key(KeyCode::End), K::ctrl('e')], C::Edit(E::LineEnd)),
        Binding::new(&[K::ctrl('u')], C::Edit(E::Clear)),
        Binding::new(&[K::ctrl('w')], C::Edit(E::DeleteWord)),
    ]
};

/// Commands of the "start new session" dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewSessionCommand {
    /// Start the session.
    Submit,
    /// Focus the next field.
    NextField,
    /// Focus the previous field.
    PrevField,
    /// Close the dialog.
    Cancel,
    /// Edit the active text field (or cycle the agent when the Agent field is focused).
    Edit(EditCommand),
}

/// Start-new-session dialog bindings. Plain characters go to the focused input (or select an
/// agent when the Agent field has focus).
pub static NEW_SESSION: &[Binding<NewSessionCommand>] = {
    use EditCommand as E;
    use KeySpec as K;
    use NewSessionCommand as C;
    &[
        Binding::new(&[K::key(KeyCode::Enter)], C::Submit)
            .hint("Start")
            .tone(HintTone::Primary),
        Binding::new(
            &[
                K::key(KeyCode::Tab).without(KeyModifiers::SHIFT),
                K::key(KeyCode::Down),
            ],
            C::NextField,
        )
        .hint("Field")
        .show_keys(1),
        Binding::new(
            &[
                K::key(KeyCode::BackTab),
                K::shift(KeyCode::Tab),
                K::key(KeyCode::Up),
            ],
            C::PrevField,
        ),
        Binding::new(&[K::key(KeyCode::Esc)], C::Cancel).hint("Cancel"),
        Binding::new(&[K::key(KeyCode::Backspace)], C::Edit(E::DeleteBack)),
        Binding::new(&[K::key(KeyCode::Delete)], C::Edit(E::DeleteForward)),
        Binding::new(&[K::key(KeyCode::Left)], C::Edit(E::Left)),
        Binding::new(&[K::key(KeyCode::Right)], C::Edit(E::Right)),
        Binding::new(
            &[K::key(KeyCode::Home), K::ctrl('a')],
            C::Edit(E::LineStart),
        ),
        Binding::new(&[K::key(KeyCode::End), K::ctrl('e')], C::Edit(E::LineEnd)),
        Binding::new(&[K::ctrl('u')], C::Edit(E::Clear)),
        Binding::new(&[K::ctrl('w')], C::Edit(E::DeleteWord)),
    ]
};

/// Commands of the factory blueprints list view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactoryListCommand {
    /// Highlight the next row.
    SelectNext,
    /// Highlight the previous row.
    SelectPrev,
    /// Start a factory from the highlighted blueprint, or what the highlighted factory is missing.
    Start,
    /// Create a new blueprint.
    NewBlueprint,
    /// Edit the highlighted blueprint.
    EditBlueprint,
    /// Export the highlighted blueprint as JSON.
    ExportBlueprint,
    /// Import a blueprint from a JSON file.
    ImportBlueprint,
    /// Delete the highlighted blueprint.
    DeleteBlueprint,
    /// Close the modal.
    Close,
}

/// Factory blueprints list bindings.
pub static FACTORY_LIST: &[Binding<FactoryListCommand>] = {
    use FactoryListCommand as C;
    use KeySpec as K;
    &[
        Binding::new(&[K::ch('j'), K::key(KeyCode::Down)], C::SelectNext).hint("Select"),
        Binding::new(&[K::ch('k'), K::key(KeyCode::Up)], C::SelectPrev).hint("Select"),
        Binding::new(&[K::key(KeyCode::Enter), K::ch('s')], C::Start)
            .hint("Start")
            .show_keys(1)
            .tone(HintTone::Primary),
        Binding::new(&[K::ch('n')], C::NewBlueprint).hint("New"),
        Binding::new(&[K::ch('e')], C::EditBlueprint).hint("Edit"),
        Binding::new(&[K::ch('E')], C::ExportBlueprint).hint("Export"),
        Binding::new(&[K::ch('I')], C::ImportBlueprint).hint("Import"),
        Binding::new(
            &[
                K::ch('D'),
                K::ch('x'),
                K::key(KeyCode::Delete),
                K::key(KeyCode::Backspace),
            ],
            C::DeleteBlueprint,
        )
        .hint("Del")
        .show_keys(1),
        Binding::new(&[K::key(KeyCode::Esc), K::ch('q')], C::Close)
            .hint("Close")
            .show_keys(1),
    ]
};

/// Commands of the dialog that starts another factory from a blueprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewFactoryCommand {
    /// Start the factory.
    Start,
    /// Focus the other input.
    SwitchField,
    /// Return to where the dialog was opened.
    Back,
    /// Edit the focused input.
    Edit(EditCommand),
}

/// Bindings of the dialog that starts another factory from a blueprint.
pub static NEW_FACTORY: &[Binding<NewFactoryCommand>] = {
    use EditCommand as E;
    use KeySpec as K;
    use NewFactoryCommand as C;
    &[
        Binding::new(&[K::key(KeyCode::Enter)], C::Start)
            .hint("Start")
            .tone(HintTone::Primary),
        Binding::new(
            &[
                K::key(KeyCode::Tab),
                K::key(KeyCode::BackTab),
                K::key(KeyCode::Up),
                K::key(KeyCode::Down),
            ],
            C::SwitchField,
        )
        .hint("Field")
        .show_keys(1),
        Binding::new(&[K::key(KeyCode::Esc)], C::Back).hint("Back"),
        Binding::new(&[K::key(KeyCode::Backspace)], C::Edit(E::DeleteBack)),
        Binding::new(&[K::key(KeyCode::Delete)], C::Edit(E::DeleteForward)),
        Binding::new(&[K::key(KeyCode::Left)], C::Edit(E::Left)),
        Binding::new(&[K::key(KeyCode::Right)], C::Edit(E::Right)),
        Binding::new(
            &[K::key(KeyCode::Home), K::ctrl('a')],
            C::Edit(E::LineStart),
        ),
        Binding::new(&[K::key(KeyCode::End), K::ctrl('e')], C::Edit(E::LineEnd)),
        Binding::new(&[K::ctrl('u')], C::Edit(E::Clear)),
        Binding::new(&[K::ctrl('w')], C::Edit(E::DeleteWord)),
    ]
};

/// Commands of the dialog that exports or imports a blueprint JSON file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlueprintFileCommand {
    /// Submit the export or import.
    Submit,
    /// Focus the other input (import only).
    SwitchField,
    /// Return to the factory list.
    Back,
    /// Edit the focused input.
    Edit(EditCommand),
}

/// Bindings of the blueprint export/import dialog.
pub static BLUEPRINT_FILE: &[Binding<BlueprintFileCommand>] = {
    use BlueprintFileCommand as C;
    use EditCommand as E;
    use KeySpec as K;
    &[
        Binding::new(&[K::key(KeyCode::Enter)], C::Submit)
            .toggle_hint("Import", "Export")
            .tone(HintTone::Primary),
        Binding::new(
            &[
                K::key(KeyCode::Tab),
                K::key(KeyCode::BackTab),
                K::key(KeyCode::Up),
                K::key(KeyCode::Down),
            ],
            C::SwitchField,
        )
        .hint("Field")
        .show_keys(1),
        Binding::new(&[K::key(KeyCode::Esc)], C::Back).hint("Back"),
        Binding::new(&[K::key(KeyCode::Backspace)], C::Edit(E::DeleteBack)),
        Binding::new(&[K::key(KeyCode::Delete)], C::Edit(E::DeleteForward)),
        Binding::new(&[K::key(KeyCode::Left)], C::Edit(E::Left)),
        Binding::new(&[K::key(KeyCode::Right)], C::Edit(E::Right)),
        Binding::new(
            &[K::key(KeyCode::Home), K::ctrl('a')],
            C::Edit(E::LineStart),
        ),
        Binding::new(&[K::key(KeyCode::End), K::ctrl('e')], C::Edit(E::LineEnd)),
        Binding::new(&[K::ctrl('u')], C::Edit(E::Clear)),
        Binding::new(&[K::ctrl('w')], C::Edit(E::DeleteWord)),
    ]
};

/// Commands of the factory blueprint editor view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlueprintEditorCommand {
    /// Focus the next field.
    NextField,
    /// Focus the previous field.
    PrevField,
    /// Save the blueprint without starting it.
    Save,
    /// Save the blueprint and start the factory.
    SaveAndStart,
    /// Activate the focused field or button.
    Activate,
    /// Add a new unit to the blueprint.
    AddUnit,
    /// Remove the highlighted unit.
    DeleteUnit,
    /// Return to the blueprint list.
    Cancel,
    /// Edit the active text input or move list selection.
    Edit(EditCommand),
}

/// Factory blueprint editor bindings.
pub static FACTORY_BLUEPRINT: &[Binding<BlueprintEditorCommand>] = {
    use BlueprintEditorCommand as C;
    use EditCommand as E;
    use KeySpec as K;
    &[
        Binding::new(&[K::ctrl('s')], C::Save)
            .hint("Save")
            .tone(HintTone::Primary),
        Binding::new(&[K::ctrl('r')], C::SaveAndStart).hint("Start"),
        Binding::new(
            &[K::key(KeyCode::Tab).without(KeyModifiers::SHIFT)],
            C::NextField,
        )
        .hint("Field"),
        Binding::new(
            &[K::key(KeyCode::BackTab), K::shift(KeyCode::Tab)],
            C::PrevField,
        ),
        Binding::new(&[K::key(KeyCode::Enter)], C::Activate),
        Binding::new(&[K::ctrl('a')], C::AddUnit).hint("Add Unit"),
        Binding::new(&[K::ctrl('d')], C::DeleteUnit),
        Binding::new(&[K::key(KeyCode::Esc)], C::Cancel).hint("Back"),
        Binding::new(&[K::key(KeyCode::Backspace)], C::Edit(E::DeleteBack)),
        Binding::new(&[K::key(KeyCode::Delete)], C::Edit(E::DeleteForward)),
        Binding::new(&[K::key(KeyCode::Left)], C::Edit(E::Left)),
        Binding::new(&[K::key(KeyCode::Right)], C::Edit(E::Right)),
        Binding::new(&[K::key(KeyCode::Up)], C::Edit(E::Up)),
        Binding::new(&[K::key(KeyCode::Down)], C::Edit(E::Down)),
        Binding::new(&[K::key(KeyCode::Home)], C::Edit(E::LineStart)),
        Binding::new(&[K::key(KeyCode::End), K::ctrl('e')], C::Edit(E::LineEnd)),
        Binding::new(&[K::ctrl('u')], C::Edit(E::Clear)),
        Binding::new(&[K::ctrl('w')], C::Edit(E::DeleteWord)),
    ]
};

/// Commands of the factory unit editor view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitEditorCommand {
    /// Focus the next field.
    NextField,
    /// Focus the previous field.
    PrevField,
    /// Save the unit back into the blueprint.
    Save,
    /// Activate the focused field (attach doc, toggle checkbox, save button).
    Activate,
    /// Insert a newline in the multi-line role description.
    Newline,
    /// Remove the highlighted attached document.
    RemoveDoc,
    /// Cancel editing the unit.
    Cancel,
    /// Edit the active text input or move list selection.
    Edit(EditCommand),
}

/// Factory unit editor bindings.
pub static FACTORY_UNIT: &[Binding<UnitEditorCommand>] = {
    use EditCommand as E;
    use KeySpec as K;
    use UnitEditorCommand as C;
    &[
        Binding::new(&[K::ctrl('s')], C::Save)
            .hint("Save Unit")
            .tone(HintTone::Primary),
        Binding::new(
            &[K::key(KeyCode::Tab).without(KeyModifiers::SHIFT)],
            C::NextField,
        )
        .hint("Field"),
        Binding::new(
            &[K::key(KeyCode::BackTab), K::shift(KeyCode::Tab)],
            C::PrevField,
        ),
        Binding::new(
            &[K::key(KeyCode::Enter).without(KeyModifiers::SHIFT.union(KeyModifiers::ALT))],
            C::Activate,
        ),
        Binding::new(
            &[
                K::ctrl('j'),
                K::shift(KeyCode::Enter),
                K::alt(KeyCode::Enter),
            ],
            C::Newline,
        ),
        Binding::new(&[K::ctrl('d')], C::RemoveDoc),
        Binding::new(&[K::key(KeyCode::Esc)], C::Cancel).hint("Cancel"),
        Binding::new(&[K::key(KeyCode::Backspace)], C::Edit(E::DeleteBack)),
        Binding::new(&[K::key(KeyCode::Delete)], C::Edit(E::DeleteForward)),
        Binding::new(&[K::key(KeyCode::Left)], C::Edit(E::Left)),
        Binding::new(&[K::key(KeyCode::Right)], C::Edit(E::Right)),
        Binding::new(&[K::key(KeyCode::Up)], C::Edit(E::Up)),
        Binding::new(&[K::key(KeyCode::Down)], C::Edit(E::Down)),
        Binding::new(
            &[K::key(KeyCode::Home), K::ctrl('a')],
            C::Edit(E::LineStart),
        ),
        Binding::new(&[K::key(KeyCode::End), K::ctrl('e')], C::Edit(E::LineEnd)),
        Binding::new(&[K::ctrl('u')], C::Edit(E::Clear)),
        Binding::new(&[K::ctrl('w')], C::Edit(E::DeleteWord)),
    ]
};

/// Whether `key` is a printable character typed without `Ctrl`/`Alt` (text-input fallback).
pub fn typed_char(key: &KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(ch)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && !ch.is_control() =>
        {
            Some(ch)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    fn ev(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn plain(code: KeyCode) -> KeyEvent {
        ev(code, KeyModifiers::NONE)
    }

    fn render(entries: &[HintEntry]) -> String {
        entries
            .iter()
            .map(|h| format!("{}: {}", h.keys, h.label))
            .collect::<Vec<_>>()
            .join(" • ")
    }

    /// Every key event a test sweeps over: printable ASCII and special keys under each
    /// modifier combination.
    fn all_key_events() -> Vec<KeyEvent> {
        let mut codes: Vec<KeyCode> = (' '..='~').map(KeyCode::Char).collect();
        codes.extend([
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Backspace,
            KeyCode::Delete,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::PageUp,
            KeyCode::PageDown,
        ]);
        let mods = [
            KeyModifiers::NONE,
            KeyModifiers::SHIFT,
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ];
        codes
            .iter()
            .flat_map(|&code| mods.iter().map(move |&m| ev(code, m)))
            .collect()
    }

    fn assert_unambiguous<C: Copy>(table: &[Binding<C>]) {
        for key in all_key_events() {
            let matching = table
                .iter()
                .filter(|b| b.keys.iter().any(|k| k.matches(&key)))
                .count();
            assert!(matching <= 1, "{key:?} matches {matching} bindings");
        }
    }

    #[test]
    fn global_table_is_unambiguous() {
        assert_unambiguous(GLOBAL);
    }

    #[test]
    fn dashboard_table_is_unambiguous() {
        assert_unambiguous(DASHBOARD);
    }

    #[test]
    fn detail_table_is_unambiguous() {
        assert_unambiguous(DETAIL);
    }

    #[test]
    fn composer_table_is_unambiguous() {
        assert_unambiguous(COMPOSER);
    }

    #[test]
    fn confirm_delete_table_is_unambiguous() {
        assert_unambiguous(CONFIRM_DELETE);
    }

    #[test]
    fn assign_group_table_is_unambiguous() {
        assert_unambiguous(ASSIGN_TAB_GROUP);
    }

    #[test]
    fn new_group_table_is_unambiguous() {
        assert_unambiguous(NEW_TAB_GROUP);
    }

    #[test]
    fn factory_tables_are_unambiguous() {
        assert_unambiguous(FACTORY_LIST);
        assert_unambiguous(NEW_FACTORY);
        assert_unambiguous(BLUEPRINT_FILE);
        assert_unambiguous(FACTORY_BLUEPRINT);
        assert_unambiguous(FACTORY_UNIT);
    }

    #[test]
    fn ctrl_c_is_force_quit() {
        let key = ev(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(resolve(GLOBAL, &key), Some(GlobalCommand::ForceQuit));
        assert_eq!(resolve(GLOBAL, &plain(KeyCode::Char('c'))), None);
    }

    #[rstest]
    #[case::q_quits(plain(KeyCode::Char('q')), Some(DashboardCommand::Quit))]
    #[case::esc_quits(plain(KeyCode::Esc), Some(DashboardCommand::Quit))]
    #[case::shift_tab_is_prev(
        ev(KeyCode::Tab, KeyModifiers::SHIFT),
        Some(DashboardCommand::PrevTab)
    )]
    #[case::backtab_is_prev(
        ev(KeyCode::BackTab, KeyModifiers::SHIFT),
        Some(DashboardCommand::PrevTab)
    )]
    #[case::tab_is_next(plain(KeyCode::Tab), Some(DashboardCommand::NextTab))]
    #[case::digit_jumps(plain(KeyCode::Char('4')), Some(DashboardCommand::JumpToTab(4)))]
    #[case::ctrl_digit_ignored(ev(KeyCode::Char('4'), KeyModifiers::CONTROL), None)]
    #[case::zero_ignored(plain(KeyCode::Char('0')), None)]
    #[case::arrow_moves(plain(KeyCode::Left), Some(DashboardCommand::MoveLeft))]
    #[case::space_opens(plain(KeyCode::Char(' ')), Some(DashboardCommand::OpenDetail))]
    #[case::i_composes(plain(KeyCode::Char('i')), Some(DashboardCommand::ComposeMessage))]
    #[case::x_deletes_session(plain(KeyCode::Char('x')), Some(DashboardCommand::Delete))]
    #[case::d_is_unbound_on_dashboard(plain(KeyCode::Char('d')), None)]
    #[case::upper_d_deletes_group(
        ev(KeyCode::Char('D'), KeyModifiers::SHIFT),
        Some(DashboardCommand::DeleteTabGroup)
    )]
    #[case::unbound(plain(KeyCode::Char('z')), None)]
    fn dashboard_resolution(#[case] key: KeyEvent, #[case] expected: Option<DashboardCommand>) {
        assert_eq!(resolve(DASHBOARD, &key), expected);
    }

    #[rstest]
    #[case::enter_submits(plain(KeyCode::Enter), Some(ComposerCommand::Submit))]
    #[case::ctrl_enter_submits(
        ev(KeyCode::Enter, KeyModifiers::CONTROL),
        Some(ComposerCommand::Submit)
    )]
    #[case::shift_enter_newline(
        ev(KeyCode::Enter, KeyModifiers::SHIFT),
        Some(ComposerCommand::Newline)
    )]
    #[case::alt_enter_newline(
        ev(KeyCode::Enter, KeyModifiers::ALT),
        Some(ComposerCommand::Newline)
    )]
    #[case::ctrl_j_newline(
        ev(KeyCode::Char('j'), KeyModifiers::CONTROL),
        Some(ComposerCommand::Newline)
    )]
    #[case::plain_j_is_text(plain(KeyCode::Char('j')), None)]
    #[case::ctrl_a_line_start(
        ev(KeyCode::Char('a'), KeyModifiers::CONTROL),
        Some(ComposerCommand::Edit(EditCommand::LineStart))
    )]
    #[case::tab_indents(plain(KeyCode::Tab), Some(ComposerCommand::Indent))]
    fn composer_resolution(#[case] key: KeyEvent, #[case] expected: Option<ComposerCommand>) {
        assert_eq!(resolve(COMPOSER, &key), expected);
    }

    #[rstest]
    #[case::upper_y(plain(KeyCode::Char('Y')), Some(ConfirmCommand::Confirm))]
    #[case::enter(plain(KeyCode::Enter), Some(ConfirmCommand::Confirm))]
    #[case::upper_n(plain(KeyCode::Char('N')), Some(ConfirmCommand::Cancel))]
    #[case::q(plain(KeyCode::Char('q')), Some(ConfirmCommand::Cancel))]
    #[case::other(plain(KeyCode::Right), None)]
    fn confirm_resolution(#[case] key: KeyEvent, #[case] expected: Option<ConfirmCommand>) {
        assert_eq!(resolve(CONFIRM_DELETE, &key), expected);
    }

    #[rstest]
    #[case::digit(plain(KeyCode::Char('2')), Some(AssignCommand::AssignNumber(2)))]
    #[case::zero_unassigns(plain(KeyCode::Char('0')), Some(AssignCommand::Unassign))]
    #[case::backspace_deletes(plain(KeyCode::Backspace), Some(AssignCommand::DeleteTabGroup))]
    fn assign_resolution(#[case] key: KeyEvent, #[case] expected: Option<AssignCommand>) {
        assert_eq!(resolve(ASSIGN_TAB_GROUP, &key), expected);
    }

    #[test]
    fn footer_hints_match_the_dashboard_bindings() {
        let footer = render(&hints(DASHBOARD, Placement::Footer, |_| false));
        assert_eq!(
            footer,
            "q: Quit • hjkl: Move • Enter: Open • m: Msg • s: Switch • R: Restart • M: Model • \
             x: Delete • c: Close • f: Filter • o: Sort • a: App-only • +: Start"
        );
    }

    #[test]
    fn toggle_hint_follows_state() {
        let footer = render(&hints(DASHBOARD, Placement::Footer, |c| {
            c == DashboardCommand::ToggleClosed
        }));
        assert!(footer.contains("c: Show"));
        let footer = render(&hints(DASHBOARD, Placement::Footer, |c| {
            c == DashboardCommand::ToggleAppCreated
        }));
        assert!(footer.contains("a: All") && footer.contains("c: Close"));
        let footer = render(&hints(DASHBOARD, Placement::Footer, |c| {
            c == DashboardCommand::SwitchTo
        }));
        assert!(footer.contains("s: Resume") && footer.contains("c: Close"));
    }

    #[test]
    fn tab_bar_hints_cover_tab_navigation_and_groups() {
        let tab_bar = render(&hints(DASHBOARD, Placement::TabBar, |_| false));
        assert_eq!(
            tab_bar,
            "S-Tab/Tab/[]: Tabs • 1-9: Jump • g: Grp • n: New • F: Factory • D: Del"
        );
    }

    #[test]
    fn detail_hints() {
        let detail = render(&hints(DETAIL, Placement::Footer, |_| true));
        assert_eq!(
            detail,
            "jk/↓↑: Scroll • ud: Page • gG: Top/Live-End • t: Tools(on) • i/m: Message • \
             s: Resume • R: Restart • M: Model • Esc/Enter/q: Close"
        );
        let detail = render(&hints(DETAIL, Placement::Footer, |_| false));
        assert!(detail.contains("t: Tools(off)") && detail.contains("s: Switch"));
    }

    #[test]
    fn composer_hints() {
        let composer = render(&hints(COMPOSER, Placement::Footer, |_| false));
        assert_eq!(
            composer,
            "Enter: Send • Ctrl+J: Newline (or \\+Enter) • Ctrl+U: Clear • Esc: Cancel"
        );
    }

    #[test]
    fn modal_hints() {
        assert_eq!(
            render(&hints(CONFIRM_DELETE, Placement::Footer, |_| false)),
            "y/Enter: Confirm • n/Esc/q: Cancel"
        );
        assert_eq!(
            render(&hints(ASSIGN_TAB_GROUP, Placement::Footer, |_| false)),
            "jk/↓↑: Select • Enter: Apply • n: New • D: Del • Esc: Cancel"
        );
        assert_eq!(
            render(&hints(NEW_TAB_GROUP, Placement::Footer, |_| false)),
            "Enter: Create • Tab: Field • Esc: Cancel"
        );
    }

    #[test]
    fn keys_lookup_helpers() {
        assert_eq!(keys_for(ASSIGN_TAB_GROUP, AssignCommand::Unassign), "0/u");
        assert_eq!(primary_key(COMPOSER, ComposerCommand::Newline), "Ctrl+J");
        assert_eq!(hint_keys(DASHBOARD, "Tabs"), "S-Tab/Tab/[]");
        assert_eq!(hint_keys(DASHBOARD, "missing"), "");
    }

    #[rstest]
    #[case::space(KeySpec::ch(' '), "Space")]
    #[case::ctrl(KeySpec::ctrl('u'), "Ctrl+U")]
    #[case::shift_tab(KeySpec::shift(KeyCode::Tab), "S-Tab")]
    #[case::shift_enter(KeySpec::shift(KeyCode::Enter), "Shift+Enter")]
    #[case::alt_enter(KeySpec::alt(KeyCode::Enter), "Alt+Enter")]
    #[case::any_case(KeySpec::any_case('Y'), "y")]
    #[case::digits(KeySpec::digits('1', '9'), "1-9")]
    #[case::page_down(KeySpec::key(KeyCode::PageDown), "PgDn")]
    fn key_labels(#[case] spec: KeySpec, #[case] expected: &str) {
        assert_eq!(spec.label(), expected);
    }

    #[test]
    fn typed_char_ignores_chords_and_control_characters() {
        assert_eq!(typed_char(&plain(KeyCode::Char('x'))), Some('x'));
        assert_eq!(
            typed_char(&ev(KeyCode::Char('X'), KeyModifiers::SHIFT)),
            Some('X')
        );
        assert_eq!(
            typed_char(&ev(KeyCode::Char('x'), KeyModifiers::CONTROL)),
            None
        );
        assert_eq!(typed_char(&ev(KeyCode::Char('x'), KeyModifiers::ALT)), None);
        assert_eq!(typed_char(&plain(KeyCode::Enter)), None);
    }
}
