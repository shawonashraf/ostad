//! Interactive ratatui wizard for `ostad setup`: pick an existing provider
//! or name a new one, type in base URL / API key, test the connection, and
//! review before saving into the TOML provider store.

use std::io::Stdout;
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use super::{install_panic_hook, render_list, setup_terminal, teardown_terminal};
use crate::config::{self, Config, Provider};
use crate::endpoint::ModelInfo;
use crate::mask_api_key;

/// What the wizard ended with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A provider was upserted into the config and saved to disk.
    Saved { name: String },
    /// The user backed out without saving.
    Cancelled,
}

const NEW_PROVIDER: &str = "+ New provider…";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    ProviderList,
    Name,
    BaseUrl,
    ApiKey,
    ConnTest,
    Review,
}

impl Step {
    /// (step number, label) for the header line.
    fn progress(&self) -> (u8, &'static str) {
        match self {
            Step::ProviderList | Step::Name => (1, "Provider"),
            Step::BaseUrl => (2, "Base URL"),
            Step::ApiKey => (3, "API key"),
            Step::ConnTest => (4, "Connection test"),
            Step::Review => (5, "Review & save"),
        }
    }
}

/// Which field a text-input step commits into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextStep {
    Name,
    BaseUrl,
    ApiKey,
}

/// The outcome of the connection test, once it has run.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ConnTest {
    /// Not run yet; the terminal loop runs the fetch on the next pass.
    Pending,
    /// The listing came back; `examples` holds up to three model ids.
    Passed { count: usize, examples: Vec<String> },
    /// The endpoint could not be reached or answered; saving is never blocked.
    Failed(String),
}

impl ConnTest {
    fn is_pending(&self) -> bool {
        matches!(self, ConnTest::Pending)
    }
}

/// What a key press did to the wizard. Saving is only ever an intent: the
/// terminal loop commits the provider and writes the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyResult {
    Stay,
    Cancelled,
    /// Review was confirmed; the caller commits and saves.
    Save,
}

struct Wizard {
    step: Step,
    /// Existing providers, for step 1 and for pre-filling an edit.
    providers: Vec<Provider>,
    provider_idx: usize,
    /// Free-text buffer for the current text step.
    input: String,
    /// The provider being assembled.
    name: String,
    base_url: String,
    api_key: String,
    /// True when an existing provider is being edited (and will be overwritten).
    editing: bool,
    /// The connection-test outcome for the current base URL / API key.
    test: ConnTest,
    /// Validation message for the current step, cleared on every key.
    error: Option<String>,
}

impl Wizard {
    fn new(providers: Vec<Provider>) -> Self {
        let (step, input) = if providers.is_empty() {
            // Nothing configured yet: go straight to naming a new provider.
            (Step::Name, String::new())
        } else {
            (Step::ProviderList, String::new())
        };
        Self {
            step,
            providers,
            provider_idx: 0,
            input,
            name: String::new(),
            base_url: String::new(),
            api_key: String::new(),
            editing: false,
            test: ConnTest::Pending,
            error: None,
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> KeyResult {
        self.error = None;
        // Ctrl+C always cancels, even in raw mode where it is not a signal.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return KeyResult::Cancelled;
        }
        // Other Control combinations are shortcuts, not text: without this
        // guard Ctrl+A would insert an 'a' into the field being edited.
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return KeyResult::Stay;
        }
        match self.step {
            Step::ProviderList => self.provider_list_keys(key),
            Step::Name => self.text_step_keys(key, TextStep::Name),
            Step::BaseUrl => self.text_step_keys(key, TextStep::BaseUrl),
            Step::ApiKey => self.text_step_keys(key, TextStep::ApiKey),
            Step::ConnTest => self.conn_test_keys(key),
            Step::Review => self.review_keys(key),
        }
    }

    fn provider_list_keys(&mut self, key: KeyEvent) -> KeyResult {
        let last = self.providers.len(); // index of the "+ New provider…" item
        match key.code {
            KeyCode::Esc => KeyResult::Cancelled,
            KeyCode::Up | KeyCode::Char('k') => {
                self.provider_idx = self.provider_idx.saturating_sub(1);
                KeyResult::Stay
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.provider_idx = (self.provider_idx + 1).min(last);
                KeyResult::Stay
            }
            KeyCode::Enter | KeyCode::Tab => {
                if self.provider_idx < last {
                    self.start_editing(self.provider_idx);
                } else {
                    // Start clean: never carry a previously edited provider's
                    // fields over into a new one.
                    self.editing = false;
                    self.name = String::new();
                    self.base_url = String::new();
                    self.api_key = String::new();
                    self.step = Step::Name;
                    self.input = String::new();
                }
                KeyResult::Stay
            }
            _ => KeyResult::Stay,
        }
    }

    /// Pick an existing provider: pre-fill its fields and move to the base
    /// URL, which the user may change (the save overwrites in place).
    fn start_editing(&mut self, idx: usize) {
        let existing = self.providers[idx].clone();
        self.name = existing.name;
        self.base_url = existing.base_url;
        self.api_key = existing.api_key;
        self.editing = true;
        self.step = Step::BaseUrl;
        self.input = self.base_url.clone();
    }

    fn text_step_keys(&mut self, key: KeyEvent, which: TextStep) -> KeyResult {
        match key.code {
            KeyCode::Esc => KeyResult::Cancelled,
            KeyCode::Tab | KeyCode::Enter => {
                if self.commit_text(which) {
                    self.advance_from(which);
                }
                KeyResult::Stay
            }
            KeyCode::BackTab => {
                self.go_back();
                KeyResult::Stay
            }
            KeyCode::Char(c) => {
                self.input.push(c);
                KeyResult::Stay
            }
            KeyCode::Backspace => {
                self.input.pop();
                KeyResult::Stay
            }
            _ => KeyResult::Stay,
        }
    }

    fn conn_test_keys(&mut self, key: KeyEvent) -> KeyResult {
        match key.code {
            KeyCode::Esc => KeyResult::Cancelled,
            KeyCode::Enter | KeyCode::Tab => {
                self.step = Step::Review;
                KeyResult::Stay
            }
            KeyCode::BackTab => {
                self.go_back();
                KeyResult::Stay
            }
            _ => KeyResult::Stay,
        }
    }

    fn review_keys(&mut self, key: KeyEvent) -> KeyResult {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => KeyResult::Save,
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => KeyResult::Cancelled,
            KeyCode::BackTab => {
                self.go_back();
                KeyResult::Stay
            }
            _ => KeyResult::Stay,
        }
    }

    /// Record the fetch result; called by the terminal loop while the test
    /// is pending. Success keeps the step and shows the listing; failure
    /// keeps the step and shows a warning — either way Enter moves on.
    fn finish_fetch(&mut self, result: Result<Vec<ModelInfo>>) {
        self.test = match result {
            Ok(models) => ConnTest::Passed {
                count: models.len(),
                examples: models.iter().take(3).map(|m| m.id.clone()).collect(),
            },
            Err(err) => ConnTest::Failed(format!("{err:#}")),
        };
    }

    /// Validate and store the current text buffer, returning false if invalid.
    fn commit_text(&mut self, which: TextStep) -> bool {
        let value = self.input.trim().to_string();
        if value.is_empty() {
            self.error = Some("This field is required — type something first.".to_string());
            return false;
        }
        match which {
            TextStep::Name => {
                if let Err(err) = check_name(&value) {
                    self.error = Some(err);
                    return false;
                }
                self.name = value;
            }
            TextStep::BaseUrl => self.base_url = value,
            TextStep::ApiKey => self.api_key = value,
        }
        true
    }

    /// True when saving will replace an existing provider: either the user
    /// picked one to edit, or a "new" provider reuses an existing name.
    fn overwrites_existing(&self) -> bool {
        self.providers.iter().any(|p| p.name == self.name)
    }

    fn advance_from(&mut self, which: TextStep) {
        match which {
            TextStep::Name => {
                self.step = Step::BaseUrl;
                self.input = self.base_url.clone();
            }
            TextStep::BaseUrl => {
                self.step = Step::ApiKey;
                self.input = self.api_key.clone();
            }
            TextStep::ApiKey => {
                self.step = Step::ConnTest;
                self.test = ConnTest::Pending;
            }
        }
    }

    fn go_back(&mut self) {
        self.step = match self.step {
            Step::ProviderList => Step::ProviderList,
            Step::Name => {
                if self.providers.is_empty() {
                    Step::Name
                } else {
                    Step::ProviderList
                }
            }
            Step::BaseUrl => {
                if self.editing {
                    Step::ProviderList
                } else {
                    Step::Name
                }
            }
            Step::ApiKey => Step::BaseUrl,
            Step::ConnTest => Step::ApiKey,
            Step::Review => Step::ConnTest,
        };
        // Re-seed the input buffer for text steps.
        match self.step {
            Step::Name => self.input = self.name.clone(),
            Step::BaseUrl => self.input = self.base_url.clone(),
            Step::ApiKey => self.input = self.api_key.clone(),
            _ => {}
        }
    }
}

/// Validate a candidate provider name by running it through `Provider::new`,
/// which owns the name rules. The stand-ins for the fields not collected yet
/// are valid under every rule `Provider::new` applies today, so any error is
/// about the name.
fn check_name(name: &str) -> std::result::Result<(), String> {
    Provider::new(name, "https://placeholder.invalid", "placeholder").map(|_| ())
}

/// Build the provider from the wizard's fields and upsert it into `config`,
/// returning the stored name. Validation already happened at each step, so
/// this only fails if the rules ever drift.
fn commit(w: &Wizard, config: &mut Config) -> std::result::Result<String, String> {
    let provider = Provider::new(&w.name, &w.base_url, &w.api_key)?;
    let name = provider.name.clone();
    config.upsert(provider);
    Ok(name)
}

/// Run the wizard to completion. Takes the loaded config, upserts on save,
/// and persists through `config::save`.
pub fn run_wizard(mut config: Config) -> Result<Outcome> {
    install_panic_hook();
    let mut wizard = Wizard::new(config.providers.clone());
    let mut terminal = setup_terminal()?;
    let result = run_loop(&mut terminal, &mut wizard, &mut config, &crate::endpoint::list_models);
    teardown_terminal();
    result
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    wizard: &mut Wizard,
    config: &mut Config,
    fetch: &dyn Fn(&str, &str) -> Result<Vec<ModelInfo>>,
) -> Result<Outcome> {
    loop {
        terminal.draw(|frame| draw(frame, wizard))?;
        if wizard.step == Step::ConnTest && wizard.test.is_pending() {
            // Draw first so the "testing" message is on screen while the
            // synchronous fetch blocks.
            let result = fetch(&wizard.base_url, &wizard.api_key);
            wizard.finish_fetch(result);
            continue;
        }
        if !event::poll(Duration::from_millis(250))? {
            continue;
        }
        if let Event::Key(key) = event::read()? {
            match wizard.handle_key(key) {
                KeyResult::Cancelled => return Ok(Outcome::Cancelled),
                KeyResult::Save => {
                    let name = match commit(wizard, config) {
                        Ok(name) => name,
                        Err(err) => {
                            wizard.error = Some(err);
                            continue;
                        }
                    };
                    if let Err(err) = config::save(config) {
                        wizard.error = Some(format!("could not save: {err:#}"));
                        continue;
                    }
                    return Ok(Outcome::Saved { name });
                }
                KeyResult::Stay => {}
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn draw(frame: &mut ratatui::Frame<'_>, w: &Wizard) {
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
        .title(format!(" ostad setup · Step {num}/5 · {label} "));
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

fn draw_content(frame: &mut ratatui::Frame<'_>, area: Rect, w: &Wizard) {
    match w.step {
        Step::ProviderList => {
            let mut items: Vec<String> = w.providers.iter().map(|p| p.name.clone()).collect();
            items.push(NEW_PROVIDER.to_string());
            render_list(frame, area, &items, w.provider_idx);
        }
        Step::Name | Step::BaseUrl | Step::ApiKey => render_text_input(frame, area, w),
        Step::ConnTest => render_conn_test(frame, area, w),
        Step::Review => render_review(frame, area, w),
    }
}

fn render_text_input(frame: &mut ratatui::Frame<'_>, area: Rect, w: &Wizard) {
    let label = match w.step {
        Step::Name => "Provider name",
        Step::BaseUrl => "Base URL",
        Step::ApiKey => "API key",
        _ => return,
    };
    let masked = w.step == Step::ApiKey;
    let display = if masked {
        "*".repeat(w.input.chars().count())
    } else {
        w.input.clone()
    };
    let chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(area);
    // The cursor always sits at the end of the buffer, so a long value is
    // shown as a tail that fits the row instead of being clipped mid-input.
    let label_width = label.chars().count() + 2; // "Label: "
    let input_width = (chunks[0].width as usize).saturating_sub(label_width + 1); // cursor cell
    let line = Line::from(vec![
        Span::raw(format!("{label}: ")),
        Span::raw(tail_window(&display, input_width)),
        Span::styled("█", Style::new().fg(Color::Black).bg(Color::White)),
    ]);
    frame.render_widget(Paragraph::new(line), chunks[0]);

    let hint = match w.step {
        Step::Name => "Short name like 'default', 'local', 'cloud'.",
        Step::BaseUrl => "e.g. http://localhost:2023/litellm",
        Step::ApiKey => "Stored as-is; only ever displayed masked.",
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

/// Show the end of a long input so the cursor stays visible: when the text
/// does not fit `width` cells, keep a tail and mark the hidden prefix with
/// an ellipsis.
fn tail_window(text: &str, width: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if width == 0 || chars.len() <= width {
        return text.to_string();
    }
    let keep = width - 1; // one cell for the ellipsis
    let start = chars.len() - keep;
    format!("…{}", chars[start..].iter().collect::<String>())
}

fn render_conn_test(frame: &mut ratatui::Frame<'_>, area: Rect, w: &Wizard) {
    let lines = match &w.test {
        ConnTest::Pending => vec![Line::from(Span::styled(
            "Testing connection…",
            Style::new().fg(Color::DarkGray),
        ))],
        ConnTest::Passed { count, examples } => {
            let mut lines = vec![Line::from(Span::styled(
                format!(
                    "✓ Connected: {count} model{} found",
                    if *count == 1 { "" } else { "s" }
                ),
                Style::new().fg(Color::Green),
            ))];
            lines.extend(examples.iter().map(|id| Line::from(format!("  · {id}"))));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Enter to continue.",
                Style::new().fg(Color::DarkGray),
            )));
            lines
        }
        ConnTest::Failed(err) => vec![
            Line::from(Span::styled(
                "⚠ Could not test the connection; you can still save.",
                Style::new().fg(Color::Yellow),
            )),
            Line::from(err.clone()),
            Line::from(""),
            Line::from(Span::styled(
                "Enter to continue.",
                Style::new().fg(Color::DarkGray),
            )),
        ],
    };
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn render_review(frame: &mut ratatui::Frame<'_>, area: Rect, w: &Wizard) {
    let note = if w.overwrites_existing() {
        format!("This will OVERWRITE the existing provider '{}'.", w.name)
    } else {
        "This will create a new provider.".to_string()
    };
    let connection = match &w.test {
        ConnTest::Passed { count, .. } => format!(
            "✓ Connected: {count} model{} found",
            if *count == 1 { "" } else { "s" }
        ),
        ConnTest::Failed(err) => format!("⚠ Not verified: {err}"),
        ConnTest::Pending => "Not run yet".to_string(),
    };
    let lines = vec![
        Line::from(format!("Name       : {}", w.name)),
        Line::from(format!("Base URL   : {}", w.base_url)),
        Line::from(format!("API key    : {}", mask_api_key(&w.api_key))),
        Line::from(format!("Connection : {connection}")),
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
            Step::BaseUrl | Step::ApiKey | Step::ConnTest | Step::Review
        )
    {
        Line::from(Span::styled(
            format!("Editing existing provider '{}'.", w.name),
            Style::new().fg(Color::Yellow),
        ))
    } else {
        Line::from("")
    };
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_hints(frame: &mut ratatui::Frame<'_>, area: Rect, w: &Wizard) {
    // Only advertise Shift+Tab where a handler actually exists.
    let hint = match w.step {
        Step::ProviderList => "↑/↓ move · Enter/Tab select · Esc/Ctrl+C quit",
        Step::Name if w.providers.is_empty() => "Enter/Tab next · Esc/Ctrl+C quit",
        Step::Review => "y/Enter save · n/Esc cancel · Shift+Tab back",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::row_text;
    use ratatui::backend::TestBackend;

    fn press(w: &mut Wizard, code: KeyCode) {
        assert_eq!(w.handle_key(KeyEvent::new(code, KeyModifiers::NONE)), KeyResult::Stay);
    }

    fn type_into(w: &mut Wizard, text: &str) {
        for c in text.chars() {
            press(w, KeyCode::Char(c));
        }
    }

    fn models() -> Vec<ModelInfo> {
        vec![
            ModelInfo { id: "alpha".into(), context_window: Some(128000) },
            ModelInfo { id: "beta".into(), context_window: None },
            ModelInfo { id: "gamma".into(), context_window: None },
            ModelInfo { id: "delta".into(), context_window: None },
        ]
    }

    fn rendered_rows(w: &Wizard) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
        terminal.draw(|frame| draw(frame, w)).unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| row_text(&buf, y, buf.area.width))
            .collect()
    }

    #[test]
    fn no_providers_skips_straight_to_the_name_step() {
        let w = Wizard::new(vec![]);
        assert!(matches!(w.step, Step::Name));
        assert!(w.providers.is_empty());
    }

    #[test]
    fn name_step_shows_provider_new_errors_inline() {
        let mut w = Wizard::new(vec![]);
        type_into(&mut w, "a/b");
        press(&mut w, KeyCode::Enter);
        // The error names the rule and the step does not advance.
        assert!(matches!(w.step, Step::Name));
        let err = w.error.as_deref().unwrap_or("");
        assert!(err.contains('/'), "error must name the '/' rule: {err:?}");
    }

    #[test]
    fn review_masks_the_api_key() {
        let mut w = Wizard::new(vec![]);
        type_into(&mut w, "local");
        press(&mut w, KeyCode::Enter);
        type_into(&mut w, "http://localhost:2023/litellm");
        press(&mut w, KeyCode::Enter);
        type_into(&mut w, "sk-abcdefghij9f0e");
        press(&mut w, KeyCode::Enter);
        assert!(matches!(w.step, Step::ConnTest));
        w.finish_fetch(Ok(models()));
        press(&mut w, KeyCode::Enter);
        assert!(matches!(w.step, Step::Review));
        let rows = rendered_rows(&w);
        assert!(
            rows.iter().any(|row| row.contains("sk-...9f0e")),
            "review must show the masked key: {rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains("sk-abcdefghij9f0e")),
            "review must never show the full key: {rows:?}"
        );
    }

    #[test]
    fn control_keys_do_not_type_into_text_fields() {
        let mut w = Wizard::new(vec![]);
        for c in ['a', 'u', 'w'] {
            w.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
        }
        assert!(w.input.is_empty(), "Control+letter must not insert text: {:?}", w.input);
        type_into(&mut w, "ok");
        assert_eq!(w.input, "ok", "ordinary typing must still work");
        assert!(matches!(
            w.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            KeyResult::Cancelled
        ));
    }

    #[test]
    fn long_input_keeps_the_typed_tail_visible() {
        assert_eq!(tail_window("short", 10), "short");
        assert_eq!(tail_window("abcdef", 6), "abcdef");
        assert_eq!(tail_window("abcdefghij", 4), "…hij");

        let mut w = Wizard::new(vec![]);
        type_into(&mut w, "local");
        press(&mut w, KeyCode::Enter);
        let long = "http://localhost:2023/litellm/v1/with/a/very/long/path/tail";
        type_into(&mut w, long);
        let rows = rendered_rows(&w);
        let row = rows
            .iter()
            .find(|row| row.contains("Base URL: "))
            .unwrap_or_else(|| panic!("no Base URL input row: {rows:?}"));
        assert!(row.contains('…'), "long input must mark the hidden prefix: {row:?}");
        assert!(row.contains("tail"), "the end of the input must stay visible: {row:?}");
        assert!(!row.contains(long), "the start must scroll out of view: {row:?}");
    }

    #[test]
    fn saving_upserts_by_name() {
        let mut config = Config::default();
        config.upsert(Provider::new("litellm", "http://old:2023/v1", "sk-old").unwrap());
        let mut w = Wizard::new(config.providers.clone());
        // Pick the existing "litellm": editing mode, fields pre-filled.
        press(&mut w, KeyCode::Enter);
        assert!(w.editing);
        assert_eq!(w.name, "litellm");
        assert_eq!(w.input, "http://old:2023/v1");
        assert!(matches!(w.step, Step::BaseUrl));
        // Replace the base URL.
        for _ in 0..w.input.chars().count() {
            press(&mut w, KeyCode::Backspace);
        }
        type_into(&mut w, "http://new:2023/v1");
        press(&mut w, KeyCode::Enter);
        // The API key arrives pre-filled; accept it.
        assert_eq!(w.input, "sk-old");
        press(&mut w, KeyCode::Enter);
        w.finish_fetch(Ok(models()));
        press(&mut w, KeyCode::Enter);
        assert!(matches!(w.step, Step::Review));
        assert_eq!(w.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)), KeyResult::Save);
        let name = commit(&w, &mut config).unwrap();
        assert_eq!(name, "litellm");
        assert_eq!(config.providers.len(), 1, "upsert must not add a second provider");
        let saved = config.get("litellm").unwrap();
        assert_eq!(saved.base_url, "http://new:2023/v1");
        assert_eq!(saved.api_key, "sk-old");
    }

    #[test]
    fn new_provider_with_an_existing_name_warns_about_overwrite() {
        let mut config = Config::default();
        config.upsert(Provider::new("litellm", "http://old:2023/v1", "sk-old").unwrap());
        let mut w = Wizard::new(config.providers.clone());
        // Start a brand-new provider and reuse an existing name.
        press(&mut w, KeyCode::Down);
        press(&mut w, KeyCode::Enter);
        assert!(!w.editing, "the new-provider path must not set editing");
        type_into(&mut w, "litellm");
        press(&mut w, KeyCode::Enter);
        type_into(&mut w, "http://new:2023/v1");
        press(&mut w, KeyCode::Enter);
        type_into(&mut w, "sk-new");
        press(&mut w, KeyCode::Enter);
        w.finish_fetch(Ok(models()));
        press(&mut w, KeyCode::Enter);
        assert!(matches!(w.step, Step::Review));
        // The review must say the save replaces the existing provider.
        let rows = rendered_rows(&w);
        assert!(
            rows.iter().any(|row| row.contains("OVERWRITE")),
            "review must warn about the overwrite: {rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains("create a new provider")),
            "review must not claim it creates a provider: {rows:?}"
        );
    }

    #[test]
    fn connection_test_failure_never_blocks_saving() {
        let mut w = Wizard::new(vec![]);
        type_into(&mut w, "local");
        press(&mut w, KeyCode::Enter);
        type_into(&mut w, "http://unreachable:2023/v1");
        press(&mut w, KeyCode::Enter);
        type_into(&mut w, "sk-test-key");
        press(&mut w, KeyCode::Enter);
        // The key step always hands over to the connection test...
        assert!(matches!(w.step, Step::ConnTest));
        assert!(matches!(w.test, ConnTest::Pending));
        // ...and the outcome of the fetch never blocks the flow.
        w.finish_fetch(Err(anyhow::anyhow!("could not reach http://unreachable:2023/v1: connection refused")));
        assert!(matches!(w.step, Step::ConnTest));
        assert!(matches!(w.test, ConnTest::Failed(_)));
        // The test screen shows the warning and the error (the error may
        // wrap, so match a prefix that stays on one rendered row).
        let rows = rendered_rows(&w);
        assert!(
            rows.iter().any(|row| row.contains("could not reach")),
            "the test screen must show the error: {rows:?}"
        );
        press(&mut w, KeyCode::Enter);
        // Review is reached regardless, and shows the failure note.
        assert!(matches!(w.step, Step::Review));
        let rows = rendered_rows(&w);
        assert!(
            rows.iter().any(|row| row.contains("Not verified")),
            "review must show the failure note: {rows:?}"
        );
        // Saving still succeeds.
        assert_eq!(w.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)), KeyResult::Save);
        let mut config = Config::default();
        assert_eq!(commit(&w, &mut config).unwrap(), "local");
        assert_eq!(config.providers.len(), 1);
    }
}
