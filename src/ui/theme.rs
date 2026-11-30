//! Terminal presentation only. Never style machine-readable output.
use std::io::IsTerminal;

use console::Style;
use inquire::ui::{Attributes, Color, RenderConfig, StyleSheet, Styled};

pub fn interactive_output() -> bool {
    std::io::stderr().is_terminal() && std::env::var("TERM").as_deref() != Ok("dumb")
}

pub fn colors() -> bool {
    interactive_output()
        && std::env::var_os("NO_COLOR").is_none()
        && console::colors_enabled_stderr()
}

pub fn accent() -> Style {
    Style::new().for_stderr().cyan().force_styling(colors())
}

pub fn heading() -> Style {
    Style::new().for_stderr().bold().force_styling(colors())
}

pub fn muted() -> Style {
    Style::new().for_stderr().dim().force_styling(colors())
}

pub fn error() -> Style {
    Style::new()
        .for_stderr()
        .red()
        .bold()
        .force_styling(colors())
}

pub fn prompt() -> RenderConfig<'static> {
    let mut config = RenderConfig::empty();
    config.new_line_prefix = Some(Styled::new("  "));
    config.prompt_prefix = Styled::new("  ›");
    config.answered_prompt_prefix = Styled::new("  ✓");
    config.canceled_prompt_indicator = Styled::new("(not answered)");
    if colors() {
        let cyan = Color::DarkCyan;
        config.prompt_prefix = Styled::new("  ›").with_fg(cyan);
        config.answered_prompt_prefix = Styled::new("  ✓").with_fg(cyan);
        config.highlighted_option_prefix = Styled::new("›").with_fg(cyan);
        config.selected_checkbox = Styled::new("[x]").with_fg(cyan);
        config.prompt = StyleSheet::new().with_attr(Attributes::BOLD);
        config.selected_option = Some(StyleSheet::new());
        config.help_message = StyleSheet::new().with_fg(Color::DarkGrey);
        config.error_message.prefix = Styled::new("!").with_fg(Color::DarkRed);
    }
    config
}

pub fn help(description: &str, keys: &str) -> String {
    let text = if description.is_empty() {
        keys.to_owned()
    } else {
        format!("{description}\n{keys}")
    };
    // Inquire wraps at character boundaries. Wrap help at words first, reserving the
    // left margin and brackets, so long explanations remain readable in small windows.
    let width = usize::from(console::Term::stderr().size().1.saturating_sub(6)).max(12);
    text.lines()
        .flat_map(|line| {
            let mut lines = vec![String::new()];
            for word in line.split_whitespace() {
                let current = lines.last_mut().expect("at least one line");
                if !current.is_empty()
                    && console::measure_text_width(current) + 1 + console::measure_text_width(word)
                        > width
                {
                    lines.push(word.to_owned());
                } else {
                    if !current.is_empty() {
                        current.push(' ');
                    }
                    current.push_str(word);
                }
            }
            lines
        })
        .collect::<Vec<_>>()
        .join("\n   ")
}

pub fn folder() -> String {
    let Ok(cwd) = std::env::current_dir() else {
        return String::new();
    };
    if let Some(home) = std::env::var_os("HOME") {
        let home = std::path::PathBuf::from(home);
        // current_dir resolves aliases such as macOS /var → /private/var.
        let home = home.canonicalize().unwrap_or(home);
        if let Ok(relative) = cwd.strip_prefix(home) {
            if relative.as_os_str().is_empty() {
                return "~".to_owned();
            }
            return format!("~/{}", relative.display());
        }
    }
    cwd.display().to_string()
}
