//! Colours, status icons and palettes shared by every widget.
//!
//! Widgets never name a [`Color`] directly: they ask the [`Theme`] for a semantic colour
//! (`accent`, `danger`, a status colour, a group badge colour…), so the whole look can be
//! changed in one place.

use crate::format::StatusKind;
use panoptes_dash_protocol::SessionSnapshot;
use ratatui::style::{Color, Modifier, Style};

/// Braille spinner frames used to animate `working` sessions.
pub const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Returns the spinner glyph for an animation frame counter (wraps around).
pub fn spinner(frame: usize) -> &'static str {
    SPINNER_FRAMES[frame % SPINNER_FRAMES.len()]
}

/// Colour and icon for one session status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusStyle {
    /// Foreground colour used for the badge, tile border and counters.
    pub color: Color,
    /// Static icon (`◆`, `⚙`, `◷`, `●`, `○`, `?`); `working` badges replace it with the spinner.
    pub icon: &'static str,
}

/// Emphasis of a key hint, mapped to a colour by [`Theme::hint_key_style`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HintTone {
    /// Regular navigation keys.
    #[default]
    Normal,
    /// The primary action of a view (send, create, message).
    Primary,
    /// A destructive action (confirm delete).
    Danger,
}

/// The dashboard colour scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// Brand accent: titles, selection, key labels, session ids.
    pub accent: Color,
    /// Softer accent for secondary highlights (filter/sort labels, scroll position).
    pub accent_soft: Color,
    /// Primary text.
    pub text: Color,
    /// Secondary text.
    pub text_dim: Color,
    /// De-emphasised text, separators and borders.
    pub text_muted: Color,
    /// Foreground drawn on top of an `accent` background.
    pub on_accent: Color,
    /// Success messages, costs and primary actions.
    pub success: Color,
    /// Errors that need attention, destructive actions, high usage.
    pub danger: Color,
    /// Hard failures (load errors, provider errors).
    pub error: Color,
    /// Warnings and medium usage.
    pub warning: Color,
    /// Elevated usage (50–74% context).
    pub caution: Color,
    /// Cross-session peer highlights.
    pub peer: Color,
    /// System events in a transcript.
    pub system: Color,
    /// Neutral informational values (context usage when the limit is unknown).
    pub info: Color,
    /// Assistant turns in a transcript.
    pub assistant: Color,
    /// Fallback colour for a tab group badge whose tab group is unknown.
    pub badge_fallback: Color,
    /// Per-status colours and icons, in [`StatusKind`] order (`WaitingForInput, Working,
    /// WaitingOnCommand, Idle, Close, Unknown`).
    pub statuses: [StatusStyle; 6],
    /// Colours cycled through for tab groups.
    pub tab_group_colors: [Color; 5],
    /// Colours cycled through for linked-session cluster frames.
    pub clusters: [Color; 3],
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            accent: Color::Cyan,
            accent_soft: Color::LightCyan,
            text: Color::White,
            text_dim: Color::Gray,
            text_muted: Color::DarkGray,
            on_accent: Color::Black,
            success: Color::LightGreen,
            danger: Color::LightRed,
            error: Color::Red,
            warning: Color::Yellow,
            caution: Color::Indexed(208),
            peer: Color::LightMagenta,
            system: Color::Magenta,
            info: Color::LightBlue,
            assistant: Color::Green,
            badge_fallback: Color::LightYellow,
            statuses: [
                (StatusKind::WaitingForInput, Color::LightRed),
                (StatusKind::Working, Color::Yellow),
                (StatusKind::WaitingOnCommand, Color::Cyan),
                (StatusKind::Idle, Color::Green),
                (StatusKind::Close, Color::DarkGray),
                (StatusKind::Unknown, Color::Gray),
            ]
            .map(|(kind, color)| StatusStyle {
                color,
                icon: kind.icon(),
            }),
            tab_group_colors: [
                Color::LightYellow,
                Color::LightCyan,
                Color::LightMagenta,
                Color::LightGreen,
                Color::LightBlue,
            ],
            clusters: [Color::Magenta, Color::LightBlue, Color::LightCyan],
        }
    }
}

impl Theme {
    /// Colour and icon of a session's status.
    pub fn session_status(&self, session: &SessionSnapshot) -> StatusStyle {
        self.status_kind(StatusKind::of_session(session))
    }

    /// Colour and icon of a status category.
    pub fn status_kind(&self, kind: StatusKind) -> StatusStyle {
        let idx = match kind {
            StatusKind::WaitingForInput => 0,
            StatusKind::Working => 1,
            StatusKind::WaitingOnCommand => 2,
            StatusKind::Idle => 3,
            StatusKind::Close => 4,
            StatusKind::Unknown => 5,
        };
        self.statuses[idx]
    }

    /// Foreground colour of a session's status.
    pub fn session_status_color(&self, session: &SessionSnapshot) -> Color {
        self.session_status(session).color
    }

    /// Badge text such as `◆ waiting for input` or `◷ waiting on command`; plain `working`
    /// shows the animated spinner.
    pub fn session_status_badge_text(
        &self,
        session: &SessionSnapshot,
        spinner_frame: usize,
    ) -> String {
        let kind = StatusKind::of_session(session);
        let icon = match kind {
            StatusKind::Working => spinner(spinner_frame),
            _ => self.status_kind(kind).icon,
        };
        format!("{icon} {}", session.status_label())
    }

    /// Colour of the tab group at `group_index` (cycles through the badge palette).
    pub fn tab_group_color(&self, group_index: usize) -> Color {
        self.tab_group_colors[group_index % self.tab_group_colors.len()]
    }

    /// Colour of the linked-session cluster at `cluster_index`.
    pub fn cluster_color(&self, cluster_index: usize) -> Color {
        self.clusters[cluster_index % self.clusters.len()]
    }

    /// Plain foreground style.
    pub fn fg(&self, color: Color) -> Style {
        Style::default().fg(color)
    }

    /// Bold foreground style.
    pub fn bold(&self, color: Color) -> Style {
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    }

    /// Muted (dark grey) text style.
    pub fn muted(&self) -> Style {
        self.fg(self.text_muted)
    }

    /// Secondary (grey) text style.
    pub fn dim(&self) -> Style {
        self.fg(self.text_dim)
    }

    /// Highlighted row/chip: `on_accent` text on an `accent` background.
    pub fn selected(&self) -> Style {
        Style::default()
            .fg(self.on_accent)
            .bg(self.accent)
            .add_modifier(Modifier::BOLD)
    }

    /// Block cursor drawn inside text inputs.
    pub fn cursor(&self) -> Style {
        Style::default()
            .fg(self.on_accent)
            .bg(self.text)
            .add_modifier(Modifier::BOLD)
    }

    /// Style of the key part of a key hint.
    pub fn hint_key_style(&self, tone: HintTone) -> Style {
        let color = match tone {
            HintTone::Normal => self.accent,
            HintTone::Primary => self.success,
            HintTone::Danger => self.danger,
        };
        self.bold(color)
    }

    /// Colour of a notice line (`danger` for errors, `success` otherwise).
    pub fn notice_color(&self, is_error: bool) -> Color {
        if is_error { self.danger } else { self.success }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::SessionBuilder;
    use panoptes_dash_protocol::{SessionStatus, WaitingKind};
    use rstest::rstest;

    #[rstest]
    #[case::waiting(SessionStatus::WaitingForInput, None, 3, "◆ waiting for input")]
    #[case::working_uses_spinner(SessionStatus::Working, None, 3, "⠸ working")]
    #[case::waiting_on_command_has_no_spinner(
        SessionStatus::Working,
        Some(WaitingKind::Command),
        3,
        "◷ waiting on command"
    )]
    #[case::idle(SessionStatus::Idle, None, 0, "● idle")]
    #[case::closed(SessionStatus::Close, None, 0, "○ close")]
    fn status_badge_text_cases(
        #[case] status: SessionStatus,
        #[case] kind: Option<WaitingKind>,
        #[case] frame: usize,
        #[case] expected: &str,
    ) {
        let mut s = SessionBuilder::new("s").status(status).build();
        s.waiting_kind = kind;
        assert_eq!(
            Theme::default().session_status_badge_text(&s, frame),
            expected
        );
    }

    #[test]
    fn status_colors_are_distinct() {
        let theme = Theme::default();
        let colors: std::collections::HashSet<_> = theme.statuses.iter().map(|s| s.color).collect();
        assert_eq!(colors.len(), theme.statuses.len());
    }

    #[test]
    fn status_icons_come_from_the_shared_mapping() {
        let theme = Theme::default();
        for kind in [
            StatusKind::WaitingForInput,
            StatusKind::Working,
            StatusKind::WaitingOnCommand,
            StatusKind::Idle,
            StatusKind::Close,
            StatusKind::Unknown,
        ] {
            assert_eq!(theme.status_kind(kind).icon, kind.icon());
        }
    }

    #[test]
    fn spinner_wraps_around() {
        assert_eq!(spinner(0), spinner(SPINNER_FRAMES.len()));
    }

    #[test]
    fn palettes_cycle() {
        let theme = Theme::default();
        assert_eq!(theme.tab_group_color(0), theme.tab_group_color(5));
        assert_eq!(theme.cluster_color(1), theme.cluster_color(4));
    }

    #[test]
    fn context_band_colors_are_distinct() {
        let t = Theme::default();
        let colors = std::collections::HashSet::from([t.success, t.warning, t.caution, t.danger]);
        assert_eq!(colors.len(), 4);
    }
}
