//! Tests of the binding tables, and of the chords and hints they are made of.

use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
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

/// Checks that no key bound without a modifier also reacts to `Ctrl` or `Alt` chords.
fn assert_plain_keys_ignore_chords<C: Copy>(table: &[Binding<C>]) {
    let chords = KeyModifiers::CONTROL | KeyModifiers::ALT;
    for key in all_key_events() {
        if !key.modifiers.intersects(chords) {
            continue;
        }
        for spec in table.iter().flat_map(|b| b.keys) {
            assert!(
                !spec.matches(&key) || !spec.require.is_empty(),
                "{key:?} triggers the plain key {:?}",
                spec.label()
            );
        }
    }
}

#[test]
fn plain_keys_ignore_ctrl_and_alt_outside_text_inputs() {
    assert_plain_keys_ignore_chords(DASHBOARD);
    assert_plain_keys_ignore_chords(DETAIL);
    assert_plain_keys_ignore_chords(CONFIRM);
    assert_plain_keys_ignore_chords(ASSIGN_TAB_GROUP);
}

/// Terminals report `D`, `R`, `?` and `+` with `Shift` or without it.
#[test]
fn plain_keys_work_with_shift() {
    for modifiers in [KeyModifiers::NONE, KeyModifiers::SHIFT] {
        let press = |c| resolve(DASHBOARD, &ev(KeyCode::Char(c), modifiers));
        assert_eq!(press('D'), Some(DashboardCommand::DeleteTabGroup));
        assert_eq!(press('R'), Some(DashboardCommand::RestartSession));
        assert_eq!(press('+'), Some(DashboardCommand::NewSession));
        assert_eq!(press('4'), Some(DashboardCommand::JumpToTab(4)));
        let yes = resolve(CONFIRM, &ev(KeyCode::Char('Y'), modifiers));
        assert_eq!(yes, Some(ConfirmCommand::Confirm));
    }
}

/// Text inputs keep editing whatever modifier is held: some terminals send `Alt+Bksp` for
/// `Option+Bksp`.
#[rstest]
#[case::ctrl(KeyModifiers::CONTROL)]
#[case::alt(KeyModifiers::ALT)]
fn editing_keys_of_text_inputs_accept_any_modifier(#[case] modifiers: KeyModifiers) {
    use EditCommand as E;
    let backspace = ev(KeyCode::Backspace, modifiers);
    let left = ev(KeyCode::Left, modifiers);
    for (key, edit) in [(backspace, E::DeleteBack), (left, E::Left)] {
        assert_eq!(resolve(COMPOSER, &key), Some(ComposerCommand::Edit(edit)));
        assert_eq!(
            resolve(NEW_TAB_GROUP, &key),
            Some(NewTabGroupCommand::Edit(edit))
        );
        assert_eq!(
            resolve(NEW_SESSION, &key),
            Some(NewSessionCommand::Edit(edit))
        );
        for table in [RESTART_SESSION, SELECT_MODEL] {
            assert_eq!(resolve(table, &key), Some(ModelActionCommand::Edit(edit)));
        }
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
fn search_table_is_unambiguous() {
    assert_unambiguous(SEARCH);
}

#[test]
fn help_table_is_unambiguous() {
    assert_unambiguous(HELP);
    assert_plain_keys_ignore_chords(HELP);
}

#[test]
fn confirm_table_is_unambiguous() {
    assert_unambiguous(CONFIRM);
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
fn ctrl_c_is_force_quit() {
    let key = ev(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(resolve(GLOBAL, &key), Some(GlobalCommand::ForceQuit));
    assert_eq!(resolve(GLOBAL, &plain(KeyCode::Char('c'))), None);
}

#[rstest]
#[case::q_quits(plain(KeyCode::Char('q')), Some(DashboardCommand::Quit))]
#[case::esc_does_not_quit(plain(KeyCode::Esc), Some(DashboardCommand::ClearSearch))]
#[case::shift_tab_is_prev(ev(KeyCode::Tab, KeyModifiers::SHIFT), Some(DashboardCommand::PrevTab))]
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
#[case::x_hides_the_session(plain(KeyCode::Char('x')), Some(DashboardCommand::Hide))]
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
#[case::alt_enter_newline(ev(KeyCode::Enter, KeyModifiers::ALT), Some(ComposerCommand::Newline))]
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
    assert_eq!(resolve(CONFIRM, &key), expected);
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
        "Enter: Open • m: Msg • s: Switch • n: New • /: Search • hjkl: Move • x: Hide • f: Filter • \
         o: Sort • a: App-only • c: Hide closed • R: Restart • M: Model • q: Quit • ?: Help"
    );
}

#[test]
fn toggle_hint_follows_state() {
    let footer = render(&hints(DASHBOARD, Placement::Footer, |c| {
        c == DashboardCommand::ToggleClosed
    }));
    assert!(footer.contains("c: Show closed"));
    let footer = render(&hints(DASHBOARD, Placement::Footer, |c| {
        c == DashboardCommand::ToggleAppCreated
    }));
    assert!(footer.contains("a: All") && footer.contains("c: Hide closed"));
    let footer = render(&hints(DASHBOARD, Placement::Footer, |c| {
        c == DashboardCommand::SwitchTo
    }));
    assert!(footer.contains("s: Resume") && footer.contains("c: Hide closed"));
}

#[test]
fn tab_bar_hints_cover_tab_navigation_and_groups() {
    let tab_bar = render(&hints(DASHBOARD, Placement::TabBar, |_| false));
    assert_eq!(
        tab_bar,
        "S-Tab/Tab/[]: Tabs • 1-9: Jump • g: Grp • N: New grp • D: Del grp"
    );
}

#[test]
fn detail_hints() {
    let detail = render(&hints(DETAIL, Placement::Footer, |_| true));
    assert_eq!(
        detail,
        "i/m: Message • jk: Scroll • s: Resume • ud: Page • gG: Top/End • t: Tools(on) • \
         R: Restart • M: Model • ?: Help • Esc: Close"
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
        render(&hints(CONFIRM, Placement::Footer, |_| false)),
        "y/Enter: Confirm • n/Esc/q: Cancel"
    );
    assert_eq!(
        render(&hints(ASSIGN_TAB_GROUP, Placement::Footer, |_| false)),
        "jk/↓↑: Select • Enter: Apply • N: New • D: Del • Esc: Cancel"
    );
    assert_eq!(
        render(&hints(NEW_TAB_GROUP, Placement::Footer, |_| false)),
        "Enter: Create • Tab: Field • Esc: Cancel"
    );
    assert_eq!(
        render(&hints(SEARCH, Placement::Footer, |_| false)),
        "Enter: Keep • Esc: Clear search"
    );
    assert_eq!(
        render(&hints(HELP, Placement::Footer, |_| false)),
        "jk/↓↑: Scroll • ud/PgUp/PgDn: Page • ?/Esc/q: Close"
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
