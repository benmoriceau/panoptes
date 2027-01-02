//! `panoptes list`: print the current sessions once and exit.

use crate::bootstrap::Runtime;
use crate::cli::ListArgs;
use crate::commands::{print_warnings, write_json, write_stdout};
use crate::factories::FactoryStore;
use crate::format::StatusKind;
use crate::session_titles::SessionTitleStore;
use crate::tab_groups::TabGroupStore;
use crate::tui;
use anyhow::Result;
use panoptes_dash_protocol::question::QUESTION_DETAIL_LABEL;
use panoptes_dash_protocol::{
    DashboardState, LinkDirection, SessionEndpoint, SessionGroup, SessionLink, SessionSnapshot,
    StatusCounts,
};
use std::io::{self, Write};

/// Width of the `-----` separator lines.
const RULE_WIDTH: usize = 96;

/// Characters of the session ID shown when a session has no peer name.
const SHORT_ID_CHARS: usize = 8;

/// Polls once and prints the dashboard as a table or, with `--json`, as `DashboardState`.
///
/// Startup warnings are appended to `state.errors`: they are part of the JSON output and are
/// printed to stderr in table mode. A provider that did not answer does not fail the command,
/// but the table says that it is missing.
///
/// # Errors
/// Writing to stdout failed.
pub async fn run(mut runtime: Runtime, args: &ListArgs) -> Result<()> {
    let mut state = runtime.engine.tick_once().await;
    let unanswered = runtime.engine.providers_without_answer();
    let (title_store, title_warning) = SessionTitleStore::load_default();
    if let Some(err) = title_warning {
        runtime.warnings.push(err.to_string());
    }
    title_store.apply_to_sessions(&mut state.sessions);
    let (factories, factory_warning) = FactoryStore::load_default();
    if let Some(err) = factory_warning {
        runtime.warnings.push(err.to_string());
    }
    let (tab_groups, group_warning) = TabGroupStore::load_default();
    if let Some(err) = group_warning {
        runtime.warnings.push(err.to_string());
    }
    factories.apply_to_sessions(&mut state.sessions, &tab_groups);
    if args.active_only {
        retain_open_sessions(&mut state);
    }
    state.errors.append(&mut runtime.warnings);

    if args.json {
        write_stdout(|w| write_json(w, &state))
    } else {
        print_warnings(&state.errors);
        write_stdout(|w| write_list_table(w, &state, &unanswered))
    }
}

/// Drops closed sessions and recomputes the status counts.
pub fn retain_open_sessions(state: &mut DashboardState) {
    state.sessions.retain(|s| s.status.is_open());
    state.counts = StatusCounts::from_sessions(&state.sessions);
}

/// Renders the plain-text session table. `unanswered` names the providers whose sessions are
/// missing from `state`.
///
/// # Errors
/// Write failure.
pub fn write_list_table<W: Write>(
    w: &mut W,
    state: &DashboardState,
    unanswered: &[String],
) -> io::Result<()> {
    write_summary(w, state)?;
    writeln!(w, "{}", "-".repeat(RULE_WIDTH))?;

    let missing = unanswered.join(", ");
    if state.sessions.is_empty() {
        return if missing.is_empty() {
            writeln!(w, "No sessions found.")
        } else {
            writeln!(
                w,
                "No sessions found, but the list is incomplete: no answer from {missing}."
            )
        };
    }

    if !state.groups.is_empty() {
        writeln!(w, "Communication Groups: {}", state.groups.len())?;
        for group in &state.groups {
            write_group(w, state, group)?;
        }
        writeln!(w, "{}", "-".repeat(RULE_WIDTH))?;
    }

    for session in &state.sessions {
        write_session(w, state, session)?;
    }
    if !missing.is_empty() {
        writeln!(w, "The list is incomplete: no answer from {missing}.")?;
    }
    Ok(())
}

fn write_summary<W: Write>(w: &mut W, state: &DashboardState) -> io::Result<()> {
    let counts = &state.counts;
    let cost_suffix = total_cost_usd(&state.sessions)
        .map(|cost| format!("  |  Est Cost: {}", tui::format_usd(cost)))
        .unwrap_or_default();
    writeln!(
        w,
        "Sessions: {} total (waiting for input: {}, working: {}, idle: {}, close: {}){cost_suffix}",
        counts.total, counts.waiting_for_input, counts.working, counts.idle, counts.close
    )
}

/// Sum of the estimated costs, or `None` if no session has one.
fn total_cost_usd(sessions: &[SessionSnapshot]) -> Option<f64> {
    let mut costs = sessions
        .iter()
        .filter_map(|s| s.usage.as_ref()?.cost_usd)
        .peekable();
    costs.peek()?;
    Some(costs.sum())
}

fn write_group<W: Write>(
    w: &mut W,
    state: &DashboardState,
    group: &SessionGroup,
) -> io::Result<()> {
    let members: Vec<String> = group
        .members
        .iter()
        .map(|member| display_name(state, member))
        .collect();
    let links: Vec<String> = group
        .links
        .iter()
        .map(|link| {
            format!(
                "{} {} {} ({} msgs)",
                display_name(state, &link.source),
                group_link_arrow(link.direction),
                display_name(state, &link.target),
                link.message_count
            )
        })
        .collect();
    writeln!(
        w,
        "  [{}] [{}]  |  {}",
        group.group_id,
        members.join(", "),
        links.join("  ;  ")
    )
}

fn write_session<W: Write>(
    w: &mut W,
    state: &DashboardState,
    session: &SessionSnapshot,
) -> io::Result<()> {
    let detail = session
        .status_detail
        .as_deref()
        .or_else(|| {
            session
                .pending_question
                .as_ref()
                .map(|_| QUESTION_DETAIL_LABEL)
        })
        .map(|d| format!(" ({d})"))
        .unwrap_or_default();
    let peer_tag = session
        .peer_name
        .as_deref()
        .map(|p| format!(" ({p})"))
        .unwrap_or_default();
    let cwd = session
        .cwd
        .as_deref()
        .map_or_else(|| "-".to_string(), tui::shorten_home_path);
    let pid = session
        .pid
        .map_or_else(|| "pid:-".to_string(), |p| format!("pid:{p}"));
    let group_tag = session
        .group_id
        .as_deref()
        .map(|g| format!("  |  Group: {g}"))
        .unwrap_or_default();

    writeln!(
        w,
        "{icon} [{status}{detail}]  {agent}{peer_tag}  |  {title}",
        icon = StatusKind::of_session(session).icon(),
        status = session.status_label(),
        agent = session.agent_display_name,
        title = session.title,
    )?;
    writeln!(
        w,
        "    ID: {id}  |  Dir: {cwd}  |  {pid}{group_tag}",
        id = session.session_id
    )?;
    if let Some(question) = &session.pending_question {
        writeln!(w, "    Question: {question}")?;
    }
    if let Some(usage) = &session.usage {
        writeln!(w, "    Usage: {}", tui::format_usage_plain(Some(usage)))?;
    }
    let peers = peer_summaries(state, session);
    if !peers.is_empty() {
        writeln!(w, "    Peers: {}", peers.join(", "))?;
    }
    writeln!(w)
}

/// One `<arrow> <peer> (<messages>)` entry per link touching `session`.
fn peer_summaries(state: &DashboardState, session: &SessionSnapshot) -> Vec<String> {
    state
        .links
        .iter()
        .filter_map(|link| {
            let (arrow, other) = peer_side(link, session)?;
            Some(format!(
                "{arrow} {} ({})",
                display_name(state, other),
                link.message_count
            ))
        })
        .collect()
}

/// The arrow as seen from `session` and the endpoint at the other end, if `link` touches it.
fn peer_side<'a>(
    link: &'a SessionLink,
    session: &SessionSnapshot,
) -> Option<(&'static str, &'a SessionEndpoint)> {
    let outgoing = is_endpoint_of(&link.source, session);
    if !outgoing && !is_endpoint_of(&link.target, session) {
        return None;
    }
    let arrow = match (link.direction, outgoing) {
        (LinkDirection::Bidirectional, _) => "↔",
        (LinkDirection::SourceToTarget, true) => "→",
        (LinkDirection::SourceToTarget, false) => "←",
        _ => "↔",
    };
    let other = if outgoing { &link.target } else { &link.source };
    Some((arrow, other))
}

fn group_link_arrow(direction: LinkDirection) -> &'static str {
    match direction {
        LinkDirection::Bidirectional => "<->",
        LinkDirection::SourceToTarget => "->",
        _ => "<->",
    }
}

fn is_endpoint_of(endpoint: &SessionEndpoint, session: &SessionSnapshot) -> bool {
    endpoint.agent_id == session.agent_id && endpoint.session_id == session.session_id
}

/// Peer name of the session at `endpoint`, else the first characters of its session ID.
fn display_name(state: &DashboardState, endpoint: &SessionEndpoint) -> String {
    state
        .sessions
        .iter()
        .find(|s| is_endpoint_of(endpoint, s))
        .and_then(|s| s.peer_name.clone())
        .unwrap_or_else(|| endpoint.session_id.chars().take(SHORT_ID_CHARS).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::write_clean;
    use crate::test_support::{endpoint, link, session};
    use panoptes_dash_protocol::{SessionStatus, SessionUsage, WaitingKind};
    use rstest::rstest;

    fn usage(cost_usd: Option<f64>) -> SessionUsage {
        SessionUsage {
            context_tokens: Some(10_000),
            context_limit_tokens: Some(200_000),
            total_tokens: 50_000,
            cost_usd,
            ..Default::default()
        }
    }

    fn state_with(sessions: Vec<SessionSnapshot>, links: Vec<SessionLink>) -> DashboardState {
        DashboardState {
            generated_at_ms: 500,
            counts: StatusCounts::from_sessions(&sessions),
            sessions,
            links,
            ..Default::default()
        }
    }

    fn render(state: &DashboardState) -> String {
        let mut buf = Vec::new();
        write_list_table(&mut buf, state, &[]).unwrap();
        String::from_utf8(buf).unwrap()
    }

    /// Two linked workers in one communication group, plus an idle and a closed session.
    fn cluster_state() -> DashboardState {
        let sessions = vec![
            session("s1")
                .status(SessionStatus::WaitingForInput)
                .detail("approval")
                .peer("coord")
                .group("group-1")
                .pid(4242)
                .usage(usage(Some(1.25)))
                .build(),
            session("s2")
                .status(SessionStatus::Working)
                .peer("worker")
                .group("group-1")
                .pid(4243)
                .usage(usage(Some(1.25)))
                .build(),
            session("s3").pid(4244).build(),
            session("s4").status(SessionStatus::Close).build(),
        ];
        let links = vec![
            link("s1", "s2", LinkDirection::SourceToTarget, 2),
            link("s1", "s3", LinkDirection::Bidirectional, 3),
        ];
        let mut state = state_with(sessions, links.clone());
        state.groups = vec![SessionGroup {
            group_id: "group-1".into(),
            members: vec![endpoint("s1"), endpoint("s2")],
            links,
            last_activity_ms: 300,
        }];
        state
    }

    #[test]
    fn empty_state_reports_no_sessions_and_no_cost() {
        let out = render(&DashboardState::default());
        assert_eq!(
            out,
            format!(
                "Sessions: 0 total (waiting for input: 0, working: 0, idle: 0, close: 0)\n{}\nNo sessions found.\n",
                "-".repeat(RULE_WIDTH)
            )
        );
    }

    #[rstest]
    #[case::without_sessions(
        DashboardState::default(),
        "No sessions found, but the list is incomplete: no answer from ag, other.\n"
    )]
    #[case::with_sessions(
        cluster_state(),
        "\nThe list is incomplete: no answer from ag, other.\n"
    )]
    fn providers_that_did_not_answer_are_named_at_the_end(
        #[case] state: DashboardState,
        #[case] expected: &str,
    ) {
        let mut buf = Vec::new();
        write_list_table(&mut buf, &state, &["ag".into(), "other".into()]).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.ends_with(expected), "{out}");
    }

    #[test]
    fn full_table_layout() {
        insta::assert_snapshot!(render(&cluster_state()));
    }

    #[rstest]
    #[case::waiting(SessionStatus::WaitingForInput, "◆")]
    #[case::working(SessionStatus::Working, "⚙")]
    #[case::idle(SessionStatus::Idle, "●")]
    #[case::close(SessionStatus::Close, "○")]
    fn status_icons(#[case] status: SessionStatus, #[case] icon: &str) {
        let out = render(&state_with(
            vec![session("s").status(status).build()],
            vec![],
        ));
        assert!(
            out.contains(&format!("{icon} [{}]", status.as_str())),
            "{out}"
        );
    }

    #[test]
    fn waiting_on_command_renders_icon_and_label_with_detail() {
        let s = session("s")
            .status(SessionStatus::Working)
            .waiting_kind(WaitingKind::Command)
            .detail("shell command")
            .build();
        let out = render(&state_with(vec![s], vec![]));
        assert!(
            out.contains("◷ [waiting on command (shell command)]"),
            "{out}"
        );
    }

    #[test]
    fn status_detail_is_shown_in_parentheses() {
        let s = session("s")
            .status(SessionStatus::WaitingForInput)
            .detail("approval")
            .build();
        let out = render(&state_with(vec![s], vec![]));
        assert!(out.contains("◆ [waiting for input (approval)]"), "{out}");
    }

    #[test]
    fn pending_question_is_shown_in_status_and_question_line() {
        let s = session("s")
            .status(SessionStatus::WaitingForInput)
            .pending_question("Which database should I use?")
            .build();
        let out = render(&state_with(vec![s], vec![]));
        assert!(
            out.contains("◆ [waiting for input (answer question)]"),
            "{out}"
        );
        assert!(
            out.contains("    Question: Which database should I use?\n"),
            "{out}"
        );
    }

    #[rstest]
    #[case::with_pid(Some(4242), "pid:4242")]
    #[case::without_pid(None, "pid:-")]
    fn pid_column(#[case] pid: Option<u32>, #[case] expected: &str) {
        let mut s = session("s").build();
        s.pid = pid;
        let out = render(&state_with(vec![s], vec![]));
        assert!(out.contains(&format!("|  {expected}\n")), "{out}");
    }

    #[test]
    fn missing_cwd_is_shown_as_dash() {
        let out = render(&state_with(vec![session("s").cwd(None).build()], vec![]));
        assert!(out.contains("Dir: -  |"), "{out}");
    }

    #[test]
    fn group_membership_is_tagged() {
        let out = render(&state_with(vec![session("s").group("g-7").build()], vec![]));
        assert!(out.contains("|  Group: g-7\n"), "{out}");
    }

    #[test]
    fn total_cost_sums_sessions_that_have_one() {
        let sessions = vec![
            session("a").usage(usage(Some(1.25))).build(),
            session("b").usage(usage(None)).build(),
            session("c").usage(usage(Some(3.75))).build(),
        ];
        let out = render(&state_with(sessions, vec![]));
        assert!(
            out.lines().next().unwrap().ends_with("|  Est Cost: $5.00"),
            "{out}"
        );
    }

    #[test]
    fn total_cost_is_omitted_when_no_session_has_one() {
        let out = render(&state_with(
            vec![session("a").usage(usage(None)).build()],
            vec![],
        ));
        assert!(!out.contains("Est Cost"), "{out}");
    }

    #[test]
    fn usage_line_only_for_sessions_with_usage() {
        let out = render(&state_with(
            vec![
                session("with").usage(usage(Some(1.0))).build(),
                session("without").build(),
            ],
            vec![],
        ));
        assert_eq!(out.matches("    Usage: ").count(), 1, "{out}");
        assert!(out.contains("    Usage: Ctx: 10.0k/200k (5%)"), "{out}");
    }

    #[test]
    fn groups_section_names_members_and_links() {
        let out = render(&cluster_state());
        assert!(out.contains("Communication Groups: 1\n"), "{out}");
        assert!(
            out.contains("  [group-1] [coord, worker]  |  coord -> worker (2 msgs)  ;  coord <-> s3 (3 msgs)\n"),
            "{out}"
        );
    }

    #[test]
    fn groups_section_is_omitted_without_groups() {
        let out = render(&state_with(vec![session("s").build()], vec![]));
        assert!(!out.contains("Communication Groups"), "{out}");
    }

    #[test]
    fn peers_of_a_source_use_outgoing_and_bidirectional_arrows() {
        let out = render(&cluster_state());
        assert!(out.contains("    Peers: → worker (2), ↔ s3 (3)\n"), "{out}");
    }

    #[test]
    fn peers_of_a_target_use_incoming_arrows() {
        let out = render(&cluster_state());
        assert!(out.contains("    Peers: ← coord (2)\n"), "{out}");
    }

    #[test]
    fn unnamed_peer_is_shown_by_short_session_id() {
        let sessions = vec![
            session("0123456789abcdef").build(),
            session("other").peer("named").build(),
        ];
        let links = vec![link(
            "other",
            "0123456789abcdef",
            LinkDirection::SourceToTarget,
            1,
        )];
        let out = render(&state_with(sessions, links));
        assert!(out.contains("Peers: → 01234567 (1)"), "{out}");
    }

    #[test]
    fn retain_open_sessions_drops_closed_ones_and_recounts() {
        let mut state = cluster_state();
        retain_open_sessions(&mut state);
        let ids: Vec<&str> = state
            .sessions
            .iter()
            .map(|s| s.session_id.as_str())
            .collect();
        assert_eq!(ids, ["s1", "s2", "s3"]);
        assert_eq!(state.counts.total, 3);
        assert_eq!(state.counts.close, 0);
    }

    #[test]
    fn control_characters_never_reach_the_output() {
        let state = state_with(
            vec![
                session("s1")
                    .title("Fix\x1b]0;OWNED\x07 the bug")
                    .detail("\u{9b}31mapproval\x7f")
                    .peer("co\x08ord")
                    .build(),
            ],
            vec![],
        );
        let mut buf = Vec::new();
        write_clean(&mut buf, |w| write_list_table(w, &state, &[])).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(!out.chars().any(|c| c.is_control() && c != '\n'), "{out:?}");
        assert!(out.contains("(approval)]"), "{out}");
        assert!(out.contains("(coord)  |  Fix the bug\n"), "{out}");
    }
}
