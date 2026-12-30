//! Colours, status icons and palettes shared by every widget.
//!
//! Widgets never name a [`Color`] directly: they ask the [`Theme`] for a semantic colour
//! (`accent`, `danger`, a status colour, a group badge colour…), so the whole look can be
//! changed in one place.
//!
//! The terminal can have a dark or a light background, and does not say which. So text uses the
//! terminal's own foreground ([`Color::Reset`]), and grey is one that is readable on both
//! ([`MUTED`]), never white, black or an ANSI grey.

use crate::format::StatusKind;
use panoptes_dash_protocol::SessionStatus;
use ratatui::style::{Color, Modifier, Style};

/// Braille spinner frames used to animate `working` sessions.
pub const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// The grey `#767676` of the 256-colour palette, as far from black as from white: a contrast of
/// 4.5 : 1 on either. The ANSI greys (7 and 8) are no use here, as each terminal theme has its
/// own: they are near white in most, and the background itself in some.
const MUTED: Color = Color::Indexed(243);

/// Returns the spinner glyph for an animation frame counter (wraps around).
pub fn spinner(frame: usize) -> &'static str {
    SPINNER_FRAMES[frame % SPINNER_FRAMES.len()]
}

/// Colour and icon for one session status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusStyle {
    /// Foreground colour used for the badge, tile border and counters.
    pub color: Color,
    /// Static icon (`◆`, `⚙`, `●`, `○`, `?`); `working` badges replace it with the spinner.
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
    /// Secondary text: as readable as primary text, which stands out by being bold.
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
    /// Cross-session peer highlights.
    pub peer: Color,
    /// System events in a transcript.
    pub system: Color,
    /// Neutral informational values (context usage below thresholds).
    pub info: Color,
    /// Assistant turns in a transcript.
    pub assistant: Color,
    /// Fallback colour for a tab group badge whose tab group is unknown.
    pub badge_fallback: Color,
    /// Per-status colours and icons, in [`StatusKind`] order (`WaitingForInput, Working, Idle,
    /// Close, Unknown`).
    pub statuses: [StatusStyle; 5],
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
            text: Color::Reset,
            text_dim: Color::Reset,
            text_muted: MUTED,
            on_accent: Color::Black,
            success: Color::LightGreen,
            danger: Color::LightRed,
            error: Color::Red,
            warning: Color::Yellow,
            peer: Color::LightMagenta,
            system: Color::Magenta,
            info: Color::LightBlue,
            assistant: Color::Green,
            badge_fallback: Color::LightYellow,
            statuses: [
                (StatusKind::WaitingForInput, Color::LightRed),
                (StatusKind::Working, Color::Yellow),
                (StatusKind::Idle, Color::Green),
                (StatusKind::Close, MUTED),
                (StatusKind::Unknown, Color::Reset),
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
    /// Colour and icon of a session status.
    pub fn status(&self, status: SessionStatus) -> StatusStyle {
        self.status_kind(StatusKind::of(status))
    }

    /// Colour and icon of a status category.
    pub fn status_kind(&self, kind: StatusKind) -> StatusStyle {
        let idx = match kind {
            StatusKind::WaitingForInput => 0,
            StatusKind::Working => 1,
            StatusKind::Idle => 2,
            StatusKind::Close => 3,
            StatusKind::Unknown => 4,
        };
        self.statuses[idx]
    }

    /// Foreground colour of a session status.
    pub fn status_color(&self, status: SessionStatus) -> Color {
        self.status(status).color
    }

    /// Badge text such as `◆ waiting for input`; `working` shows the animated spinner.
    pub fn status_badge_text(&self, status: SessionStatus, spinner_frame: usize) -> String {
        let icon = match StatusKind::of(status) {
            StatusKind::Working => spinner(spinner_frame),
            kind => self.status_kind(kind).icon,
        };
        format!("{icon} {}", status.as_str())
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

    /// Muted (grey) text style.
    pub fn muted(&self) -> Style {
        self.fg(self.text_muted)
    }

    /// Secondary text style.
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

    /// Block cursor drawn inside text inputs: the terminal's own colours, swapped.
    pub fn cursor(&self) -> Style {
        Style::default()
            .fg(Color::Reset)
            .bg(Color::Reset)
            .add_modifier(Modifier::BOLD | Modifier::REVERSED)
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
    use rstest::rstest;

    #[rstest]
    #[case::waiting(SessionStatus::WaitingForInput, 3, "◆ waiting for input")]
    #[case::working_uses_spinner(SessionStatus::Working, 3, "⠸ working")]
    #[case::idle(SessionStatus::Idle, 0, "● idle")]
    #[case::closed(SessionStatus::Close, 0, "○ close")]
    fn status_badge_text_cases(
        #[case] status: SessionStatus,
        #[case] frame: usize,
        #[case] expected: &str,
    ) {
        assert_eq!(Theme::default().status_badge_text(status, frame), expected);
    }

    #[test]
    fn status_colors_are_distinct() {
        let theme = Theme::default();
        let colors: std::collections::HashSet<_> = theme.statuses.iter().map(|s| s.color).collect();
        assert_eq!(colors.len(), theme.statuses.len());
    }

    /// Contrast of two greys, from their sRGB level (WCAG 2).
    fn contrast(a: u8, b: u8) -> f64 {
        let luminance = |level: u8| {
            let c = f64::from(level) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_on_dark_and_light_backgrounds() {
        let theme = Theme::default();
        assert_eq!((theme.text, theme.text_dim), (Color::Reset, Color::Reset));
        let Color::Indexed(index @ 232..) = theme.text_muted else {
            panic!("{:?} depends on the terminal's palette", theme.text_muted);
        };
        // The palette's greys: 24 steps of 10, from 8.
        let level = 8 + 10 * (index - 232);
        for background in [0, 255] {
            let ratio = contrast(level, background);
            assert!(ratio >= 4.5, "{ratio:.2} on {background}");
        }
    }

    #[test]
    fn status_icons_come_from_the_shared_mapping() {
        let theme = Theme::default();
        for status in [
            SessionStatus::WaitingForInput,
            SessionStatus::Working,
            SessionStatus::Idle,
            SessionStatus::Close,
        ] {
            assert_eq!(
                theme.status(status).icon,
                crate::format::status_icon(status)
            );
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
}
