//! Factory blueprints modal: list saved blueprints, edit a blueprint, and add/edit units.

use crate::factories::FactoryStore;
use crate::tab_groups::TabGroupStore;
use crate::text::{display_width, truncate_end, wrap_text_lines};
use crate::tui::keymap::{FACTORY_BLUEPRINT, FACTORY_LIST, FACTORY_UNIT, Placement, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::layout::unit_editor::{MAX_WARNING_LINES, UnitEditorLayout, unit_warning_lines};
use crate::tui::shorten_home_path;
use crate::tui::state::{
    BlueprintActionButton, BlueprintEditorState, BlueprintField, FactoryModalState,
    FactoryModalView, FactoryRow, UnitEditorState, UnitField, factory_rows, open_sessions,
};
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::modals::{BlueprintFileModal, FactoryModelModal, NewFactoryModal};
use crate::tui::widgets::popup::Popup;
use crate::tui::widgets::text_box::TextBox;
use crate::tui::widgets::text_input::TextInput;
use panoptes_dash_protocol::{ProviderManifest, SessionSnapshot};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const LIST_SIZE: (u16, u16) = (74, 18);
const BLUEPRINT_SIZE: (u16, u16) = (78, 24);
/// Most lines taken by why a factory was not started.
const MAX_ERROR_LINES: usize = 6;
const MIN_AREA: (u16, u16) = (20, 9);

/// Renders the active view of [`FactoryModalState`].
#[derive(Debug, Clone, Copy)]
pub struct FactoryModal<'a> {
    /// Modal state.
    pub state: &'a FactoryModalState,
    /// Saved factory blueprints and active instances.
    pub store: &'a FactoryStore,
    /// Tabs, which tell the factories that run and their Managers.
    pub tab_groups: &'a TabGroupStore,
    /// Sessions, to count the open ones of each factory.
    pub sessions: &'a [SessionSnapshot],
    /// Known agents, for their names.
    pub providers: &'a [ProviderManifest],
    /// Colours.
    pub theme: &'a Theme,
}

impl FactoryModal<'_> {
    fn render_list(
        &self,
        selected_idx: usize,
        error: Option<&str>,
        width: usize,
        height: usize,
    ) -> (String, Vec<Line<'static>>) {
        let t = self.theme;
        let rows = factory_rows(self.store, self.tab_groups);
        let mut lines = vec![
            Line::from(Span::styled(
                truncate_end(
                    "Saved blueprints (❖), and below each the factories started from it:",
                    width,
                ),
                t.dim(),
            )),
            Line::from(""),
        ];

        let mut error = error.map_or_else(Vec::new, |error| {
            error_lines(t, error, width, MAX_ERROR_LINES)
        });
        if !error.is_empty() {
            error.push(Line::from(""));
        }
        let entries = hints(FACTORY_LIST, Placement::Footer, |_| false);
        let hint_lines = KeyHints::bracketed(&entries, t).wrapped_lines(width, 2);
        let max_rows = height
            .saturating_sub(4 + hint_lines.len() + error.len())
            .max(1);
        if rows.is_empty() {
            lines.push(Line::from(Span::styled(
                "  No saved factory blueprints yet. Press n to create one.",
                t.muted(),
            )));
        } else {
            let start = selected_idx.saturating_sub(max_rows.saturating_sub(1));
            for (idx, row) in rows.iter().enumerate().skip(start).take(max_rows) {
                let marker = if idx == selected_idx { "▶ " } else { "  " };
                let text = format!("{marker}{}", self.row_text(row));
                let style = match row {
                    _ if idx == selected_idx => t.selected(),
                    FactoryRow::Blueprint(_) => t.fg(t.text),
                    FactoryRow::Factory(..) => t.fg(t.success),
                };
                lines.push(Line::from(Span::styled(truncate_end(&text, width), style)));
            }
        }

        lines.push(Line::from(""));
        lines.extend(error);
        lines.extend(hint_lines);
        (" ❖ Factories ".to_string(), lines)
    }

    fn row_text(&self, row: &FactoryRow<'_>) -> String {
        let (factory, blueprint) = match row {
            FactoryRow::Blueprint(bp) => {
                let count = bp.units.len();
                let unit_word = if count == 1 { "unit" } else { "units" };
                return format!("❖ {} · {count} {unit_word}", bp.name);
            }
            FactoryRow::Factory(factory, blueprint) => (factory, blueprint),
        };
        let (open, all) = open_sessions(factory, self.store, self.tab_groups, self.sessions);
        let mut text = format!("    {} · {open} of {all} sessions open", factory.group);
        let Some(blueprint) = blueprint else {
            return text + " · blueprint deleted";
        };
        if !factory.runs_as(blueprint) {
            text += " · differs from blueprint";
        }
        if factory.cwd != blueprint.cwd {
            let folder = factory.cwd.as_deref().unwrap_or("current directory");
            text += &format!(" · {}", shorten_home_path(folder));
        }
        text
    }

    fn render_blueprint(
        &self,
        bp: &BlueprintEditorState,
        width: usize,
        height: usize,
    ) -> (String, Vec<Line<'static>>) {
        let t = self.theme;
        let title = if bp.original_name.is_some() {
            " ❖ Edit Factory Blueprint "
        } else {
            " ❖ New Factory Blueprint "
        };

        let mut lines = vec![
            field_line(
                t,
                bp.focus == BlueprintField::Name,
                "Name:    ",
                &bp.name,
                "(factory name)",
                width,
            ),
            field_line(
                t,
                bp.focus == BlueprintField::Directory,
                "Folder:  ",
                &bp.cwd,
                "(current directory)",
                width,
            ),
            self.runs_on_line(
                bp.focus == BlueprintField::RunsOn,
                "Manager: ",
                &bp.choice().label(self.providers),
                width,
            ),
            Line::from(Span::styled(
                truncate_end("            Fixed dispatch-only Control Plane", width),
                t.muted(),
            )),
        ];
        let warnings =
            self.warning_lines(&bp.to_blueprint().subagent_warnings(self.providers), width);
        let warning_rows = warnings.len();
        lines.extend(warnings);
        lines.extend([
            Line::from(""),
            Line::from(Span::styled(
                format!(
                    "{}Units ({}):",
                    if bp.focus == BlueprintField::Units {
                        "▶ "
                    } else {
                        "  "
                    },
                    bp.units.len()
                ),
                if bp.focus == BlueprintField::Units {
                    t.bold(t.accent)
                } else {
                    t.dim()
                },
            )),
        ]);

        let error = bp.error.as_ref().map_or_else(Vec::new, |error| {
            error_lines(t, error, width, MAX_ERROR_LINES)
        });
        let more_error_rows = error.len().saturating_sub(1);
        let unit_rows = height
            .saturating_sub(11 + warning_rows + more_error_rows)
            .max(2);
        let start = bp.selected_unit.saturating_sub(unit_rows.saturating_sub(1));
        for row_idx in start..bp.unit_row_count().min(start + unit_rows) {
            let selected = bp.focus == BlueprintField::Units && row_idx == bp.selected_unit;
            let style = if selected {
                t.selected()
            } else if row_idx == bp.units.len() {
                t.bold(t.success)
            } else {
                t.fg(t.text)
            };
            let text = if let Some(u) = bp.units.get(row_idx) {
                let docs = if u.attached_documents.is_empty() {
                    String::new()
                } else {
                    format!(" · {} doc(s)", u.attached_documents.len())
                };
                let sub = if u.work_in_sub_unit {
                    " · sub-units"
                } else {
                    ""
                };
                let runs_on = u.runs_on_label(self.providers);
                format!("    • {}{docs}{sub} · {runs_on}", u.title)
            } else {
                "    + Add unit".to_string()
            };
            lines.push(Line::from(Span::styled(truncate_end(&text, width), style)));
        }

        lines.push(Line::from(""));
        let save_selected =
            bp.focus == BlueprintField::Actions && bp.action_btn == BlueprintActionButton::Save;
        let start_selected = bp.focus == BlueprintField::Actions
            && bp.action_btn == BlueprintActionButton::SaveAndStart;
        lines.push(Line::from(vec![
            Span::styled(
                if bp.focus == BlueprintField::Actions {
                    "▶ "
                } else {
                    "  "
                },
                if bp.focus == BlueprintField::Actions {
                    t.bold(t.accent)
                } else {
                    t.dim()
                },
            ),
            Span::styled(
                " [ Save Blueprint ] ",
                if save_selected { t.selected() } else { t.dim() },
            ),
            Span::raw("   "),
            Span::styled(
                " [ Save & Start Factory ] ",
                if start_selected {
                    t.selected()
                } else {
                    t.bold(t.success)
                },
            ),
        ]));

        lines.push(Line::from(""));
        if bp.error.is_some() {
            lines.extend(error);
        } else {
            let help = match bp.focus {
                BlueprintField::Name => "Name for the factory blueprint and tab group",
                BlueprintField::Directory => "Working directory for manager and units",
                BlueprintField::RunsOn => "Enter: choose the Manager's agent, model and effort",
                BlueprintField::Units => "Enter: add/edit unit · Ctrl+A: add · Ctrl+D: remove",
                BlueprintField::Actions => "←/→/Space: choose button · Enter: confirm",
            };
            lines.push(Line::from(Span::styled(
                truncate_end(help, width),
                t.muted(),
            )));
        }
        let entries = hints(FACTORY_BLUEPRINT, Placement::Footer, |_| false);
        lines.push(Line::from(KeyHints::bracketed(&entries, t).spans(width)));
        (title.to_string(), lines)
    }

    fn render_unit_modal(&self, unit: &UnitEditorState, area: Rect, buf: &mut Buffer) {
        let Some(layout) = UnitEditorLayout::compute(area, unit, self.providers) else {
            return;
        };
        let t = self.theme;
        let title = if unit.editing_index.is_some() {
            " ❖ Edit Factory Unit "
        } else {
            " ❖ Add Factory Unit "
        };
        Popup::new(title, t.bold(t.accent_soft), t.fg(t.accent_soft)).render(layout.popup, buf);

        let width = usize::from(layout.inner.width);
        let title_line = field_line(
            t,
            unit.focus == UnitField::Title,
            "Title:     ",
            &unit.title,
            "(tile title, e.g. Backend API)",
            width,
        );
        Paragraph::new(Text::from(vec![title_line])).render(layout.title, buf);

        TextBox {
            editor: &unit.role,
            label: "Role",
            placeholder: "(what this unit is responsible for)",
            focused: unit.focus == UnitField::Role,
            theme: t,
        }
        .render(layout.role, buf);

        let below = self.unit_below_role_lines(unit, &layout);
        Paragraph::new(Text::from(below)).render(layout.below_role, buf);
    }

    fn unit_below_role_lines(
        &self,
        unit: &UnitEditorState,
        layout: &UnitEditorLayout,
    ) -> Vec<Line<'static>> {
        let t = self.theme;
        let width = usize::from(layout.inner.width);
        let mut lines = vec![self.runs_on_line(
            unit.focus == UnitField::RunsOn,
            "Runs on:   ",
            &unit.to_unit().runs_on_label(self.providers),
            width,
        )];
        if layout.blanks.before_attach {
            lines.push(Line::from(""));
        }
        lines.push(field_line(
            t,
            unit.focus == UnitField::DocumentInput,
            "Attach doc:",
            &unit.doc_input,
            "(optional file path; Enter to attach)",
            width,
        ));

        if unit.attached_documents.is_empty() {
            lines.push(Line::from(Span::styled(
                "             (no documents attached)",
                t.muted(),
            )));
        } else {
            let total = unit.attached_documents.len();
            if total <= layout.doc_lines {
                for (idx, doc) in unit.attached_documents.iter().enumerate() {
                    lines.push(doc_row_line(t, unit, idx, doc, width));
                }
            } else if layout.doc_lines == 1 {
                if unit.focus == UnitField::DocumentList {
                    let idx = unit.selected_doc.min(total - 1);
                    let doc = &unit.attached_documents[idx];
                    let suffix = format!(" ({}/{total})", idx + 1);
                    let room = width.saturating_sub(display_width(&suffix));
                    let left = truncate_end(&format!("  ▶ 📄 {doc}"), room);
                    lines.push(Line::from(Span::styled(
                        format!("{left}{suffix}"),
                        t.selected(),
                    )));
                } else {
                    lines.push(Line::from(Span::styled(
                        format!("    … ({total} documents attached)"),
                        t.muted(),
                    )));
                }
            } else {
                let shown = layout.doc_lines - 1;
                let start = unit
                    .selected_doc
                    .saturating_sub(shown.saturating_sub(1))
                    .min(total.saturating_sub(shown));
                for (idx, doc) in unit
                    .attached_documents
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(shown)
                {
                    lines.push(doc_row_line(t, unit, idx, doc, width));
                }
                lines.push(Line::from(Span::styled(
                    format!("    … (+{} more)", total - shown),
                    t.muted(),
                )));
            }
        }

        let checkbox = if unit.work_in_sub_unit { "[x]" } else { "[ ]" };
        let sub_focused = unit.focus == UnitField::WorkInSubUnit;
        if layout.blanks.before_sub_unit {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(vec![
            Span::styled(
                if sub_focused { "▶ " } else { "  " },
                if sub_focused {
                    t.bold(t.accent)
                } else {
                    t.dim()
                },
            ),
            Span::styled(
                format!("{checkbox} Work in sub-unit (enable sub-agents in session)"),
                if sub_focused {
                    t.bold(t.accent)
                } else if unit.work_in_sub_unit {
                    t.bold(t.success)
                } else {
                    t.dim()
                },
            ),
        ]));

        let warning_style = t.fg(t.warning);
        for (row, text) in unit_warning_lines(unit, self.providers, width)
            .into_iter()
            .enumerate()
        {
            let mark = if row == 0 { "    ! " } else { "      " };
            lines.push(Line::from(Span::styled(
                format!("{mark}{text}"),
                warning_style,
            )));
        }

        let save_focused = unit.focus == UnitField::Save;
        if layout.blanks.before_save {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(vec![
            Span::styled(
                if save_focused { "▶ " } else { "  " },
                if save_focused {
                    t.bold(t.accent)
                } else {
                    t.dim()
                },
            ),
            Span::styled(
                " [ Save Unit ] ",
                if save_focused {
                    t.selected()
                } else {
                    t.bold(t.success)
                },
            ),
        ]));

        if layout.blanks.before_footer {
            lines.push(Line::from(""));
        }
        if let Some(err) = &unit.error {
            lines.extend(error_lines(t, err, width, layout.error_rows.max(1)));
        } else {
            let help = match unit.focus {
                UnitField::Title => "Shown as the unit's dashboard tile title",
                UnitField::Role => "Responsibilities (Ctrl+J for newline)",
                UnitField::RunsOn => "Enter: choose the agent, model and effort",
                UnitField::DocumentInput => "Enter: attach document path (optional)",
                UnitField::DocumentList => "↑/↓: select · d/Ctrl+D: remove document",
                UnitField::WorkInSubUnit => "Space: toggle sub-agent support for this unit",
                UnitField::Save => "Enter or Ctrl+S: save unit",
            };
            lines.push(Line::from(Span::styled(
                truncate_end(help, width),
                t.muted(),
            )));
        }
        let entries = hints(FACTORY_UNIT, Placement::Footer, |_| false);
        lines.push(Line::from(KeyHints::bracketed(&entries, t).spans(width)));
        lines
    }

    /// `warnings`, wrapped and indented under the line they belong to.
    fn warning_lines(&self, warnings: &[String], width: usize) -> Vec<Line<'static>> {
        let style = self.theme.fg(self.theme.warning);
        warnings
            .iter()
            .flat_map(|warning| wrap_text_lines(warning, width.saturating_sub(6)))
            .take(MAX_WARNING_LINES)
            .enumerate()
            .map(|(row, text)| {
                let mark = if row == 0 { "    ! " } else { "      " };
                Line::from(Span::styled(format!("{mark}{text}"), style))
            })
            .collect()
    }

    fn runs_on_line(&self, focused: bool, label: &str, value: &str, width: usize) -> Line<'static> {
        let t = self.theme;
        let (marker, style) = if focused {
            ("▶ ", t.bold(t.accent))
        } else {
            ("  ", t.dim())
        };
        let label = format!("{marker}{label} ");
        let room = width.saturating_sub(display_width(&label));
        Line::from(vec![
            Span::styled(label, style),
            Span::styled(truncate_end(value, room), t.fg(t.text)),
        ])
    }
}

/// `error`, wrapped to at most `max` lines; the last one ends in `…` if that is not enough.
pub(super) fn error_lines(t: &Theme, error: &str, width: usize, max: usize) -> Vec<Line<'static>> {
    let mut lines = wrap_text_lines(error, width);
    if lines.len() > max {
        let rest = lines.split_off(max - 1).join(" ");
        lines.push(truncate_end(&rest, width));
    }
    let style = t.bold(t.danger);
    lines
        .into_iter()
        .map(|line| Line::from(Span::styled(line, style)))
        .collect()
}

/// One input of a factory dialog: editable if `focused`, else its text or `placeholder`.
pub(super) fn field_line(
    t: &Theme,
    focused: bool,
    label: &str,
    editor: &crate::tui::state::TextArea,
    placeholder: &str,
    width: usize,
) -> Line<'static> {
    if focused {
        let full = format!("▶ {label} ");
        return TextInput {
            editor,
            label: &full,
            theme: t,
        }
        .line(width);
    }
    let full = format!("  {label} ");
    let avail = width.saturating_sub(full.len());
    let text = editor.text().replace('\n', " ");
    let (shown, style) = if text.is_empty() {
        (truncate_end(placeholder, avail), t.muted())
    } else {
        (truncate_end(&text, avail), t.fg(t.text))
    };
    Line::from(vec![
        Span::styled(full, t.dim()),
        Span::styled(shown, style),
    ])
}

fn doc_row_line(
    t: &Theme,
    unit: &UnitEditorState,
    idx: usize,
    doc: &str,
    width: usize,
) -> Line<'static> {
    let selected = unit.focus == UnitField::DocumentList && idx == unit.selected_doc;
    let style = if selected { t.selected() } else { t.dim() };
    let prefix = if selected { "  ▶ " } else { "    " };
    Line::from(Span::styled(
        truncate_end(&format!("{prefix}📄 {doc}"), width),
        style,
    ))
}

impl Widget for FactoryModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < MIN_AREA.0 || area.height < MIN_AREA.1 {
            return;
        }
        let size = match &self.state.view {
            FactoryModalView::ModelPicker(picker) => {
                let theme = self.theme;
                return FactoryModelModal {
                    state: picker,
                    theme,
                }
                .render(area, buf);
            }
            FactoryModalView::NewFactory(dialog) => {
                return NewFactoryModal {
                    state: dialog,
                    theme: self.theme,
                }
                .render(area, buf);
            }
            FactoryModalView::BlueprintFile(dialog) => {
                return BlueprintFileModal {
                    state: dialog,
                    theme: self.theme,
                }
                .render(area, buf);
            }
            FactoryModalView::UnitEditor { unit, .. } => {
                return self.render_unit_modal(unit, area, buf);
            }
            FactoryModalView::List { .. } => LIST_SIZE,
            FactoryModalView::BlueprintEditor(_) => BLUEPRINT_SIZE,
        };
        let popup = centered_fixed(size.0, size.1, area);
        let t = self.theme;
        let inner = Popup::inner(popup);
        let width = usize::from(inner.width);
        let height = usize::from(inner.height);
        let (title, lines) = match &self.state.view {
            FactoryModalView::List {
                selected_idx,
                error,
            } => self.render_list(*selected_idx, error.as_deref(), width, height),
            FactoryModalView::BlueprintEditor(bp) => self.render_blueprint(bp, width, height),
            FactoryModalView::UnitEditor { .. }
            | FactoryModalView::ModelPicker(_)
            | FactoryModalView::NewFactory(_)
            | FactoryModalView::BlueprintFile(_) => return,
        };
        Popup::new(title, t.bold(t.accent_soft), t.fg(t.accent_soft)).render(popup, buf);
        if inner.width > 0 && inner.height > 0 {
            Paragraph::new(Text::from(lines)).render(inner, buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factories::{FactoryBlueprint, UnitSpec};
    use crate::tui::test_support::{buffer_text, render_widget};

    #[test]
    fn renders_list_blueprint_and_unit_views() {
        let theme = Theme::default();
        let mut store = FactoryStore::new_in_memory();
        let mut bp = FactoryBlueprint::new("Acme", Some("/tmp/acme".into()));
        bp.units.push(UnitSpec {
            title: "Backend API".into(),
            role: "Implements HTTP routes".into(),
            attached_documents: vec!["/docs/api.md".into()],
            work_in_sub_unit: true,
            agent_id: None,
            model: None,
            effort: None,
        });
        store.save_blueprint(&bp, None).unwrap();

        let list = buffer_text(&render_widget(
            FactoryModal {
                state: &FactoryModalState::list(0),
                store: &store,
                tab_groups: &TabGroupStore::new_in_memory(),
                sessions: &[],
                providers: &[],
                theme: &theme,
            },
            90,
            24,
        ));
        assert!(list.contains("❖ Factories"));
        assert!(list.contains("Acme"));
        assert!(list.contains("1 unit"));

        let bp_view = buffer_text(&render_widget(
            FactoryModal {
                state: &FactoryModalState {
                    view: FactoryModalView::BlueprintEditor(Box::new(
                        BlueprintEditorState::from_blueprint(&bp),
                    )),
                },
                store: &store,
                tab_groups: &TabGroupStore::new_in_memory(),
                sessions: &[],
                providers: &[],
                theme: &theme,
            },
            90,
            26,
        ));
        assert!(bp_view.contains("Edit Factory Blueprint"));
        assert!(bp_view.contains("Fixed dispatch-only Control Plane"));
        assert!(bp_view.contains("Backend API"));
        assert!(bp_view.contains("Save & Start Factory"));

        let unit_view = buffer_text(&render_widget(
            FactoryModal {
                state: &FactoryModalState {
                    view: FactoryModalView::UnitEditor {
                        blueprint: Box::new(BlueprintEditorState::from_blueprint(&bp)),
                        unit: Box::new(UnitEditorState::from_unit(0, &bp.units[0])),
                    },
                },
                store: &store,
                tab_groups: &TabGroupStore::new_in_memory(),
                sessions: &[],
                providers: &[],
                theme: &theme,
            },
            90,
            28,
        ));
        assert!(unit_view.contains("Edit Factory Unit"));
        assert!(unit_view.contains("Work in sub-unit"));
        assert!(unit_view.contains("/docs/api.md"));
    }

    /// Draws both editors of a blueprint whose agent may or may not block sub-agents.
    fn editors(blocks: bool) -> [String; 2] {
        let theme = Theme::default();
        let mut agent = crate::tui::test_support::sample_dashboard()
            .providers
            .remove(0);
        agent.supports_subagent_block = blocks;
        let mut bp = FactoryBlueprint::new("Acme", Some("/tmp/acme".into()));
        bp.agent_id = agent.agent_id.clone();
        bp.model = Some("big".into());
        for title in ["Backend API", "Frontend UI"] {
            bp.units.push(UnitSpec {
                title: title.into(),
                role: "Works".into(),
                ..UnitSpec::default()
            });
        }
        bp.units[1].agent_id = Some(agent.agent_id.clone());
        let editor = BlueprintEditorState::from_blueprint(&bp);
        let unit = FactoryModalView::UnitEditor {
            blueprint: Box::new(editor.clone()),
            unit: Box::new(UnitEditorState::from_unit(1, &bp.units[1])),
        };
        [FactoryModalView::BlueprintEditor(Box::new(editor)), unit].map(|view| {
            let modal = FactoryModal {
                state: &FactoryModalState { view },
                store: &FactoryStore::new_in_memory(),
                tab_groups: &TabGroupStore::new_in_memory(),
                sessions: &[],
                providers: std::slice::from_ref(&agent),
                theme: &theme,
            };
            buffer_text(&render_widget(modal, 80, 24))
        })
    }

    #[test]
    fn editors_warn_when_the_agent_cannot_block_subagents() {
        let [blueprint, unit] = editors(false);
        insta::assert_snapshot!("blueprint_editor_with_warning", blueprint);
        insta::assert_snapshot!("unit_editor_with_warning", unit);
    }

    #[test]
    fn editors_do_not_warn_when_the_agent_blocks_subagents() {
        let [blueprint, unit] = editors(true);
        insta::assert_snapshot!("blueprint_editor_without_warning", blueprint);
        insta::assert_snapshot!("unit_editor_without_warning", unit);
    }

    /// Draws the list and the blueprint editor at 80x24, both refusing the blueprint "Acme" whose
    /// units `titles` have no model.
    fn refusals(titles: &[String]) -> [String; 2] {
        let theme = Theme::default();
        let mut bp = FactoryBlueprint::new("Acme", None);
        bp.units.extend(titles.iter().map(|title| UnitSpec {
            title: title.clone(),
            role: "Works".into(),
            ..UnitSpec::default()
        }));
        let error = Some(bp.check_models().unwrap_err().to_string());
        let mut store = FactoryStore::new_in_memory();
        store.save_blueprint(&bp, None).unwrap();
        let mut editor = BlueprintEditorState::from_blueprint(&bp);
        editor.error.clone_from(&error);
        let list = FactoryModalView::List {
            selected_idx: 0,
            error,
        };
        [list, FactoryModalView::BlueprintEditor(Box::new(editor))].map(|view| {
            let modal = FactoryModal {
                state: &FactoryModalState { view },
                store: &store,
                tab_groups: &TabGroupStore::new_in_memory(),
                sessions: &[],
                providers: &[],
                theme: &theme,
            };
            buffer_text(&render_widget(modal, 80, 24))
        })
    }

    #[test]
    fn a_refused_start_names_every_unit_without_a_model() {
        let titles = ["Implementor", "Knowledge bank", "Planner", "Reviewer"];
        let titles = [&titles[..], &["Git maintainer", "Doc maintainer"]].concat();
        let [list, editor] = refusals(&titles.iter().map(ToString::to_string).collect::<Vec<_>>());
        insta::assert_snapshot!("list_with_refusal", list);
        insta::assert_snapshot!("blueprint_editor_with_refusal", editor);
    }

    #[test]
    fn a_refusal_that_is_too_long_ends_in_an_ellipsis_and_keeps_the_key_hints() {
        let titles: Vec<_> = (10..30)
            .map(|n| format!("Unit {n} {}", "x".repeat(50)))
            .collect();
        for (screen, key) in refusals(&titles)
            .iter()
            .zip(["[Enter] Start", "[Ctrl+S] Save"])
        {
            for shown in ["Unit 10", "Unit 14", "…", key] {
                assert!(screen.contains(shown), "{shown}: {screen}");
            }
        }
    }

    fn long_role_text() -> String {
        (1..=12)
            .map(|i| {
                format!(
                    "Paragraph {i:02}: implement, verify, and keep every invariant intact across all modules."
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn render_unit_screen(
        unit: &UnitEditorState,
        providers: &[ProviderManifest],
        w: u16,
        h: u16,
    ) -> String {
        let theme = Theme::default();
        let bp = FactoryBlueprint::new("Acme", Some("/tmp/acme".into()));
        let modal = FactoryModal {
            state: &FactoryModalState {
                view: FactoryModalView::UnitEditor {
                    blueprint: Box::new(BlueprintEditorState::from_blueprint(&bp)),
                    unit: Box::new(unit.clone()),
                },
            },
            store: &FactoryStore::new_in_memory(),
            tab_groups: &TabGroupStore::new_in_memory(),
            sessions: &[],
            providers,
            theme: &theme,
        };
        buffer_text(&render_widget(modal, w, h))
    }

    #[test]
    fn unit_editor_long_role_snapshots_at_80x24_and_120x40() {
        use crate::tui::keymap::EditCommand;

        let role = long_role_text();
        let chars = role.chars().count();
        let mut unit = UnitEditorState::new();
        unit.title.insert_str("Implementor");
        unit.role.insert_str(&role);
        unit.agent_id = Some("claude-code".into());
        unit.model.model = Some("opus".into());

        // Unfocused at 80x24 and 120x40: shows from top with ↓ count.
        unit.focus = UnitField::Title;
        insta::assert_snapshot!(
            "unit_editor_long_role_unfocused_80x24",
            render_unit_screen(&unit, &[], 80, 24)
        );
        insta::assert_snapshot!(
            "unit_editor_long_role_unfocused_120x40",
            render_unit_screen(&unit, &[], 120, 40)
        );

        // Focused with cursor at end, middle, and start at 80x24 and 120x40.
        unit.focus = UnitField::Role;
        insta::assert_snapshot!(
            "unit_editor_long_role_focused_end_80x24",
            render_unit_screen(&unit, &[], 80, 24)
        );
        insta::assert_snapshot!(
            "unit_editor_long_role_focused_end_120x40",
            render_unit_screen(&unit, &[], 120, 40)
        );

        for _ in 0..(chars / 2) {
            unit.role.apply(EditCommand::Left);
        }
        let mid_80x24 = render_unit_screen(&unit, &[], 80, 24);
        assert!(
            mid_80x24.contains("↑") && mid_80x24.contains("↓"),
            "{mid_80x24}"
        );
        insta::assert_snapshot!("unit_editor_long_role_focused_mid_80x24", mid_80x24);

        for _ in 0..chars {
            unit.role.apply(EditCommand::Left);
        }
        let start_80x24 = render_unit_screen(&unit, &[], 80, 24);
        assert!(
            start_80x24.contains("Paragraph 01") && start_80x24.contains("↓"),
            "{start_80x24}"
        );
        insta::assert_snapshot!("unit_editor_long_role_focused_start_80x24", start_80x24);
    }

    #[test]
    fn unit_editor_at_80x24_with_documents_warning_and_error_keeps_save_and_hints() {
        let mut agent = crate::tui::test_support::sample_dashboard()
            .providers
            .remove(0);
        agent.supports_subagent_block = false;
        let mut unit = UnitEditorState::new();
        unit.title.insert_str("Implementor");
        unit.role.insert_str(&long_role_text());
        unit.agent_id = Some(agent.agent_id.clone());
        unit.attached_documents = (1..=6).map(|i| format!("/docs/spec-{i}.md")).collect();
        unit.error = Some(
            "Role is limited to 2000 characters: 340 were not pasted when pasting a very long specification"
                .into(),
        );
        unit.focus = UnitField::Role;

        let out = render_unit_screen(&unit, std::slice::from_ref(&agent), 80, 24);
        for must_show in [
            "▶ Role:",
            "[ Save Unit ]",
            "[Ctrl+S] Save Unit",
            "340 were not pasted",
            "can't block sub-agents",
        ] {
            assert!(out.contains(must_show), "missing {must_show:?}:\n{out}");
        }
        insta::assert_snapshot!("unit_editor_80x24_docs_warning_error", out);
    }

    #[test]
    fn unit_editor_shows_focused_role_on_short_terminals() {
        let mut agent = crate::tui::test_support::sample_dashboard()
            .providers
            .remove(0);
        agent.supports_subagent_block = false;
        agent.display_name = "Very Long Agent Name ".repeat(12);

        let mut unit = UnitEditorState::new();
        unit.role.insert_str("Implement the parser");
        unit.focus = UnitField::Role;

        let short = render_unit_screen(&unit, &[], 80, 12);
        assert!(short.contains("▶ Role:"), "{short}");
        assert!(short.contains("Implement the parser"), "{short}");

        unit.agent_id = Some(agent.agent_id.clone());
        unit.error = Some("x ".repeat(90));
        let medium = render_unit_screen(&unit, std::slice::from_ref(&agent), 80, 18);
        assert!(medium.contains("▶ Role:"), "{medium}");
        assert!(medium.contains("Implement the parser"), "{medium}");
    }

    #[test]
    fn unit_editor_shows_selected_document_when_compressed_to_one_line() {
        let mut unit = UnitEditorState::new();
        unit.attached_documents = vec![
            "/docs/one.md".into(),
            "/docs/two.md".into(),
            "/docs/three.md".into(),
        ];
        unit.focus = UnitField::DocumentList;
        unit.selected_doc = 1;

        let out = render_unit_screen(&unit, &[], 80, 15);
        assert!(out.contains("/docs/two.md"), "{out}");
        assert!(out.contains("(2/3)"), "{out}");

        unit.selected_doc = 2;
        let out2 = render_unit_screen(&unit, &[], 80, 15);
        assert!(out2.contains("/docs/three.md"), "{out2}");
        assert!(out2.contains("(3/3)"), "{out2}");
    }
}
