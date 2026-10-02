use std::io::{self, Write};

use crossterm::event::{read, Event, KeyCode};
use crossterm::terminal;

pub fn render_picker(labels: &[String], index: usize) -> String {
    labels
        .iter()
        .enumerate()
        .map(|(i, label)| format!("{} {label}", if i == index { "▸" } else { " " }))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Interactive arrow-key picker on stderr. Returns the chosen label or None.
pub fn pick_label(labels: &[String]) -> io::Result<Option<String>> {
    if labels.is_empty() {
        return Ok(None);
    }
    let mut index = 0usize;
    let paint = |index: usize| {
        eprint!("\r{}\n", render_picker(labels, index));
        let _ = io::stderr().flush();
    };
    paint(index);
    terminal::enable_raw_mode()?;
    let result = (|| -> io::Result<Option<String>> {
        loop {
            match read()? {
                Event::Key(key) => match key.code {
                    KeyCode::Char('c') | KeyCode::Char('q') | KeyCode::Esc => break Ok(None),
                    KeyCode::Enter => break Ok(labels.get(index).cloned()),
                    KeyCode::Up | KeyCode::Char('k') => {
                        index = (index + labels.len() - 1) % labels.len();
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        index = (index + 1) % labels.len();
                    }
                    _ => continue,
                },
                _ => continue,
            }
            eprint!("\x1b[{}A", labels.len());
            paint(index);
        }
    })();
    let _ = terminal::disable_raw_mode();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_the_selected_row() {
        let labels = vec!["a".to_string(), "b".to_string()];
        assert_eq!(render_picker(&labels, 1), "  a\n▸ b");
    }
}
