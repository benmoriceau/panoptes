//! Control-plane summary header rendered below the tab bar and directly above the tile grid.
//!
//! Displays the persisted bullet-point status maintained by the active tab group's control plane
//! (one line per ongoing action, followed by one idle-sessions line at the end), or explains that
//! the feature is unavailable when no orchestrator is present.

use crate::commands::summary::NO_ORCHESTRATOR_MESSAGE;
use crate::factories::FactoryStore;
use crate::format::format_relative_age;
use crate::group_summaries::GroupSummaryStore;
use crate::tab_groups::TabGroupStore;
use crate::text::{display_width, truncate_end};
use crate::tui::peers::short_peer_label;
use crate::tui::state::ActiveTab;
use crate::tui::theme::Theme;
use panoptes_dash_protocol::question::QUESTION_DETAIL_LABEL;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot, SessionStatus};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Widget};

/// Message shown when a group has an orchestrator that has not published its first summary yet.
const AWAITING_SUMMARY: &str = "Orchestrator active — awaiting initial status summary…";

/// Returns whether a bullet line is an `Idle` summary line (`• Idle: ...`, `• Idle; ...`, or `• Idle`).
fn is_idle_bullet(line: &str) -> bool {
    let body = line.strip_prefix("• ").unwrap_or(line).trim();
    if body.eq_ignore_ascii_case("idle") {
        return true;
    }
    body.get(..5).is_some_and(|prefix| {
        prefix.eq_ignore_ascii_case("idle:") || prefix.eq_ignore_ascii_case("idle;")
    })
}

/// Returns whether `session` is already referenced by any ongoing action line (matching its
/// short peer label or 8-character session ID prefix, ignoring ASCII case).
fn session_covered_by_lines(session: &SessionSnapshot, lines: &[String]) -> bool {
    let label = short_peer_label(session).to_ascii_lowercase();
    let short_id: String = session
        .session_id
        .chars()
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();
    lines.iter().any(|line| {
        let lower = line.to_ascii_lowercase();
        (!label.is_empty() && lower.contains(&label))
            || (!short_id.is_empty() && lower.contains(&short_id))
    })
}

/// Builds a concise live bullet line for an active (`Working` or `WaitingForInput`) worker
/// session that is not yet described in the control plane's persisted summary.
fn live_action_bullet(session: &SessionSnapshot) -> String {
    let label = short_peer_label(session);
    let status = session.status_label();
    let detail = session
        .status_detail
        .as_deref()
        .or_else(|| {
            session
                .pending_question
                .as_ref()
                .map(|_| QUESTION_DETAIL_LABEL)
        })
        .map(GroupSummaryStore::sanitize_line)
        .filter(|d| !d.is_empty());
    let status_part = match detail {
        Some(detail) => format!("{status} ({detail})"),
        None => status.to_string(),
    };
    let title = GroupSummaryStore::sanitize_line(&session.title);
    if title.is_empty() {
        format!("• {label}: {status_part}")
    } else {
        format!("• {label}: {status_part} — {title}")
    }
}

/// Computes the exact bullet lines to display in [`SummaryBar`] for `active_tab`:
///
/// - Zero or more ongoing action lines from the control plane's persisted summary, each on its
///   own single line, supplemented by live bullet lines for any active (`Working` or
///   `WaitingForInput`) worker sessions in the group that are not already covered by the
///   control plane's summary.
/// - Always one `• Idle: ...` bullet line at the end, derived from the group's live idle worker
///   sessions (falling back to any persisted `• Idle:` line when no worker sessions are present
///   in `sessions`, or `• Idle: none`).
///
/// Returns `None` when `active_tab` has no control plane, or has neither a persisted summary
/// nor any live worker sessions yet.
pub fn resolved_summary_lines(
    active_tab: &ActiveTab,
    tab_groups: &TabGroupStore,
    factories: &FactoryStore,
    summaries: &GroupSummaryStore,
    sessions: &[SessionSnapshot],
) -> Option<Vec<String>> {
    let ActiveTab::TabGroup(group) = active_tab else {
        return None;
    };
    let cp = factories.manager_of(tab_groups, group)?;
    let entry = summaries.get(group);

    let mut ongoing: Vec<String> = Vec::new();
    let mut persisted_idle: Option<String> = None;
    if let Some(entry) = entry {
        for line in entry.lines() {
            if is_idle_bullet(line) {
                persisted_idle = Some(line.to_string());
            } else {
                ongoing.push(line.to_string());
            }
        }
    }

    let mut has_workers = false;
    let mut active_workers: Vec<&SessionSnapshot> = Vec::new();
    let mut idle_workers: Vec<String> = Vec::new();
    for session in sessions {
        let is_cp = session.agent_id == cp.agent_id && session.session_id == cp.session_id;
        if is_cp {
            continue;
        }
        if tab_groups.group_for(&session.agent_id, &session.session_id) == Some(group.as_str()) {
            has_workers = true;
            match session.status {
                SessionStatus::Idle => idle_workers.push(short_peer_label(session)),
                SessionStatus::Working | SessionStatus::WaitingForInput => {
                    active_workers.push(session);
                }
                _ => {}
            }
        }
    }

    if entry.is_none() && !has_workers {
        return None;
    }

    for worker in active_workers {
        if !session_covered_by_lines(worker, &ongoing) {
            ongoing.push(live_action_bullet(worker));
        }
    }

    let idle_line = if has_workers {
        if idle_workers.is_empty() {
            "• Idle: none".to_string()
        } else {
            format!("• Idle: {}", idle_workers.join(", "))
        }
    } else {
        persisted_idle.unwrap_or_else(|| "• Idle: none".to_string())
    };

    ongoing.push(idle_line);
    Some(ongoing)
}

/// Compact bordered header displaying the active group's control-plane summary.
#[derive(Debug, Clone, Copy)]
pub struct SummaryBar<'a> {
    /// Currently selected tab.
    pub active_tab: &'a ActiveTab,
    /// User-defined tab groups and their control-plane registrations.
    pub tab_groups: &'a TabGroupStore,
    /// Saved factory blueprints and active factory instances.
    pub factories: &'a FactoryStore,
    /// Persisted per-group summaries.
    pub summaries: &'a GroupSummaryStore,
    /// Live sessions (used to check whether the orchestrator is currently closed).
    pub sessions: &'a [SessionSnapshot],
    /// Current time in Unix milliseconds, for relative age formatting.
    pub now_ms: u64,
    /// Colours.
    pub theme: &'a Theme,
}

impl SummaryBar<'_> {
    fn active_control_plane(&self) -> Option<(&str, &SessionEndpoint)> {
        let ActiveTab::TabGroup(group) = self.active_tab else {
            return None;
        };
        let cp = self.factories.manager_of(self.tab_groups, group)?;
        Some((group.as_str(), cp))
    }

    fn is_closed(&self, cp: &SessionEndpoint) -> bool {
        self.sessions
            .iter()
            .find(|s| s.agent_id == cp.agent_id && s.session_id == cp.session_id)
            .is_some_and(|s| s.status == SessionStatus::Close)
    }

    fn style_bullet_line(&self, raw: &str, avail: usize, accent: Style) -> Line<'static> {
        let t = self.theme;
        let fitted = truncate_end(raw, avail);
        let is_idle_line = is_idle_bullet(&fitted);
        if let Some(rest) = fitted.strip_prefix("• ") {
            let (bullet_style, text_style) = if is_idle_line {
                (t.muted(), t.dim())
            } else {
                (accent, t.fg(t.text))
            };
            Line::from(vec![
                Span::raw(" "),
                Span::styled("• ", bullet_style),
                Span::styled(rest.to_string(), text_style),
            ])
        } else {
            Line::from(vec![
                Span::raw(" "),
                Span::styled(fitted, if is_idle_line { t.dim() } else { t.fg(t.text) }),
            ])
        }
    }
}

impl Widget for SummaryBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < 4 || area.height < 3 {
            return;
        }
        let t = self.theme;
        let active_cp = self.active_control_plane();

        let (title_text, title_style, border_style) = match active_cp {
            Some((group, _)) => {
                let color = self
                    .tab_groups
                    .group_index(group)
                    .map_or(t.accent, |idx| t.tab_group_color(idx));
                let max_title = usize::from(area.width).saturating_sub(4);
                let icon = if self.factories.is_factory(group) {
                    "❖"
                } else {
                    "★"
                };
                let raw = format!(" Summary · {icon} {group} ");
                (truncate_end(&raw, max_title), t.bold(color), t.fg(color))
            }
            None => match self.active_tab {
                ActiveTab::TabGroup(group) if self.factories.is_factory(group) => {
                    let color = self
                        .tab_groups
                        .group_index(group)
                        .map_or(t.accent, |idx| t.tab_group_color(idx));
                    let max_title = usize::from(area.width).saturating_sub(4);
                    let raw = format!(" Summary · ❖ {group} ");
                    (truncate_end(&raw, max_title), t.bold(color), t.fg(color))
                }
                _ => (" Summary ".to_string(), t.bold(t.text_dim), t.muted()),
            },
        };

        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border_style)
            .title(Span::styled(title_text.clone(), title_style));

        if let Some((group, cp)) = active_cp
            && let Some(entry) = self.summaries.get(group)
        {
            let closed = if self.is_closed(cp) { " · closed" } else { "" };
            let age = format_relative_age(self.now_ms, entry.updated_at_ms);
            let meta = format!(" updated {age}{closed} ");
            let avail_right =
                usize::from(area.width).saturating_sub(2 + display_width(&title_text) + 1);
            if display_width(&meta) <= avail_right {
                block = block.title_top(Line::from(Span::styled(meta, t.muted())).right_aligned());
            }
        }

        let bullet_lines = resolved_summary_lines(
            self.active_tab,
            self.tab_groups,
            self.factories,
            self.summaries,
            self.sessions,
        );

        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let avail = usize::from(inner.width).saturating_sub(1);
        let max_rows = usize::from(inner.height);
        let rendered_lines: Vec<Line<'static>> = match (active_cp, bullet_lines) {
            (Some(_), Some(lines)) if !lines.is_empty() => {
                if lines.len() <= max_rows {
                    lines
                        .iter()
                        .map(|line| self.style_bullet_line(line, avail, title_style))
                        .collect()
                } else if max_rows == 1 {
                    vec![self.style_bullet_line(&lines[0], avail, title_style)]
                } else {
                    // Preserve the final line (idle sessions) when rows are constrained.
                    let head_count = max_rows.saturating_sub(2);
                    let hidden = lines.len().saturating_sub(head_count + 1);
                    let mut out: Vec<Line<'static>> = lines[..head_count]
                        .iter()
                        .map(|line| self.style_bullet_line(line, avail, title_style))
                        .collect();
                    let more = truncate_end(&format!("… (+{hidden} more)"), avail);
                    out.push(Line::from(vec![
                        Span::raw(" "),
                        Span::styled(more, t.muted()),
                    ]));
                    if let Some(last) = lines.last() {
                        out.push(self.style_bullet_line(last, avail, title_style));
                    }
                    out
                }
            }
            (Some(_), _) => vec![Line::from(vec![
                Span::raw(" "),
                Span::styled(truncate_end(AWAITING_SUMMARY, avail), t.dim()),
            ])],
            (None, _) => vec![Line::from(vec![
                Span::raw(" "),
                Span::styled(truncate_end(NO_ORCHESTRATOR_MESSAGE, avail), t.muted()),
            ])],
        };

        Paragraph::new(Text::from(rendered_lines)).render(inner, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{FIXED_NOW_MS, buffer_text, render_widget, sample_sessions};

    fn cp() -> SessionEndpoint {
        SessionEndpoint {
            agent_id: "agent-alpha".into(),
            session_id: "cp-01".into(),
        }
    }

    fn render(
        active_tab: &ActiveTab,
        tab_groups: &TabGroupStore,
        summaries: &GroupSummaryStore,
        width: u16,
        height: u16,
    ) -> String {
        let theme = Theme::default();
        let sessions = sample_sessions();
        let factories = FactoryStore::new_in_memory();
        let widget = SummaryBar {
            active_tab,
            tab_groups,
            factories: &factories,
            summaries,
            sessions: &sessions,
            now_ms: FIXED_NOW_MS,
            theme: &theme,
        };
        buffer_text(&render_widget(widget, width, height))
    }

    #[test]
    fn without_orchestrator_shows_unavailable_message() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Solo").unwrap();
        let summaries = GroupSummaryStore::new_in_memory();

        let rendered = render(
            &ActiveTab::TabGroup("Solo".into()),
            &groups,
            &summaries,
            100,
            3,
        );
        insta::assert_snapshot!(rendered);
        assert!(rendered.contains("Summary"));
        assert!(rendered.contains(NO_ORCHESTRATOR_MESSAGE));
    }

    #[test]
    fn all_tab_shows_unavailable_message() {
        let groups = TabGroupStore::new_in_memory();
        let summaries = GroupSummaryStore::new_in_memory();

        let rendered = render(&ActiveTab::All, &groups, &summaries, 100, 3);
        assert!(rendered.contains("Summary"));
        assert!(rendered.contains(NO_ORCHESTRATOR_MESSAGE));
    }

    #[test]
    fn orchestrator_without_summary_shows_awaiting_placeholder() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Backend").unwrap();
        groups.set_control_plane("Backend", Some(cp())).unwrap();
        let summaries = GroupSummaryStore::new_in_memory();

        let rendered = render(
            &ActiveTab::TabGroup("Backend".into()),
            &groups,
            &summaries,
            100,
            3,
        );
        insta::assert_snapshot!(rendered);
        assert!(rendered.contains("Summary · ★ Backend"));
        assert!(rendered.contains(AWAITING_SUMMARY));
    }

    #[test]
    fn orchestrator_with_persisted_summary_shows_text_and_age() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Backend").unwrap();
        groups.set_control_plane("Backend", Some(cp())).unwrap();
        let mut summaries = GroupSummaryStore::new_in_memory();
        let body = GroupSummaryStore::build_bullet_summary(
            &[
                "worker-a1: implementing JWT auth middleware".into(),
                "worker-b2: running integration tests".into(),
            ],
            Some("worker-c3"),
        );
        summaries
            .set("Backend", &body, FIXED_NOW_MS - 120_000, Some(cp()))
            .unwrap();

        let rendered = render(
            &ActiveTab::TabGroup("Backend".into()),
            &groups,
            &summaries,
            100,
            5,
        );
        insta::assert_snapshot!(rendered);
        assert!(rendered.contains("Summary · ★ Backend"));
        assert!(rendered.contains("• worker-a1: implementing JWT auth middleware"));
        assert!(rendered.contains("• worker-b2: running integration tests"));
        assert!(rendered.contains("• Idle: worker-c3"));
        assert!(rendered.contains("updated 2m ago"));
    }

    #[test]
    fn idle_only_summary_renders_single_bullet_line() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Backend").unwrap();
        groups.set_control_plane("Backend", Some(cp())).unwrap();
        let mut summaries = GroupSummaryStore::new_in_memory();
        let body = GroupSummaryStore::build_bullet_summary(&[], Some("worker-a1, worker-b2"));
        summaries
            .set("Backend", &body, FIXED_NOW_MS - 30_000, Some(cp()))
            .unwrap();

        let rendered = render(
            &ActiveTab::TabGroup("Backend".into()),
            &groups,
            &summaries,
            100,
            3,
        );
        assert!(rendered.contains("• Idle: worker-a1, worker-b2"));
    }

    #[test]
    fn narrow_width_truncates_cleanly_inside_borders() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Backend").unwrap();
        groups.set_control_plane("Backend", Some(cp())).unwrap();
        let mut summaries = GroupSummaryStore::new_in_memory();
        summaries
            .set(
                "Backend",
                "日本語のサマリー🦀がとても長いのでボーダーを越えないこと",
                FIXED_NOW_MS,
                Some(cp()),
            )
            .unwrap();

        let theme = Theme::default();
        let sessions = sample_sessions();
        let factories = FactoryStore::new_in_memory();
        let buf = render_widget(
            SummaryBar {
                active_tab: &ActiveTab::TabGroup("Backend".into()),
                tab_groups: &groups,
                factories: &factories,
                summaries: &summaries,
                sessions: &sessions,
                now_ms: FIXED_NOW_MS,
                theme: &theme,
            },
            32,
            3,
        );
        assert_eq!(buf[(31, 1)].symbol(), "│");
    }

    #[test]
    fn uncovered_non_idle_workers_are_added_without_duplicating_covered_ones() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Backend").unwrap();
        groups.set_control_plane("Backend", Some(cp())).unwrap();
        let sessions = sample_sessions();
        // Assign both the waiting session (index 0) and working session (index 1) as workers.
        groups
            .assign_session(
                &sessions[0].agent_id,
                &sessions[0].session_id,
                Some("Backend"),
            )
            .unwrap();
        groups
            .assign_session(
                &sessions[1].agent_id,
                &sessions[1].session_id,
                Some("Backend"),
            )
            .unwrap();

        let mut summaries = GroupSummaryStore::new_in_memory();
        // Control plane only described the working session (`snake-c9`), not the waiting one.
        let body = GroupSummaryStore::build_bullet_summary(
            &["snake-c9: implementing collision physics".into()],
            Some("none"),
        );
        summaries
            .set("Backend", &body, FIXED_NOW_MS, Some(cp()))
            .unwrap();

        let lines = resolved_summary_lines(
            &ActiveTab::TabGroup("Backend".into()),
            &groups,
            &FactoryStore::new_in_memory(),
            &summaries,
            &sessions,
        )
        .unwrap();
        assert_eq!(
            lines,
            vec![
                "• snake-c9: implementing collision physics",
                "• minesweeper-b0: waiting for input (permission prompt) — Build minesweeper CLI game",
                "• Idle: none",
            ]
        );
    }

    #[test]
    fn uncovered_worker_waiting_on_command_shows_waiting_on_command_label() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Backend").unwrap();
        groups.set_control_plane("Backend", Some(cp())).unwrap();
        let mut sessions = sample_sessions();
        sessions[1].waiting_kind = Some(panoptes_dash_protocol::WaitingKind::Command);
        sessions[1].status_detail = Some("shell command".into());
        groups
            .assign_session(
                &sessions[1].agent_id,
                &sessions[1].session_id,
                Some("Backend"),
            )
            .unwrap();

        let lines = resolved_summary_lines(
            &ActiveTab::TabGroup("Backend".into()),
            &groups,
            &FactoryStore::new_in_memory(),
            &GroupSummaryStore::new_in_memory(),
            &sessions,
        )
        .unwrap();
        assert_eq!(
            lines[0],
            "• snake-c9: waiting on command (shell command) — Snake game CLI tool"
        );
    }
}
