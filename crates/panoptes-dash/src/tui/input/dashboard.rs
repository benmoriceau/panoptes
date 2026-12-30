//! Keys of the tile grid.

use crate::tui::action::Action;
use crate::tui::keymap::{DASHBOARD, DashboardCommand, resolve};
use crate::tui::layout::navigation::SpatialDir;
use crossterm::event::KeyEvent;

/// The grid's action for `key`. The grid keeps no state of its own: every command is an
/// [`Action`] on the app (selection, tabs, filters, dialogs).
pub(super) fn handle_key(key: KeyEvent) -> Option<Action> {
    let action = match resolve(DASHBOARD, &key)? {
        DashboardCommand::Quit => Action::Quit,
        DashboardCommand::PrevTab => Action::PrevTab,
        DashboardCommand::NextTab => Action::NextTab,
        DashboardCommand::JumpToTab(number) => Action::JumpToTab(number),
        DashboardCommand::MoveLeft => Action::MoveSelection(SpatialDir::Left),
        DashboardCommand::MoveRight => Action::MoveSelection(SpatialDir::Right),
        DashboardCommand::MoveUp => Action::MoveSelection(SpatialDir::Up),
        DashboardCommand::MoveDown => Action::MoveSelection(SpatialDir::Down),
        DashboardCommand::First => Action::SelectFirst,
        DashboardCommand::Last => Action::SelectLast,
        DashboardCommand::PageUp => Action::SelectPageUp,
        DashboardCommand::PageDown => Action::SelectPageDown,
        DashboardCommand::OpenDetail => Action::OpenDetail,
        DashboardCommand::ComposeMessage => Action::ComposeToSelected,
        DashboardCommand::AssignTabGroup => Action::OpenAssignTabGroup,
        DashboardCommand::NewTabGroup => Action::OpenNewTabGroup,
        DashboardCommand::DeleteTabGroup => Action::RequestDeleteTabGroup,
        DashboardCommand::NewSession => Action::OpenNewSession,
        DashboardCommand::SwitchTo => Action::SwitchToSelected,
        DashboardCommand::RestartSession => Action::OpenRestartSession,
        DashboardCommand::SelectModel => Action::OpenSelectModel,
        DashboardCommand::Hide => Action::RequestHide,
        DashboardCommand::ToggleClosed => Action::ToggleClosed,
        DashboardCommand::CycleFilter => Action::CycleFilter,
        DashboardCommand::ToggleSort => Action::ToggleSort,
        DashboardCommand::ToggleAppCreated => Action::ToggleAppCreated,
        DashboardCommand::Search => Action::OpenSearch,
        DashboardCommand::ClearSearch => Action::ClearSearch,
        DashboardCommand::Errors => Action::OpenErrors,
        DashboardCommand::Help => Action::OpenHelp,
    };
    Some(action)
}

#[cfg(test)]
mod tests {
    use super::handle_key;
    use crate::tab_groups::TabGroupStore;
    use crate::tui::action::{Action, Effect};
    use crate::tui::app::App;
    use crate::tui::layout::navigation::SpatialDir;
    use crate::tui::state::{ActiveTab, Modal, SortMode, StatusFilter};
    use crate::tui::test_support::{
        AGENT_ID, CLOSED_ID, IDLE_ID, WAITING_ID, WORKING_ID, app, app_with_groups, key, key_with,
        press, select, selected_id,
    };
    use crossterm::event::{KeyCode, KeyModifiers};
    use rstest::rstest;

    #[rstest]
    #[case::q(KeyCode::Char('q'), Action::Quit)]
    #[case::h(KeyCode::Char('h'), Action::MoveSelection(SpatialDir::Left))]
    #[case::down(KeyCode::Down, Action::MoveSelection(SpatialDir::Down))]
    #[case::home(KeyCode::Home, Action::SelectFirst)]
    #[case::end(KeyCode::End, Action::SelectLast)]
    #[case::page_up(KeyCode::PageUp, Action::SelectPageUp)]
    #[case::page_down(KeyCode::PageDown, Action::SelectPageDown)]
    #[case::enter(KeyCode::Enter, Action::OpenDetail)]
    #[case::m(KeyCode::Char('m'), Action::ComposeToSelected)]
    #[case::g(KeyCode::Char('g'), Action::OpenAssignTabGroup)]
    #[case::n(KeyCode::Char('n'), Action::OpenNewSession)]
    #[case::upper_n(KeyCode::Char('N'), Action::OpenNewTabGroup)]
    #[case::upper_d(KeyCode::Char('D'), Action::RequestDeleteTabGroup)]
    #[case::plus(KeyCode::Char('+'), Action::OpenNewSession)]
    #[case::s(KeyCode::Char('s'), Action::SwitchToSelected)]
    #[case::x(KeyCode::Char('x'), Action::RequestHide)]
    #[case::a(KeyCode::Char('a'), Action::ToggleAppCreated)]
    #[case::e(KeyCode::Char('e'), Action::OpenErrors)]
    #[case::question_mark(KeyCode::Char('?'), Action::OpenHelp)]
    #[case::slash(KeyCode::Char('/'), Action::OpenSearch)]
    #[case::esc(KeyCode::Esc, Action::ClearSearch)]
    #[case::digit(KeyCode::Char('3'), Action::JumpToTab(3))]
    fn keys_map_to_actions(#[case] code: KeyCode, #[case] expected: Action) {
        assert_eq!(handle_key(key(code)), Some(expected));
    }

    #[rstest]
    #[case::z(KeyCode::Char('z'))]
    #[case::lowercase_r_is_not_restart(KeyCode::Char('r'))]
    fn unbound_keys_do_nothing(#[case] code: KeyCode) {
        assert_eq!(handle_key(key(code)), None);
    }

    #[test]
    fn q_quits() {
        assert_eq!(press(&mut app(), key(KeyCode::Char('q'))), [Effect::Quit]);
    }

    /// `Esc` closes dialogs and the detail view: one press too many must not end the dashboard.
    #[test]
    fn esc_closes_what_is_open_and_never_quits() {
        let mut app = app();
        press(&mut app, key(KeyCode::Enter));
        assert!(matches!(app.modal, Modal::Detail(_)));
        assert_eq!(press(&mut app, key(KeyCode::Esc)), []);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(press(&mut app, key(KeyCode::Esc)), []);
    }

    #[test]
    fn arrows_move_spatially_through_the_grid() {
        let mut app = app();
        for (code, expected) in [
            (KeyCode::Right, 1),
            (KeyCode::Left, 0),
            (KeyCode::Down, 2),
            (KeyCode::Up, 0),
            (KeyCode::Char('l'), 1),
            (KeyCode::Char('j'), 3),
            (KeyCode::Char('h'), 2),
            (KeyCode::Char('k'), 0),
        ] {
            press(&mut app, key(code));
            assert_eq!(app.selection.index(), expected, "after {code:?}");
        }
    }

    #[test]
    fn up_at_the_top_stays() {
        let mut app = app();
        press(&mut app, key(KeyCode::Up));
        assert_eq!(app.selection.index(), 0);
    }

    #[test]
    fn o_toggles_sort() {
        let mut app = app();
        press(&mut app, key(KeyCode::Char('o')));
        assert_eq!(app.view.sort, SortMode::Priority);
    }

    #[test]
    fn c_toggles_closed_sessions() {
        let mut app = app();
        press(&mut app, key(KeyCode::Char('c')));
        assert!(app.view.hide_closed);
    }

    #[test]
    fn a_toggles_app_created_only_mode() {
        let mut app = app();
        assert!(!app.view.app_created_only);
        assert_eq!(app.visible_sessions().len(), 4);

        press(&mut app, key(KeyCode::Char('a')));
        assert!(app.view.app_created_only);
        assert!(app.visible_sessions().is_empty());

        press(&mut app, key(KeyCode::Char('a')));
        assert!(!app.view.app_created_only);
        assert_eq!(app.visible_sessions().len(), 4);
    }

    #[test]
    fn f_cycles_filters_and_the_close_filter_shows_closed() {
        let mut app = app();
        app.view.hide_closed = true;
        for _ in 0..5 {
            press(&mut app, key(KeyCode::Char('f')));
        }
        assert_eq!(app.view.filter, StatusFilter::Close);
        assert!(!app.view.hide_closed);
        press(&mut app, key(KeyCode::Char('f')));
        assert_eq!(app.view.filter, StatusFilter::All);
    }

    #[test]
    fn upper_n_opens_the_new_tab_group_dialog() {
        let mut app = app();
        press(&mut app, key(KeyCode::Char('N')));
        assert!(matches!(
            &app.modal,
            Modal::NewTabGroup(dialog) if dialog.assign_on_create.is_none()
        ));
    }

    fn grouped() -> App {
        let mut store = TabGroupStore::new_in_memory();
        store.create_group("Frontend").unwrap();
        store.create_group("Backend").unwrap();
        store
            .assign_session(AGENT_ID, WAITING_ID, Some("Frontend"))
            .unwrap();
        store
            .assign_session(AGENT_ID, WORKING_ID, Some("Backend"))
            .unwrap();
        app_with_groups(store)
    }

    #[test]
    fn tab_and_brackets_cycle_tabs() {
        let mut app = grouped();
        let mut seen = Vec::new();
        for code in [
            KeyCode::Tab,
            KeyCode::Char(']'),
            KeyCode::Char(']'),
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Char('['),
        ] {
            press(&mut app, key(code));
            seen.push(app.active_tab.label().to_string());
        }
        assert_eq!(
            seen,
            [
                "Ungrouped",
                "Frontend",
                "Backend",
                "All",
                "Backend",
                "Frontend"
            ]
        );
    }

    #[test]
    fn shift_tab_goes_back() {
        let mut app = grouped();
        press(&mut app, key_with(KeyCode::Tab, KeyModifiers::SHIFT));
        assert_eq!(app.active_tab, ActiveTab::TabGroup("Backend".into()));
    }

    #[test]
    fn active_tab_filters_visible_sessions() {
        let mut app = grouped();
        press(&mut app, key(KeyCode::Tab));
        let ids: Vec<String> = app
            .visible_sessions()
            .into_iter()
            .map(|s| s.session_id)
            .collect();
        assert_eq!(ids, [IDLE_ID, CLOSED_ID]);
    }

    #[test]
    fn switching_tab_selects_its_first_tile() {
        let mut app = grouped();
        select(&mut app, 2);
        press(&mut app, key(KeyCode::Tab));
        assert_eq!(selected_id(&app).as_deref(), Some(IDLE_ID));
        assert_eq!(app.grid.scroll_y, 0);
    }

    #[test]
    fn digits_jump_to_tabs_and_out_of_range_is_ignored() {
        let mut app = grouped();
        press(&mut app, key(KeyCode::Char('4')));
        assert_eq!(app.active_tab, ActiveTab::TabGroup("Backend".into()));
        press(&mut app, key(KeyCode::Char('9')));
        assert_eq!(app.active_tab, ActiveTab::TabGroup("Backend".into()));
        press(&mut app, key(KeyCode::Char('1')));
        assert_eq!(app.active_tab, ActiveTab::All);
    }

    #[test]
    fn ctrl_digit_does_not_jump() {
        let mut app = grouped();
        press(
            &mut app,
            key_with(KeyCode::Char('3'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.active_tab, ActiveTab::All);
    }

    #[test]
    fn empty_tab_still_allows_creating_a_tab_group() {
        let mut app = grouped();
        app.tab_groups.create_group("EmptyTab").unwrap();
        press(&mut app, key(KeyCode::Char('5')));
        assert!(app.visible_sessions().is_empty());
        press(&mut app, key(KeyCode::Char('N')));
        assert!(matches!(app.modal, Modal::NewTabGroup(_)));
    }
}
