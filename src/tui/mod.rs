//! Terminal setup/teardown and list rendering shared by ostad's TUIs: the
//! setup wizard and the model picker.

use std::io::{self, Stdout};

use anyhow::{Context, Result};
use crossterm::cursor;
use crossterm::execute;
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style, Stylize};
use ratatui::widgets::{List, ListItem, ListState};

pub(crate) mod picker;
pub(crate) mod wizard;

// ---------------------------------------------------------------------------
// Terminal setup / teardown
// ---------------------------------------------------------------------------

pub(crate) fn setup_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    terminal::enable_raw_mode().context("could not enable raw mode")?;
    if let Err(err) = execute!(io::stdout(), EnterAlternateScreen) {
        let _ = terminal::disable_raw_mode();
        return Err(err).context("could not enter the alternate screen");
    }
    Terminal::new(CrosstermBackend::new(io::stdout())).map_err(|err| {
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
        anyhow::Error::new(err)
    })
}

pub(crate) fn teardown_terminal() {
    let _ = execute!(io::stdout(), LeaveAlternateScreen, cursor::Show);
    let _ = terminal::disable_raw_mode();
}

/// Restore the terminal on panic as well as on normal exit.
pub(crate) fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        teardown_terminal();
        default_hook(info);
    }));
}

pub(crate) fn render_list(frame: &mut ratatui::Frame<'_>, area: Rect, items: &[String], selected: usize) {
    let mut state = ListState::default();
    state.select(Some(selected));
    let list = List::new(
        items
            .iter()
            .map(|s| ListItem::new(s.as_str()))
            .collect::<Vec<_>>(),
    )
    .highlight_symbol("> ")
    .highlight_style(Style::new().fg(Color::Cyan).bold());
    frame.render_stateful_widget(list, area, &mut state);
}

#[cfg(test)]
pub(crate) fn row_text(buf: &ratatui::buffer::Buffer, y: u16, width: u16) -> String {
    (0..width)
        .map(|x| buf[(x, y)].symbol().to_string())
        .collect::<String>()
        .trim_end()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn list_marks_the_selected_item() {
        let items = vec!["alpha".to_string(), "beta".to_string()];
        let mut terminal = Terminal::new(TestBackend::new(30, 4)).unwrap();
        terminal
            .draw(|frame| render_list(frame, frame.area(), &items, 1))
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        assert_eq!(row_text(&buf, 0, 30), "  alpha");
        assert_eq!(row_text(&buf, 1, 30), "> beta");
    }
}
