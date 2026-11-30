//! CRediT assignment overview: keyboard grid with per-role and bulk actions.
use super::{
    menu::{Frame, wrap},
    theme,
};
use console::{Key, Term};
use inquire::error::InquireError;

pub struct RoleChoice {
    pub label: String,
    pub description: String,
    pub models: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub enum RoleAction {
    Assign(Vec<usize>),
    Remove(usize),
    Done,
    None,
}

pub(super) fn ask(roles: &[RoleChoice], start: usize) -> Result<RoleAction, InquireError> {
    if roles.is_empty() {
        return Err(InquireError::InvalidConfiguration(
            "Hub returned no CRediT roles".into(),
        ));
    }
    let mut frame = Frame {
        term: Term::buffered_stderr(),
        lines: 0,
    };
    let mut cursor = start.min(roles.len() - 1);
    let mut selected = Vec::new();
    let mut last_role = cursor;
    loop {
        frame.clear()?;
        frame.term.hide_cursor()?;
        let width = usize::from(frame.term.size().1.saturating_sub(5)).max(20);
        let columns = (width / 27).clamp(1, 3);
        let cell_width = (width - (columns - 1) * 2) / columns;
        let assigned = roles.iter().filter(|r| !r.models.is_empty()).count();
        frame.line(&format!(
            "  {}",
            theme::heading().apply_to("AI contributors · CRediT roles")
        ))?;
        frame.line(&format!(
            "  {}",
            theme::muted().apply_to("Assign models where they helped. Other roles can stay empty.")
        ))?;
        frame.line("")?;
        let visible_rows = usize::from(frame.term.size().0).saturating_sub(16).max(4) / 4;
        let continue_focused = cursor == roles.len();
        let continue_choice = RoleChoice {
            label: "Continue →".to_owned(),
            description: "Unassigned roles can stay empty.".to_owned(),
            models: vec![if assigned == 0 {
                "No AI contributions".to_owned()
            } else {
                format!(
                    "{assigned} {} assigned",
                    if assigned == 1 { "role" } else { "roles" }
                )
            }],
        };
        let offset_row = cursor / columns / visible_rows * visible_rows;
        for row in offset_row..(offset_row + visible_rows).min((roles.len() + 1).div_ceil(columns))
        {
            let cards = (0..columns)
                .filter_map(|col| {
                    let index = row * columns + col;
                    roles
                        .get(index)
                        .or_else(|| (index == roles.len()).then_some(&continue_choice))
                        .map(|role| {
                            cell(role, cell_width, cursor == index, selected.contains(&index))
                        })
                })
                .collect::<Vec<_>>();
            for line in 0..4 {
                frame.line(&format!(
                    "  {}",
                    cards
                        .iter()
                        .map(|card| card[line].clone())
                        .collect::<Vec<_>>()
                        .join("  ")
                ))?;
            }
        }
        frame.line("")?;
        let focused = roles.get(cursor).unwrap_or(&continue_choice);
        frame.line(&format!("  {}", theme::heading().apply_to(&focused.label)))?;
        for line in wrap(&focused.description, width).into_iter().take(2) {
            frame.line(&format!("  {}", theme::muted().apply_to(line)))?;
        }
        let models = if focused.models.is_empty() {
            "Optional · no AI contribution assigned".to_owned()
        } else {
            focused.models.join(", ")
        };
        frame.line(&format!("  {}", theme::accent().apply_to(models)))?;
        frame.line("")?;
        frame.line(&format!(
            "  {}",
            theme::muted().apply_to(format!(
                "{assigned} {} with AI contributions · {} selected",
                if assigned == 1 { "role" } else { "roles" },
                selected.len()
            ))
        ))?;
        for line in wrap(
            if continue_focused {
                "Enter continue · ← ↑ back to roles · Esc stop"
            } else {
                "↑ ↓ ← → move · Enter open · Space select · Tab to Continue"
            },
            width,
        ) {
            frame.line(&format!("  {line}"))?;
        }
        for line in wrap(
            if assigned == 0 {
                "A apply to all · N no AI used"
            } else {
                "A apply to all · R remove model · D continue"
            },
            width,
        ) {
            frame.line(&format!("  {}", theme::muted().apply_to(line)))?;
        }
        frame.term.flush()?;
        let action = match frame.term.read_key_raw()? {
            Key::Tab | Key::BackTab => {
                if continue_focused {
                    cursor = last_role;
                } else {
                    last_role = cursor;
                    cursor = roles.len();
                }
                None
            }
            Key::Enter if continue_focused => Some(if assigned == 0 {
                RoleAction::None
            } else {
                RoleAction::Done
            }),
            Key::ArrowLeft => {
                cursor = cursor.saturating_sub(1);
                None
            }
            Key::ArrowRight => {
                cursor = (cursor + 1).min(roles.len());
                None
            }
            Key::ArrowUp => {
                cursor = cursor.saturating_sub(columns);
                None
            }
            Key::ArrowDown => {
                cursor = (cursor + columns).min(roles.len());
                None
            }
            Key::Char(' ') if !continue_focused => {
                if let Some(i) = selected.iter().position(|&i| i == cursor) {
                    selected.remove(i);
                } else {
                    selected.push(cursor);
                }
                None
            }
            Key::Enter => Some(RoleAction::Assign(if selected.is_empty() {
                vec![cursor]
            } else {
                selected.clone()
            })),
            Key::Char('a' | 'A') => Some(RoleAction::Assign((0..roles.len()).collect())),
            Key::Char('r' | 'R') if !continue_focused && !focused.models.is_empty() => {
                Some(RoleAction::Remove(cursor))
            }
            Key::Char('d' | 'D') if assigned > 0 => Some(RoleAction::Done),
            Key::Char('n' | 'N') if assigned == 0 => Some(RoleAction::None),
            Key::Escape => {
                frame.clear()?;
                return Err(InquireError::OperationCanceled);
            }
            Key::CtrlC => {
                frame.clear()?;
                return Err(InquireError::OperationInterrupted);
            }
            _ => None,
        };
        if let Some(action) = action {
            frame.clear()?;
            frame.term.flush()?;
            return Ok(action);
        }
    }
}

fn cell(role: &RoleChoice, width: usize, focus: bool, selected: bool) -> Vec<String> {
    let edge = |text: String| {
        if focus || selected {
            theme::accent().apply_to(text).to_string()
        } else {
            theme::muted().apply_to(text).to_string()
        }
    };
    let (left, right, side, bottom_left, bottom_right, horizontal) = if focus {
        ("┏", "┓", "┃", "┗", "┛", "━")
    } else {
        ("╭", "╮", "│", "╰", "╯", "─")
    };
    let row = |text: String, heading: bool| {
        let clipped = console::truncate_str(&text, width - 4, "…");
        let padding = " ".repeat((width - 4).saturating_sub(console::measure_text_width(&clipped)));
        let text = if heading {
            theme::heading().apply_to(clipped).to_string()
        } else {
            clipped.into_owned()
        };
        format!(
            "{} {text}{padding} {}",
            edge(side.into()),
            edge(side.into())
        )
    };
    let summary = match role.models.as_slice() {
        [] => "Not assigned · optional".to_owned(),
        [model] => model.clone(),
        models => format!("{} +{}", models[0], models.len() - 1),
    };
    vec![
        edge(format!("{left}{}{right}", horizontal.repeat(width - 2))),
        row(
            format!(
                "{} {}",
                if selected {
                    "[x]"
                } else if focus {
                    " › "
                } else {
                    "   "
                },
                role.label
            ),
            true,
        ),
        row(summary, false),
        edge(format!(
            "{bottom_left}{}{bottom_right}",
            horizontal.repeat(width - 2)
        )),
    ]
}
