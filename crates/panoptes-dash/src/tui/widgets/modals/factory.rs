//! Factory blueprints modal: list saved blueprints, edit a blueprint, and add/edit units.

use crate::factories::FactoryStore;
use crate::factory_choice::{agent_name, subagent_note};
use crate::text::{display_width, truncate_end, wrap_text_lines};
use crate::tui::keymap::{FACTORY_BLUEPRINT, FACTORY_LIST, FACTORY_UNIT, Placement, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::{
    BlueprintActionButton, BlueprintEditorState, BlueprintField, FactoryModalState,
    FactoryModalView, UnitEditorState, UnitField,
};
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::modals::FactoryModelModal;
use crate::tui::widgets::popup::Popup;
use crate::tui::widgets::text_input::TextInput;
use panoptes_dash_protocol::ProviderManifest;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const LIST_SIZE: (u16, u16) = (74, 18);
const BLUEPRINT_SIZE: (u16, u16) = (78, 24);
const UNIT_SIZE: (u16, u16) = (78, 24);
/// Most lines taken by the sub-agent warnings of a blueprint.
const MAX_WARNING_LINES: usize = 4;
const MIN_AREA: (u16, u16) = (20, 9);

/// Renders the active view of [`FactoryModalState`].
#[derive(Debug, Clone, Copy)]
pub struct FactoryModal<'a> {
    /// Modal state.
    pub state: &'a FactoryModalState,
    /// Saved factory blueprints and active instances.
    pub store: &'a FactoryStore,
    /// Known agents, for their names.
    pub providers: &'a [ProviderManifest],
    /// Colours.
    pub theme: &'a Theme,
}

impl FactoryModal<'_> {
    fn render_list(
        &self,
        selected_idx: usize,
        width: usize,
        height: usize,
    ) -> (String, Vec<Line<'static>>) {
        let t = self.theme;
        let blueprints = self.store.blueprints();
        let mut lines = vec![
            Line::from(Span::styled(
                truncate_end(
                    "Saved factory blueprints (each runs with a fixed Factory Manager):",
                    width,
                ),
                t.dim(),
            )),
            Line::from(""),
        ];

        let max_rows = height.saturating_sub(5).max(1);
        if blueprints.is_empty() {
            lines.push(Line::from(Span::styled(
                "  No saved factory blueprints yet. Press n to create one.",
                t.muted(),
            )));
        } else {
            let start = selected_idx.saturating_sub(max_rows.saturating_sub(1));
            for (idx, bp) in blueprints.iter().enumerate().skip(start).take(max_rows) {
                let active = self.store.is_factory(&bp.name);
                let marker = if idx == selected_idx { "▶ " } else { "  " };
                let badge = if active { " [running]" } else { "" };
                let unit_word = if bp.units.len() == 1 { "unit" } else { "units" };
                let row = format!(
                    "{marker}❖ {name} · {count} {unit_word}{badge}",
                    name = bp.name,
                    count = bp.units.len()
                );
                let style = if idx == selected_idx {
                    t.selected()
                } else if active {
                    t.bold(t.success)
                } else {
                    t.fg(t.text)
                };
                lines.push(Line::from(Span::styled(truncate_end(&row, width), style)));
            }
        }

        lines.push(Line::from(""));
        let entries = hints(FACTORY_LIST, Placement::Footer, |_| false);
        lines.push(Line::from(KeyHints::bracketed(&entries, t).spans(width)));
        (" ❖ Factories ".to_string(), lines)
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
            self.single_line_field(
                bp.focus == BlueprintField::Name,
                "Name:    ",
                &bp.name,
                "(factory name)",
                width,
            ),
            self.single_line_field(
                bp.focus == BlueprintField::Directory,
                "Folder:  ",
                &bp.cwd,
                "(current directory)",
                width,
            ),
            self.runs_on_line(
                bp.focus == BlueprintField::RunsOn,
                "Runs on: ",
                &bp.choice().label(self.providers),
                width,
            ),
            Line::from(vec![
                Span::styled("  Manager: ", t.dim()),
                Span::styled(
                    truncate_end(
                        &format!(
                            "Fixed dispatch-only Control Plane ({})",
                            agent_name(&bp.agent_id, self.providers)
                        ),
                        width.saturating_sub(11),
                    ),
                    t.muted(),
                ),
            ]),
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

        let unit_rows = height.saturating_sub(11 + warning_rows).max(2);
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
                let runs_on = u.own_choice().map_or_else(String::new, |choice| {
                    format!(" · {}", choice.label(self.providers))
                });
                format!("    • {}{docs}{sub}{runs_on}", u.title)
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
        if let Some(err) = &bp.error {
            lines.push(Line::from(Span::styled(
                truncate_end(err, width),
                t.bold(t.danger),
            )));
        } else {
            let help = match bp.focus {
                BlueprintField::Name => "Name for the factory blueprint and tab group",
                BlueprintField::Directory => "Working directory for manager and units",
                BlueprintField::RunsOn => "Enter: choose the agent, model and effort",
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

    fn render_unit(
        &self,
        bp: &BlueprintEditorState,
        unit: &UnitEditorState,
        width: usize,
    ) -> (String, Vec<Line<'static>>) {
        let t = self.theme;
        let title = if unit.editing_index.is_some() {
            " ❖ Edit Factory Unit "
        } else {
            " ❖ Add Factory Unit "
        };

        let mut lines = vec![
            self.single_line_field(
                unit.focus == UnitField::Title,
                "Title:     ",
                &unit.title,
                "(tile title, e.g. Backend API)",
                width,
            ),
            Line::from(""),
            self.single_line_field(
                unit.focus == UnitField::Role,
                "Role:      ",
                &unit.role,
                "(what this unit is responsible for)",
                width,
            ),
            self.runs_on_line(
                unit.focus == UnitField::RunsOn,
                "Runs on:   ",
                &unit.choice().map_or_else(
                    || format!("(blueprint: {})", bp.choice().label(self.providers)),
                    |choice| choice.label(self.providers),
                ),
                width,
            ),
            Line::from(""),
            self.single_line_field(
                unit.focus == UnitField::DocumentInput,
                "Attach doc:",
                &unit.doc_input,
                "(optional file path; Enter to attach)",
                width,
            ),
        ];

        if unit.attached_documents.is_empty() {
            lines.push(Line::from(Span::styled(
                "             (no documents attached)",
                t.muted(),
            )));
        } else {
            for (idx, doc) in unit.attached_documents.iter().take(4).enumerate() {
                let selected = unit.focus == UnitField::DocumentList && idx == unit.selected_doc;
                let style = if selected { t.selected() } else { t.dim() };
                let prefix = if selected { "  ▶ " } else { "    " };
                lines.push(Line::from(Span::styled(
                    truncate_end(&format!("{prefix}📄 {doc}"), width),
                    style,
                )));
            }
            if unit.attached_documents.len() > 4 {
                lines.push(Line::from(Span::styled(
                    format!("    … (+{} more)", unit.attached_documents.len() - 4),
                    t.muted(),
                )));
            }
        }

        let checkbox = if unit.work_in_sub_unit { "[x]" } else { "[ ]" };
        let sub_focused = unit.focus == UnitField::WorkInSubUnit;
        lines.push(Line::from(""));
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

        let agent_id = unit.agent_id.as_ref().unwrap_or(&bp.agent_id);
        if !unit.work_in_sub_unit
            && let Some(note) = subagent_note(agent_id, self.providers)
        {
            lines.extend(self.warning_lines(&[note], width));
        }

        let save_focused = unit.focus == UnitField::Save;
        lines.push(Line::from(""));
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

        lines.push(Line::from(""));
        if let Some(err) = &unit.error {
            lines.push(Line::from(Span::styled(
                truncate_end(err, width),
                t.bold(t.danger),
            )));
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
        (title.to_string(), lines)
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

    fn single_line_field(
        &self,
        focused: bool,
        label: &str,
        editor: &crate::tui::state::TextArea,
        placeholder: &str,
        width: usize,
    ) -> Line<'static> {
        let t = self.theme;
        if focused {
            let full = format!("▶ {label} ");
            return TextInput {
                editor,
                label: &full,
                theme: t,
            }
            .line();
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
            FactoryModalView::List { .. } => LIST_SIZE,
            FactoryModalView::BlueprintEditor(_) => BLUEPRINT_SIZE,
            FactoryModalView::UnitEditor { .. } => UNIT_SIZE,
        };
        let popup = centered_fixed(size.0, size.1, area);
        let t = self.theme;
        let inner = Popup::inner(popup);
        let width = usize::from(inner.width);
        let height = usize::from(inner.height);
        let (title, lines) = match &self.state.view {
            FactoryModalView::List { selected_idx } => {
                self.render_list(*selected_idx, width, height)
            }
            FactoryModalView::BlueprintEditor(bp) => self.render_blueprint(bp, width, height),
            FactoryModalView::UnitEditor { blueprint, unit } => {
                self.render_unit(blueprint, unit, width)
            }
            FactoryModalView::ModelPicker(_) => return,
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
                        BlueprintEditorState::from_blueprint(&bp, false),
                    )),
                },
                store: &store,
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
                        blueprint: Box::new(BlueprintEditorState::from_blueprint(&bp, false)),
                        unit: Box::new(UnitEditorState::from_unit(0, &bp.units[0])),
                    },
                },
                store: &store,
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
        let editor = BlueprintEditorState::from_blueprint(&bp, false);
        let unit = FactoryModalView::UnitEditor {
            blueprint: Box::new(editor.clone()),
            unit: Box::new(UnitEditorState::from_unit(0, &bp.units[0])),
        };
        [FactoryModalView::BlueprintEditor(Box::new(editor)), unit].map(|view| {
            let modal = FactoryModal {
                state: &FactoryModalState { view },
                store: &FactoryStore::new_in_memory(),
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
}
