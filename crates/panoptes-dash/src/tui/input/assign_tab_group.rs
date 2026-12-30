//! Keys of the "assign tile to tab group" picker.

use crate::tui::action::Action;
use crate::tui::keymap::{ASSIGN_TAB_GROUP, AssignCommand, resolve};
use crate::tui::state::AssignTabGroupState;
use crossterm::event::KeyEvent;

impl AssignTabGroupState {
    /// Moves the highlight locally; asks the app to assign, unassign, create a tab group,
    /// ask about deleting one, or close the picker.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        let rows = self.row_count();
        self.selected_idx = self.selected_idx.min(rows - 1);
        match resolve(ASSIGN_TAB_GROUP, &key)? {
            AssignCommand::Cancel => Some(Action::CloseModal),
            AssignCommand::SelectPrev => {
                self.selected_idx = self.selected_idx.checked_sub(1).unwrap_or(rows - 1);
                None
            }
            AssignCommand::SelectNext => {
                self.selected_idx = (self.selected_idx + 1) % rows;
                None
            }
            AssignCommand::NewTabGroup => Some(Action::NewTabGroupForTarget),
            AssignCommand::Unassign => Some(Action::AssignTabGroup(None)),
            AssignCommand::AssignNumber(digit) => digit
                .checked_sub(1)
                .and_then(|idx| self.options.get(idx))
                .map(|name| Action::AssignTabGroup(Some(name.clone()))),
            AssignCommand::DeleteTabGroup => self
                .highlighted_group()
                .map(|name| Action::RequestDeleteListedTabGroup(name.to_string())),
            AssignCommand::Apply => Some(match self.selected_idx {
                0 => Action::AssignTabGroup(None),
                _ => match self.highlighted_group() {
                    Some(name) => Action::AssignTabGroup(Some(name.to_string())),
                    None => Action::NewTabGroupForTarget,
                },
            }),
        }
    }

    /// The highlighted tab group (`None` on "no tab group" and "create new").
    fn highlighted_group(&self) -> Option<&str> {
        self.selected_idx
            .checked_sub(1)
            .and_then(|idx| self.options.get(idx))
            .map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::action::Action;
    use crate::tui::state::{AssignTabGroupState, AssignTarget};
    use crate::tui::test_support::key;
    use crossterm::event::KeyCode;
    use rstest::rstest;

    fn picker(options: &[&str], selected_idx: usize) -> AssignTabGroupState {
        AssignTabGroupState {
            target: AssignTarget {
                agent_id: "agent-alpha".into(),
                session_id: "s1".into(),
                peer_label: "s1".into(),
            },
            session_title: "title".into(),
            options: options.iter().map(ToString::to_string).collect(),
            selected_idx,
        }
    }

    fn some_group(name: &str) -> Option<Action> {
        Some(Action::AssignTabGroup(Some(name.into())))
    }

    #[rstest]
    #[case::apply_no_group(0, KeyCode::Enter, Some(Action::AssignTabGroup(None)))]
    #[case::apply_group(2, KeyCode::Enter, some_group("Ops"))]
    #[case::apply_create(3, KeyCode::Char(' '), Some(Action::NewTabGroupForTarget))]
    #[case::digit(0, KeyCode::Char('2'), some_group("Ops"))]
    #[case::digit_without_group(0, KeyCode::Char('5'), None)]
    #[case::zero_unassigns(1, KeyCode::Char('0'), Some(Action::AssignTabGroup(None)))]
    #[case::u_unassigns(1, KeyCode::Char('u'), Some(Action::AssignTabGroup(None)))]
    #[case::upper_n_creates(1, KeyCode::Char('N'), Some(Action::NewTabGroupForTarget))]
    #[case::lowercase_n_does_not_create(1, KeyCode::Char('n'), None)]
    #[case::delete(
        1,
        KeyCode::Char('D'),
        Some(Action::RequestDeleteListedTabGroup("Core".into()))
    )]
    #[case::lowercase_d_does_not_delete(1, KeyCode::Char('d'), None)]
    #[case::delete_on_no_group_row(0, KeyCode::Char('D'), None)]
    #[case::delete_on_create_row(3, KeyCode::Delete, None)]
    #[case::esc(1, KeyCode::Esc, Some(Action::CloseModal))]
    #[case::q(1, KeyCode::Char('q'), Some(Action::CloseModal))]
    fn keys(#[case] selected: usize, #[case] code: KeyCode, #[case] expected: Option<Action>) {
        assert_eq!(
            picker(&["Core", "Ops"], selected).handle_key(key(code)),
            expected
        );
    }

    #[test]
    fn highlight_wraps_around() {
        let mut state = picker(&["Core"], 0);
        assert_eq!(state.handle_key(key(KeyCode::Up)), None);
        assert_eq!(state.selected_idx, 2);
        state.handle_key(key(KeyCode::Down));
        assert_eq!(state.selected_idx, 0);
        state.handle_key(key(KeyCode::Char('j')));
        assert_eq!(state.selected_idx, 1);
    }

    #[test]
    fn an_out_of_range_highlight_is_clamped_first() {
        let mut state = picker(&["Core"], 9);
        state.handle_key(key(KeyCode::Down));
        assert_eq!(state.selected_idx, 0);
    }
}
