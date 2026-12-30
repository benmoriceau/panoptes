//! Hints: how a binding is advertised, and the text derived from a binding table for the footer,
//! the tab bar, the dialogs and prose.

use super::binding::{Binding, Target};
use super::chord::KeySpec;
use crate::text::display_width;
use crate::tui::theme::HintTone;

/// Where a dashboard hint is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// The footer (and the hint line of modals, which only have one place).
    Footer,
    /// The tab bar's trailing hint area.
    TabBar,
    /// Both the footer and the tab bar.
    Both,
    /// The line that shows the active search.
    SearchBar,
    /// After an error, in the footer or in the detail view.
    Message,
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
    /// Whether the hint stays when there is no room for all of them.
    pub pinned: bool,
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
    /// Whether the hint stays when there is no room for all of them.
    pub pinned: bool,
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
            pinned: hint.pinned,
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

/// Key label of a hint group: the keys it shows, merged.
fn group_keys<C: Copy>(group: &[(&Binding<C>, Hint)]) -> String {
    let shown: Vec<&[KeySpec]> = group
        .iter()
        .map(|(b, h)| &b.keys[..h.shown_keys.min(b.keys.len())])
        .collect();
    merged_label(&shown)
}

/// Merges the keys of several bindings position by position: single-character labels in the
/// same position are concatenated (`h`,`j`,`k`,`l` → `hjkl`), everything else joined by `/`.
pub fn merged_label(shown: &[&[KeySpec]]) -> String {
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
