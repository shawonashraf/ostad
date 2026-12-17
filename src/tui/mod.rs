//! Interactive ratatui wizard for `ostad setup`: pick a profile, pick a
//! scope, type in base URL / API key / model name, review and save.

use std::io::{self, Stdout};
use std::time::Duration;

use anyhow::{Context, Result};
use crossterm::cursor;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::db::Db;
use crate::mask_api_key;

/// What the wizard ended with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A configuration was upserted into the database.
    Saved { profile: String, scope: String },
    /// The user backed out without saving.
    Cancelled,
}

const NEW_PROFILE: &str = "+ New profile…";
const CUSTOM_SCOPE: &str = "+ Custom scope…";
const SCOPE_CHOICES: [&str; 4] = ["global", "claude", "codex", "vibe"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    ProfileList,
    ProfileNew,
    ScopeList,
    ScopeCustom,
    BaseUrl,
    ApiKey,
    ModelName,
    ContextWindow,
    Review,
}

impl Step {
    /// (step number, label) for the header line.
    fn progress(&self) -> (u8, &'static str) {
        match self {
            Step::ProfileList | Step::ProfileNew => (1, "Profile"),
            Step::ScopeList | Step::ScopeCustom => (2, "Scope"),
            Step::BaseUrl => (3, "Base URL"),
            Step::ApiKey => (4, "API key"),
            Step::ModelName => (5, "Model name"),
            Step::ContextWindow => (6, "Context window"),
            Step::Review => (7, "Review & save"),
        }
    }
}

/// Which field a text-input step commits into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextStep {
    Profile,
    Scope,
    BaseUrl,
    ApiKey,
    ModelName,
    ContextWindow,
}

struct Wizard {
    db: Db,
    step: Step,
    /// Existing profiles from the database (for step 1).
    profiles: Vec<String>,
    profile_idx: usize,
    scope_idx: usize,
    /// Free-text buffer for the current text step.
    input: String,
    /// The configuration being assembled.
    profile: String,
    scope: String,
    base_url: String,
    api_key: String,
    model_name: String,
    context_window: Option<i64>,
    /// True when the context window came from the endpoint's model listing.
    context_detected: bool,
    /// True when (profile, scope) already existed and is being edited.
    editing: bool,
    /// Validation message for the current step, cleared on every key.
    error: Option<String>,
}

impl Wizard {
    fn new(db: Db, profiles: Vec<String>) -> Self {
        let (step, input) = if profiles.is_empty() {
            // Nothing configured yet: go straight to naming a new profile.
            (Step::ProfileNew, "default".to_string())
        } else {
            (Step::ProfileList, String::new())
        };
        Self {
            db,
            step,
            profiles,
            profile_idx: 0,
            scope_idx: 0,
            input,
            profile: String::new(),
            scope: String::new(),
            base_url: String::new(),
            api_key: String::new(),
            model_name: String::new(),
            context_window: None,
            context_detected: false,
            editing: false,
            error: None,
        }
    }
}

/// Run the wizard to completion. Returns the outcome (saved or cancelled).
pub fn run_wizard(db: Db) -> Result<Outcome> {
    install_panic_hook();
    let profiles = db.profiles()?;
    let mut wizard = Wizard::new(db, profiles);
    let mut terminal = setup_terminal()?;
    let result = run_loop(&mut terminal, &mut wizard);
    teardown_terminal();
    result
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    wizard: &mut Wizard,
) -> Result<Outcome> {
    loop {
        terminal.draw(|frame| draw(frame, wizard))?;
        if !event::poll(Duration::from_millis(250))? {
            continue;
        }
        if let Event::Key(key) = event::read()?
            && let Some(outcome) = handle_key(wizard, key)
        {
            return Ok(outcome);
        }
    }
}

/// Returns Some(outcome) when the wizard is done (saved or cancelled).
fn handle_key(w: &mut Wizard, key: KeyEvent) -> Option<Outcome> {
    w.error = None;
    // Ctrl+C always cancels, even in raw mode where it is not a signal.
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return Some(Outcome::Cancelled);
    }
    match w.step {
        Step::ProfileList => profile_list_keys(w, key),
        Step::ProfileNew => text_step_keys(w, key, TextStep::Profile),
        Step::ScopeList => scope_list_keys(w, key),
        Step::ScopeCustom => text_step_keys(w, key, TextStep::Scope),
        Step::BaseUrl => text_step_keys(w, key, TextStep::BaseUrl),
        Step::ApiKey => text_step_keys(w, key, TextStep::ApiKey),
        Step::ModelName => text_step_keys(w, key, TextStep::ModelName),
        Step::ContextWindow => text_step_keys(w, key, TextStep::ContextWindow),
        Step::Review => review_keys(w, key),
    }
}

fn profile_list_keys(w: &mut Wizard, key: KeyEvent) -> Option<Outcome> {
    let last = w.profiles.len(); // index of the "+ New profile…" item
    match key.code {
        KeyCode::Esc => Some(Outcome::Cancelled),
        KeyCode::Up | KeyCode::Char('k') => {
            w.profile_idx = w.profile_idx.saturating_sub(1);
            None
        }
        KeyCode::Down | KeyCode::Char('j') => {
            w.profile_idx = (w.profile_idx + 1).min(last);
            None
        }
        KeyCode::Enter | KeyCode::Tab => {
            if w.profile_idx < last {
                w.profile = w.profiles[w.profile_idx].clone();
                w.step = Step::ScopeList;
            } else {
                w.step = Step::ProfileNew;
                w.input = "default".to_string();
            }
            None
        }
        _ => None,
    }
}

fn scope_list_keys(w: &mut Wizard, key: KeyEvent) -> Option<Outcome> {
    let last = SCOPE_CHOICES.len(); // index of the "+ Custom scope…" item
    match key.code {
        KeyCode::Esc => Some(Outcome::Cancelled),
        KeyCode::Up | KeyCode::Char('k') => {
            w.scope_idx = w.scope_idx.saturating_sub(1);
            None
        }
        KeyCode::Down | KeyCode::Char('j') => {
            w.scope_idx = (w.scope_idx + 1).min(last);
            None
        }
        KeyCode::Enter | KeyCode::Tab => {
            if w.scope_idx < last {
                w.scope = SCOPE_CHOICES[w.scope_idx].to_string();
                enter_base_url(w);
            } else {
                w.step = Step::ScopeCustom;
                w.input = String::new();
            }
            None
        }
        KeyCode::BackTab => {
            go_back(w);
            None
        }
        _ => None,
    }
}

fn text_step_keys(w: &mut Wizard, key: KeyEvent, which: TextStep) -> Option<Outcome> {
    match key.code {
        KeyCode::Esc => Some(Outcome::Cancelled),
        KeyCode::Tab | KeyCode::Enter => {
            if commit_text(w, which) {
                advance_from(w, which);
            }
            None
        }
        KeyCode::BackTab => {
            go_back(w);
            None
        }
        KeyCode::Char(c) => {
            w.input.push(c);
            None
        }
        KeyCode::Backspace => {
            w.input.pop();
            None
        }
        _ => None,
    }
}

fn review_keys(w: &mut Wizard, key: KeyEvent) -> Option<Outcome> {
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
            match w.db.upsert_config(
                &w.profile,
                &w.scope,
                &w.base_url,
                &w.api_key,
                &w.model_name,
                w.context_window,
            ) {
                Ok(()) => Some(Outcome::Saved {
                    profile: w.profile.clone(),
                    scope: w.scope.clone(),
                }),
                Err(err) => {
                    w.error = Some(format!("could not save: {err:#}"));
                    None
                }
            }
        }
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Some(Outcome::Cancelled),
        KeyCode::BackTab => {
            go_back(w);
            None
        }
        _ => None,
    }
}

/// Validate and store the current text buffer, returning false if invalid.
fn commit_text(w: &mut Wizard, which: TextStep) -> bool {
    let value = w.input.trim().to_string();
    match which {
        TextStep::ContextWindow => {
            // Optional field: empty means "leave it unset".
            if value.is_empty() {
                w.context_window = None;
                true
            } else {
                match value.parse::<i64>() {
                    Ok(n) if n > 0 => {
                        w.context_window = Some(n);
                        true
                    }
                    _ => {
                        w.error = Some(
                            "Context window must be a positive whole number of tokens, or empty to skip."
                                .to_string(),
                        );
                        false
                    }
                }
            }
        }
        _ => {
            if value.is_empty() {
                w.error = Some("This field is required — type something first.".to_string());
                return false;
            }
            match which {
                TextStep::Profile => w.profile = value,
                TextStep::Scope => w.scope = value,
                TextStep::BaseUrl => w.base_url = value,
                TextStep::ApiKey => w.api_key = value,
                TextStep::ModelName => w.model_name = value,
                TextStep::ContextWindow => {}
            }
            true
        }
    }
}

fn advance_from(w: &mut Wizard, which: TextStep) {
    match which {
        TextStep::Profile => w.step = Step::ScopeList,
        TextStep::Scope => enter_base_url(w),
        TextStep::BaseUrl => {
            w.step = Step::ApiKey;
            w.input = w.api_key.clone();
        }
        TextStep::ApiKey => {
            w.step = Step::ModelName;
            w.input = w.model_name.clone();
        }
        TextStep::ModelName => {
            w.step = Step::ContextWindow;
            w.context_detected = false;
            // The endpoint's own number beats anything typed earlier.
            if let Some(max) =
                crate::endpoint::max_input_tokens(&w.base_url, &w.api_key, &w.model_name)
            {
                w.context_window = Some(max);
                w.context_detected = true;
            }
            w.input = context_window_input(w.context_window);
        }
        TextStep::ContextWindow => w.step = Step::Review,
    }
}

fn context_window_input(window: Option<i64>) -> String {
    match window {
        Some(n) => n.to_string(),
        None => String::new(),
    }
}

/// Move from the scope step into the base-URL step, pre-filling existing
/// values when this (profile, scope) pair is already configured.
fn enter_base_url(w: &mut Wizard) {
    w.editing = false;
    if let Ok(Some(existing)) = w.db.get_config(&w.profile, &w.scope) {
        w.base_url = existing.base_url;
        w.api_key = existing.api_key;
        w.model_name = existing.model_name;
        w.context_window = existing.context_window;
        w.editing = true;
    }
    w.step = Step::BaseUrl;
    w.input = w.base_url.clone();
}

fn go_back(w: &mut Wizard) {
    w.step = match w.step {
        Step::ProfileList => Step::ProfileList,
        Step::ProfileNew => {
            if w.profiles.is_empty() {
                Step::ProfileNew
            } else {
                Step::ProfileList
            }
        }
        Step::ScopeList => {
            if w.profiles.is_empty() {
                Step::ProfileNew
            } else {
                Step::ProfileList
            }
        }
        Step::ScopeCustom => Step::ScopeList,
        Step::BaseUrl => Step::ScopeList,
        Step::ApiKey => Step::BaseUrl,
        Step::ModelName => Step::ApiKey,
        Step::ContextWindow => Step::ModelName,
        Step::Review => Step::ContextWindow,
    };
    // Re-seed the input buffer for text steps.
    match w.step {
        Step::ProfileNew => {
            w.input = if w.profile.is_empty() {
                "default".to_string()
            } else {
                w.profile.clone()
            }
        }
        Step::ScopeCustom => w.input = w.scope.clone(),
        Step::BaseUrl => w.input = w.base_url.clone(),
        Step::ApiKey => w.input = w.api_key.clone(),
        Step::ModelName => w.input = w.model_name.clone(),
        Step::ContextWindow => w.input = context_window_input(w.context_window),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn draw(frame: &mut ratatui::Frame<'_>, w: &mut Wizard) {
    let area = frame.area();
    let width = area.width.clamp(44, 68).min(area.width);
    let height = area.height.clamp(12, 18).min(area.height);
    let block_area = Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, block_area);

    let (num, label) = w.step.progress();
    let block = Block::new()
        .borders(Borders::ALL)
        .title(format!(" ostad setup · Step {num}/7 · {label} "));
    let inner = block.inner(block_area);
    frame.render_widget(block, block_area);

    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);

    draw_content(frame, chunks[1], w);
    draw_status(frame, chunks[2], w);
    draw_hints(frame, chunks[3], w);
}

fn draw_content(frame: &mut ratatui::Frame<'_>, area: Rect, w: &mut Wizard) {
    match w.step {
        Step::ProfileList => {
            let mut items: Vec<String> = w.profiles.clone();
            items.push(NEW_PROFILE.to_string());
            let idx = w.profile_idx;
            render_list(frame, area, &items, idx);
        }
        Step::ScopeList => {
            let mut items: Vec<String> = SCOPE_CHOICES.iter().map(|s| s.to_string()).collect();
            items.push(CUSTOM_SCOPE.to_string());
            let idx = w.scope_idx;
            render_list(frame, area, &items, idx);
        }
        Step::ProfileNew
        | Step::ScopeCustom
        | Step::BaseUrl
        | Step::ApiKey
        | Step::ModelName
        | Step::ContextWindow => render_text_input(frame, area, w),
        Step::Review => render_review(frame, area, w),
    }
}

fn render_list(frame: &mut ratatui::Frame<'_>, area: Rect, items: &[String], selected: usize) {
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

fn render_text_input(frame: &mut ratatui::Frame<'_>, area: Rect, w: &Wizard) {
    let label = match w.step {
        Step::ProfileNew => "New profile name",
        Step::ScopeCustom => "New scope name",
        Step::BaseUrl => "Base URL",
        Step::ApiKey => "API key",
        Step::ModelName => "Model name",
        Step::ContextWindow => "Context window (optional)",
        _ => return,
    };
    let masked = w.step == Step::ApiKey;
    let display = if masked {
        "*".repeat(w.input.chars().count())
    } else {
        w.input.clone()
    };
    let line = Line::from(vec![
        Span::raw(format!("{label}: ")),
        Span::raw(display),
        Span::styled("█", Style::new().fg(Color::Black).bg(Color::White)),
    ]);
    let chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(area);
    frame.render_widget(Paragraph::new(line), chunks[0]);

    let hint = match w.step {
        Step::ApiKey => "Stored as-is; only ever displayed masked.",
        Step::ProfileNew => "Short name like 'default', 'local', 'cloud'.",
        Step::ScopeCustom => "Any scope name; 'global' covers every shagred in the profile.",
        Step::BaseUrl => "e.g. http://localhost:2023/litellm",
        Step::ContextWindow if w.context_detected => {
            "Detected from the endpoint: the model's maximum input context. Override, or clear to skip."
        }
        Step::ContextWindow => "Max context tokens, e.g. 1048576. Enter on empty to skip.",
        _ => "",
    };
    if !hint.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                hint,
                Style::new().fg(Color::DarkGray),
            )))
            .wrap(Wrap { trim: false }),
            chunks[1],
        );
    }
}

fn render_review(frame: &mut ratatui::Frame<'_>, area: Rect, w: &Wizard) {
    let note = if w.editing {
        "This will OVERWRITE the existing configuration."
    } else {
        "This will create a new configuration."
    };
    let lines = vec![
        Line::from(format!("Profile : {}", w.profile)),
        Line::from(format!("Scope   : {}", w.scope)),
        Line::from(format!("Base URL: {}", w.base_url)),
        Line::from(format!("API key : {}", mask_api_key(&w.api_key))),
        Line::from(format!("Model   : {}", w.model_name)),
        Line::from(format!(
            "Context : {}",
            match w.context_window {
                Some(n) => format!("{n} tokens"),
                None => "(agent default)".to_string(),
            }
        )),
        Line::from(""),
        Line::from(note),
        Line::from(""),
        Line::from(vec![
            Span::styled("y", Style::new().fg(Color::Green).bold()),
            Span::raw("/Enter) save      "),
            Span::styled("n", Style::new().fg(Color::Red).bold()),
            Span::raw("/Esc) cancel"),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn draw_status(frame: &mut ratatui::Frame<'_>, area: Rect, w: &Wizard) {
    let line = if let Some(err) = &w.error {
        Line::from(Span::styled(format!("✗ {err}"), Style::new().fg(Color::Red)))
    } else if w.editing
        && matches!(
            w.step,
            Step::BaseUrl | Step::ApiKey | Step::ModelName | Step::ContextWindow | Step::Review
        )
    {
        Line::from(Span::styled(
            format!("Editing existing configuration for {}/{}.", w.profile, w.scope),
            Style::new().fg(Color::Yellow),
        ))
    } else {
        Line::from("")
    };
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_hints(frame: &mut ratatui::Frame<'_>, area: Rect, w: &Wizard) {
    let hint = match w.step {
        Step::ProfileList | Step::ScopeList => {
            "↑/↓ move · Enter/Tab select · Shift+Tab back · Esc/Ctrl+C quit"
        }
        _ => "Enter/Tab next · Shift+Tab back · Esc/Ctrl+C quit",
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            hint,
            Style::new().fg(Color::DarkGray),
        ))),
        area,
    );
}

// ---------------------------------------------------------------------------
// Terminal setup / teardown
// ---------------------------------------------------------------------------

fn setup_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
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

fn teardown_terminal() {
    let _ = execute!(io::stdout(), LeaveAlternateScreen, cursor::Show);
    let _ = terminal::disable_raw_mode();
}

/// Restore the terminal on panic as well as on normal exit.
fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        teardown_terminal();
        default_hook(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn row_text(buf: &ratatui::buffer::Buffer, y: u16, width: u16) -> String {
        (0..width)
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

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
