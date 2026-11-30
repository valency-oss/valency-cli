//! Choice prompts own their cursor: only a labeled search field is editable.
use console::{Key, Term};
use inquire::error::InquireError;

use super::{count_error, theme};

/// Rank word matches ahead of domain-only matches, preserving Hub's order on ties.
fn matches(options: &[String], query: &str) -> Vec<usize> {
    let query = query.to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    let mut found: Vec<_> = options
        .iter()
        .enumerate()
        .filter_map(|(i, option)| {
            let text = option.to_lowercase();
            words.iter().all(|word| text.contains(word)).then(|| {
                let label = text.split(" (").next().unwrap_or(&text);
                let rank = if label == query {
                    0
                } else if label.starts_with(&query) {
                    1
                } else if words.iter().all(|w| label.contains(w)) {
                    2
                } else {
                    3
                };
                (rank, i)
            })
        })
        .collect();
    found.sort_by_key(|&(rank, i)| (rank, i));
    found.into_iter().map(|(_, i)| i).collect()
}

pub(super) struct Frame {
    pub(super) term: Term,
    pub(super) lines: usize,
}
impl Frame {
    pub(super) fn clear(&mut self) -> std::io::Result<()> {
        self.term.clear_last_lines(self.lines)?;
        self.lines = 0;
        Ok(())
    }
    pub(super) fn line(&mut self, text: &str) -> std::io::Result<()> {
        let width = usize::from(self.term.size().1.saturating_sub(1)).max(1);
        self.term
            .write_line(&console::truncate_str(text, width, "…"))?;
        self.lines += 1;
        Ok(())
    }
}
impl Drop for Frame {
    fn drop(&mut self) {
        let _ = self.term.show_cursor();
        let _ = self.term.flush();
    }
}

/// Cards are for short decisions; searchable lists keep their compact rows.
fn card_lines(option: &str, license: bool, width: usize, focused: bool) -> Vec<String> {
    let inner = width.saturating_sub(4).max(1);
    let (label, detail) = if license {
        option.split_once(": ").unwrap_or((option, ""))
    } else {
        (option, "")
    };
    let (top_left, top_right, side, bottom_left, bottom_right, rule) = if focused {
        ("┏", "┓", "┃", "┗", "┛", "━")
    } else {
        ("╭", "╮", "│", "╰", "╯", "─")
    };
    let border = |value: String| {
        if focused {
            theme::accent().apply_to(value).to_string()
        } else {
            theme::muted().apply_to(value).to_string()
        }
    };
    let row = |value: &str, title: bool| {
        let padding = " ".repeat(inner.saturating_sub(console::measure_text_width(value)));
        let text = if title {
            if focused {
                theme::accent().bold().apply_to(value).to_string()
            } else {
                theme::heading().apply_to(value).to_string()
            }
        } else {
            value.to_owned()
        };
        format!(
            "  {} {text}{padding} {}",
            border(side.to_owned()),
            border(side.to_owned())
        )
    };
    let mut lines = vec![format!(
        "  {}",
        border(format!("{top_left}{}{top_right}", rule.repeat(width - 2)))
    )];
    for (i, line) in wrap(label, inner.saturating_sub(2).max(1))
        .iter()
        .enumerate()
    {
        lines.push(row(
            &format!("{} {line}", if focused && i == 0 { "›" } else { " " }),
            true,
        ));
    }
    if !detail.is_empty() {
        for line in wrap(detail, inner.saturating_sub(2).max(1)) {
            lines.push(row(&format!("  {line}"), false));
        }
    }
    lines.push(format!(
        "  {}",
        border(format!(
            "{bottom_left}{}{bottom_right}",
            rule.repeat(width - 2)
        ))
    ));
    lines.push(String::new());
    lines
}

pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let current = lines.last_mut().expect("at least one line");
        if !current.is_empty()
            && console::measure_text_width(current) + 1 + console::measure_text_width(word) > width
        {
            lines.push(String::new());
        }
        let current = lines.last_mut().expect("at least one line");
        if !current.is_empty() {
            current.push(' ');
        }
        // Break unusually long tokens too, so the right border stays aligned.
        for character in word.chars() {
            let current = lines.last_mut().expect("at least one line");
            if console::measure_text_width(current)
                + console::measure_text_width(&character.to_string())
                > width
            {
                lines.push(character.to_string());
            } else {
                current.push(character);
            }
        }
    }
    lines
}

pub(super) fn ask(
    message: &str,
    help: &str,
    options: &[String],
    start: usize,
    limits: Option<(usize, usize)>,
) -> Result<Vec<usize>, InquireError> {
    if options.is_empty() {
        return Err(InquireError::InvalidConfiguration(
            "No choices available".into(),
        ));
    }
    let searchable = options.len() > 7
        || message.contains("field")
        || message.starts_with("Topics")
        || message == "Model or tool";
    let search_label = if message.contains("field") {
        "Search fields"
    } else if message.starts_with("Topics") {
        "Search topics"
    } else if message == "Model or tool" {
        "Search models"
    } else {
        "Search choices"
    };
    let mut frame = Frame {
        term: Term::buffered_stderr(),
        lines: 0,
    };
    let mut query = String::new();
    let mut cursor = start.min(options.len() - 1);
    let mut picked = Vec::new();
    let mut error = None;
    loop {
        frame.clear()?;
        frame.term.hide_cursor()?;
        frame.line(&format!("  {}", theme::heading().apply_to(message)))?;
        // Keep help concise on short terminals; long content remains word-wrapped.
        for line in theme::help(help, "").lines() {
            if !line.trim().is_empty() {
                frame.line(&format!("  {}", theme::muted().apply_to(line.trim())))?;
            }
        }
        frame.line("")?;
        let found = matches(options, &query);
        cursor = cursor.min(found.len().saturating_sub(1));
        if searchable {
            frame.line(&format!(
                "  {}  {}",
                theme::muted().apply_to(format!("{search_label}:")),
                query
            ))?;
            frame.line("")?;
        }
        let boxed = !searchable && limits.is_none() && options.len() <= 4;
        let card_width = usize::from(frame.term.size().1.saturating_sub(5)).clamp(10, 76);
        let page_size = if boxed {
            let height = options
                .iter()
                .map(|o| card_lines(o, message == "License", card_width, false).len())
                .max()
                .unwrap_or(1);
            (usize::from(frame.term.size().0).saturating_sub(frame.lines + 4) / height).clamp(1, 4)
        } else {
            usize::from(frame.term.size().0)
                .saturating_sub(frame.lines + 7)
                .clamp(1, 7)
        };
        let offset = cursor / page_size * page_size;
        if found.is_empty() {
            frame.line(&format!(
                "  {}",
                theme::muted().apply_to("No matches. Backspace to edit; Ctrl U to clear.")
            ))?;
        }
        for (position, &index) in found.iter().enumerate().skip(offset).take(page_size) {
            let focused = position == cursor;
            if boxed {
                for line in card_lines(&options[index], message == "License", card_width, focused) {
                    frame.line(&line)?;
                }
                continue;
            }
            let marker = if focused { "›" } else { " " };
            let check = if limits.is_some() {
                if picked.contains(&index) {
                    "[x] "
                } else {
                    "[ ] "
                }
            } else {
                ""
            };
            let (label, detail) = if message == "License" {
                options[index]
                    .split_once(": ")
                    .unwrap_or((&options[index], ""))
            } else {
                (&options[index][..], "")
            };
            let row = format!("  {marker} {check}{label}");
            frame.line(&if focused {
                theme::accent().bold().apply_to(row).to_string()
            } else {
                row
            })?;
            if !detail.is_empty() {
                for line in theme::help(detail, "").lines() {
                    frame.line(&format!("    {}", theme::muted().apply_to(line.trim())))?;
                }
            }
        }
        if !boxed {
            frame.line("")?;
        }
        if boxed && found.len() > page_size {
            frame.line(&format!(
                "  {}",
                theme::muted().apply_to(format!(
                    "{} of {} · ↑ ↓ for other choices",
                    cursor + 1,
                    found.len()
                ))
            ))?;
        }
        if let Some((_, max)) = limits {
            let names = picked
                .iter()
                .map(|&i| options[i].split(" (").next().unwrap_or(&options[i]))
                .collect::<Vec<_>>()
                .join(", ");
            frame.line(&format!(
                "  {}",
                theme::muted().apply_to(format!(
                    "Selected {} / {max}{}",
                    picked.len(),
                    if names.is_empty() {
                        String::new()
                    } else {
                        format!(" · {names}")
                    }
                ))
            ))?;
        }
        if searchable {
            frame.line(&format!(
                "  {}",
                theme::muted().apply_to(format!("{} matches", found.len()))
            ))?;
        }
        if let Some(ref error) = error {
            frame.line(&format!("  {}", theme::error().apply_to(error)))?;
        }
        let keys = if limits.is_some() {
            "↑ ↓ move · Space toggle · Enter continue · Esc stop"
        } else {
            "↑ ↓ move · Enter select · Esc stop"
        };
        let keys = if searchable {
            format!("{keys} · Ctrl U clear")
        } else {
            keys.to_owned()
        };
        for line in theme::help(&keys, "").lines() {
            frame.line(&format!("  {}", theme::muted().apply_to(line.trim())))?;
        }
        // Put the text cursor only in the explicitly labeled search input.
        let search_row = 2 + theme::help(help, "")
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();
        let done = if searchable {
            let up = frame.lines - search_row;
            // A Windows console moves the cursor at once but buffers text until flush.
            frame.term.flush()?;
            frame.term.move_cursor_up(up)?;
            let width = usize::from(frame.term.size().1.saturating_sub(2));
            frame.term.move_cursor_right(
                (2 + search_label.len() + 3 + console::measure_text_width(&query)).min(width),
            )?;
            frame.term.show_cursor()?;
            frame.term.flush()?;
            let key = frame.term.read_key_raw()?;
            frame.term.hide_cursor()?;
            frame.term.flush()?;
            // Moving left by more than the column underflows in a Windows console.
            frame.term.move_cursor_down(up)?;
            frame.term.write_str("\r")?;
            frame.term.flush()?;
            handle(
                key,
                &mut query,
                &mut cursor,
                &mut picked,
                &found,
                limits,
                searchable,
                &mut error,
            )?
        } else {
            frame.term.flush()?;
            let key = frame.term.read_key_raw()?;
            handle(
                key,
                &mut query,
                &mut cursor,
                &mut picked,
                &found,
                limits,
                searchable,
                &mut error,
            )?
        };
        if done {
            frame.clear()?;
            let answer = picked
                .iter()
                .map(|&i| options[i].split(": ").next().unwrap_or(&options[i]))
                .collect::<Vec<_>>()
                .join(", ");
            frame.line(&format!(
                "  {} {}  {}",
                theme::accent().apply_to("✓"),
                message,
                theme::muted().apply_to(if answer.is_empty() { "None" } else { &answer })
            ))?;
            frame.term.flush()?;
            return Ok(picked);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle(
    key: Key,
    query: &mut String,
    cursor: &mut usize,
    picked: &mut Vec<usize>,
    found: &[usize],
    limits: Option<(usize, usize)>,
    searchable: bool,
    error: &mut Option<String>,
) -> Result<bool, InquireError> {
    *error = None;
    match key {
        Key::Escape => return Err(InquireError::OperationCanceled),
        Key::CtrlC => return Err(InquireError::OperationInterrupted),
        Key::ArrowUp => *cursor = cursor.saturating_sub(1),
        Key::ArrowDown => *cursor = (*cursor + 1).min(found.len().saturating_sub(1)),
        Key::Home => *cursor = 0,
        Key::End => *cursor = found.len().saturating_sub(1),
        Key::Enter => {
            if let Some((min, max)) = limits {
                *error = count_error(picked.len(), min, max);
            } else if let Some(&index) = found.get(*cursor) {
                *picked = vec![index];
            } else {
                *error = Some("Choose a matching option.".into());
            }
            if error.is_none() {
                return Ok(true);
            }
        }
        Key::Char(' ') if limits.is_some() => {
            if let Some(&index) = found.get(*cursor) {
                if let Some(position) = picked.iter().position(|&i| i == index) {
                    picked.remove(position);
                } else if picked.len() < limits.unwrap().1 {
                    picked.push(index);
                } else {
                    *error = Some(format!("Choose up to {}.", limits.unwrap().1));
                }
            }
        }
        Key::Backspace if searchable => {
            query.pop();
            *cursor = 0;
        }
        Key::Char('\u{15}') if searchable => {
            query.clear();
            *cursor = 0;
        }
        Key::Char(c) if searchable && !c.is_control() => {
            query.push(c);
            *cursor = 0;
        }
        _ => {}
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_matches_multiple_words_and_prefers_field_over_domain() {
        let options = vec![
            "Social Sciences (Social Sciences)".into(),
            "Psychology (Social Sciences)".into(),
            "Computer Science (Physical Sciences)".into(),
        ];
        assert_eq!(matches(&options, "computer sci"), vec![2]);
        assert_eq!(matches(&options, "social"), vec![0, 1]);
        assert!(matches(&options, "unmatched").is_empty());
    }
    #[test]
    fn selections_survive_search_and_cannot_exceed_limit() {
        let mut query = String::new();
        let mut cursor = 0;
        let mut picked = vec![2];
        let mut error = None;
        handle(
            Key::Char(' '),
            &mut query,
            &mut cursor,
            &mut picked,
            &[5],
            Some((0, 1)),
            true,
            &mut error,
        )
        .unwrap();
        assert_eq!(picked, vec![2]);
        assert!(error.is_some());
        handle(
            Key::Char(' '),
            &mut query,
            &mut cursor,
            &mut picked,
            &[2],
            Some((0, 1)),
            true,
            &mut error,
        )
        .unwrap();
        assert!(picked.is_empty());
    }
}
