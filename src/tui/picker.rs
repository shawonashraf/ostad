//! The model picker: choose a provider, then a model from its live listing.

use std::io::Stdout;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use super::{install_panic_hook, render_list, setup_terminal, teardown_terminal};
use crate::config::Provider;
use crate::endpoint::ModelInfo;

/// A provider and the model chosen from its listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub provider: Provider,
    pub model: ModelInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    ProviderList,
    Fetching,
    ModelList,
}

impl Step {
    /// (step number, label) for the header line.
    fn progress(&self) -> (u8, &'static str) {
        match self {
            Step::ProviderList => (1, "Provider"),
            Step::Fetching | Step::ModelList => (2, "Model"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PickerEvent {
    Stay,
    Cancelled,
    Failed(String),
    Selected(Selection),
}

pub(crate) struct Picker {
    providers: Vec<Provider>,
    step: Step,
    provider_idx: usize,
    models: Vec<ModelInfo>,
    model_idx: usize,
    selected: Option<Selection>,
}

impl Picker {
    fn new(providers: Vec<Provider>) -> Self {
        // With a single provider there is nothing to choose, so skip the
        // provider step and fetch its models straight away. An empty list
        // also lands here; begin_fetch() then yields None and the fetch step
        // reports the failure, so nothing panics.
        let step = if providers.len() > 1 {
            Step::ProviderList
        } else {
            Step::Fetching
        };
        Self {
            providers,
            step,
            provider_idx: 0,
            models: Vec::new(),
            model_idx: 0,
            selected: None,
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> PickerEvent {
        match self.step {
            Step::ProviderList => self.provider_list_keys(key),
            // The fetch is synchronous and bounded (10s connect / 10s global),
            // so there is nothing to interrupt.
            Step::Fetching => PickerEvent::Stay,
            Step::ModelList => self.model_list_keys(key),
        }
    }

    /// The provider whose models are being fetched; None outside the fetch
    /// step, or when there is no provider to fetch.
    fn begin_fetch(&self) -> Option<&Provider> {
        match self.step {
            Step::Fetching => self.providers.get(self.provider_idx),
            _ => None,
        }
    }

    fn finish_fetch(&mut self, result: Result<Vec<ModelInfo>>) -> PickerEvent {
        match result {
            Ok(models) if !models.is_empty() => {
                self.models = models;
                self.model_idx = 0;
                self.step = Step::ModelList;
                PickerEvent::Stay
            }
            Ok(_) => {
                let message = match self.begin_fetch() {
                    Some(provider) => format!(
                        "provider {} ({}) lists no models",
                        provider.name, provider.base_url
                    ),
                    None => "the endpoint lists no models".to_string(),
                };
                PickerEvent::Failed(message)
            }
            Err(err) => PickerEvent::Failed(format!("{err:#}")),
        }
    }

    // Only the picker's tests read the finished selection; the run loop
    // consumes `selected` directly.
    #[allow(dead_code)]
    fn selection(&self) -> Option<&Selection> {
        self.selected.as_ref()
    }

    fn provider_list_keys(&mut self, key: KeyEvent) -> PickerEvent {
        if is_cancel(key) {
            return PickerEvent::Cancelled;
        }
        // The provider step only exists when there is more than one provider.
        let last = self.providers.len() - 1;
        match key.code {
            KeyCode::Esc => PickerEvent::Cancelled,
            KeyCode::Up | KeyCode::Char('k') => {
                self.provider_idx = self.provider_idx.saturating_sub(1);
                PickerEvent::Stay
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.provider_idx = (self.provider_idx + 1).min(last);
                PickerEvent::Stay
            }
            KeyCode::Enter | KeyCode::Tab => {
                self.step = Step::Fetching;
                PickerEvent::Stay
            }
            _ => PickerEvent::Stay,
        }
    }

    fn model_list_keys(&mut self, key: KeyEvent) -> PickerEvent {
        if is_cancel(key) {
            return PickerEvent::Cancelled;
        }
        // The model list is only entered with a non-empty listing.
        let last = self.models.len() - 1;
        match key.code {
            KeyCode::Esc => PickerEvent::Cancelled,
            KeyCode::Up | KeyCode::Char('k') => {
                self.model_idx = self.model_idx.saturating_sub(1);
                PickerEvent::Stay
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.model_idx = (self.model_idx + 1).min(last);
                PickerEvent::Stay
            }
            KeyCode::Enter | KeyCode::Tab => {
                let selection = Selection {
                    provider: self.providers[self.provider_idx].clone(),
                    model: self.models[self.model_idx].clone(),
                };
                self.selected = Some(selection.clone());
                PickerEvent::Selected(selection)
            }
            KeyCode::BackTab => {
                // Only meaningful when there was a provider step to go back to.
                if self.providers.len() > 1 {
                    self.step = Step::ProviderList;
                }
                PickerEvent::Stay
            }
            _ => PickerEvent::Stay,
        }
    }
}

/// Ctrl+C cancels everywhere it is handled; in raw mode it is an ordinary key.
fn is_cancel(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c')
}

/// Run the picker to completion. Returns the chosen provider and model, or
/// None if the user cancelled. Fetch failures and empty listings are errors
/// whose messages name the provider's base URL.
pub fn run_picker(
    providers: Vec<Provider>,
    fetch: impl Fn(&Provider) -> Result<Vec<ModelInfo>>,
) -> Result<Option<Selection>> {
    if providers.is_empty() {
        bail!("no providers configured; run `ostad setup` first");
    }
    install_panic_hook();
    let mut picker = Picker::new(providers);
    let mut terminal = setup_terminal()?;
    let result = run_loop(&mut terminal, &mut picker, fetch);
    teardown_terminal();
    result
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    picker: &mut Picker,
    fetch: impl Fn(&Provider) -> Result<Vec<ModelInfo>>,
) -> Result<Option<Selection>> {
    loop {
        terminal.draw(|frame| draw(frame, picker))?;
        if picker.step == Step::Fetching {
            // Draw first so the progress message is on screen while the
            // synchronous fetch blocks.
            let outcome = match picker.begin_fetch().cloned() {
                Some(provider) => picker.finish_fetch(fetch(&provider)),
                // Safety net for an empty provider list; run_picker rejects
                // those up front, so this never fires in practice.
                None => picker.finish_fetch(Err(anyhow!("no provider to list models from"))),
            };
            if let PickerEvent::Failed(message) = outcome {
                return Err(anyhow!(message));
            }
            continue;
        }
        if !event::poll(Duration::from_millis(250))? {
            continue;
        }
        if let Event::Key(key) = event::read()? {
            match picker.handle_key(key) {
                PickerEvent::Cancelled => return Ok(None),
                PickerEvent::Selected(selection) => return Ok(Some(selection)),
                PickerEvent::Failed(message) => return Err(anyhow!(message)),
                PickerEvent::Stay => {}
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn draw(frame: &mut ratatui::Frame<'_>, picker: &Picker) {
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

    let (num, label) = picker.step.progress();
    let block = Block::new()
        .borders(Borders::ALL)
        .title(format!(" ostad call · Step {num}/2 · {label} "));
    let inner = block.inner(block_area);
    frame.render_widget(block, block_area);

    let chunks = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).split(inner);
    draw_content(frame, chunks[0], picker);
    draw_hints(frame, chunks[1], picker);
}

fn draw_content(frame: &mut ratatui::Frame<'_>, area: Rect, picker: &Picker) {
    match picker.step {
        Step::ProviderList => {
            let items: Vec<String> = picker
                .providers
                .iter()
                .map(|provider| provider.name.clone())
                .collect();
            render_list(frame, area, &items, picker.provider_idx);
        }
        Step::Fetching => {
            let message = match picker.begin_fetch() {
                Some(provider) => format!("Fetching models from {}…", provider.base_url),
                None => "Fetching models…".to_string(),
            };
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    message,
                    Style::new().fg(Color::DarkGray),
                )))
                .wrap(Wrap { trim: false }),
                area,
            );
        }
        Step::ModelList => {
            let items: Vec<String> = picker.models.iter().map(model_label).collect();
            render_list(frame, area, &items, picker.model_idx);
        }
    }
}

/// One model row: its id, plus the context window when the listing reports one.
fn model_label(model: &ModelInfo) -> String {
    match model.context_window {
        Some(window) => format!("{}  {window} ctx", model.id),
        None => model.id.clone(),
    }
}

fn draw_hints(frame: &mut ratatui::Frame<'_>, area: Rect, picker: &Picker) {
    let hint = match picker.step {
        Step::ModelList if picker.providers.len() > 1 => {
            "↑/↓ move · Enter/Tab select · Shift+Tab back · Esc/Ctrl+C quit"
        }
        Step::Fetching => "",
        _ => "↑/↓ move · Enter/Tab select · Esc/Ctrl+C quit",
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

    fn providers(n: usize) -> Vec<Provider> {
        (0..n)
            .map(|i| {
                Provider::new(&format!("p{i}"), &format!("http://p{i}"), &format!("k{i}")).unwrap()
            })
            .collect()
    }

    fn models() -> Vec<ModelInfo> {
        vec![
            ModelInfo {
                id: "alpha".into(),
                context_window: Some(128000),
            },
            ModelInfo {
                id: "beta".into(),
                context_window: None,
            },
        ]
    }

    #[test]
    fn single_provider_skips_the_provider_step() {
        let p = Picker::new(providers(1));
        assert!(matches!(p.step, Step::Fetching));
        assert!(p.begin_fetch().is_some());
    }

    #[test]
    fn multiple_providers_start_at_the_provider_list() {
        let p = Picker::new(providers(2));
        assert!(matches!(p.step, Step::ProviderList));
        assert!(p.begin_fetch().is_none());
    }

    #[test]
    fn selecting_a_provider_then_models_yields_the_selection() {
        let mut p = Picker::new(providers(2));
        // Down and 'j' both move toward p1; the second move clamps at the last item.
        assert!(matches!(
            p.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
            PickerEvent::Stay
        ));
        assert!(matches!(
            p.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE)),
            PickerEvent::Stay
        ));
        assert!(matches!(
            p.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            PickerEvent::Stay
        ));
        assert_eq!(
            p.begin_fetch().map(|provider| provider.name.as_str()),
            Some("p1")
        );
        // A successful fetch lands on the model list.
        assert!(matches!(
            p.finish_fetch(Ok(models())),
            PickerEvent::Stay
        ));
        assert!(matches!(p.step, Step::ModelList));
        // Enter on alpha selects provider p1 with model alpha.
        let expected = Selection {
            provider: Provider::new("p1", "http://p1", "k1").unwrap(),
            model: ModelInfo {
                id: "alpha".into(),
                context_window: Some(128000),
            },
        };
        let event = p.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        match event {
            PickerEvent::Selected(selection) => assert_eq!(selection, expected),
            other => panic!("Enter on a model must yield Selected, got {other:?}"),
        }
        assert_eq!(p.selection(), Some(&expected));
    }

    #[test]
    fn fetch_failure_propagates_as_an_error() {
        let mut p = Picker::new(providers(1));
        let ev = p.finish_fetch(Err(anyhow::anyhow!("boom")));
        assert!(matches!(ev, PickerEvent::Failed(msg) if msg.contains("boom")));
    }

    #[test]
    fn empty_listing_is_an_error_not_an_empty_picker() {
        let mut p = Picker::new(providers(1));
        let ev = p.finish_fetch(Ok(vec![]));
        assert!(matches!(ev, PickerEvent::Failed(msg) if msg.contains("no models")));
    }

    #[test]
    fn cancel_returns_no_selection() {
        let mut p = Picker::new(providers(2));
        assert!(matches!(
            p.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            PickerEvent::Cancelled
        ));
        assert!(p.selection().is_none());
    }

    #[test]
    fn model_rows_show_context_window_when_reported() {
        let mut p = Picker::new(providers(1));
        assert!(matches!(p.finish_fetch(Ok(models())), PickerEvent::Stay));
        let mut terminal = Terminal::new(TestBackend::new(50, 12)).unwrap();
        terminal.draw(|frame| draw(frame, &p)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let row = |needle: &str| -> String {
            (0..buf.area.height)
                .map(|y| row_text(&buf, y, buf.area.width))
                .find(|text| text.contains(needle))
                .unwrap_or_else(|| panic!("no rendered row contains {needle:?}"))
        };
        let alpha = row("alpha");
        assert!(alpha.contains("128000"), "alpha row: {alpha:?}");
        let beta = row("beta");
        assert!(
            !beta.chars().any(|c| c.is_ascii_digit()),
            "beta row must not show a context number: {beta:?}"
        );
    }
}
