mod cli;
mod config;
mod endpoint;
mod runner;
mod shagred;
mod tui;

use std::io::IsTerminal;

use anyhow::{Result, bail};
use clap::Parser;

use cli::{Cli, Command};
use shagred::Shagred;

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Setup => cmd_setup(),
        Command::Call { shagred, extra } => cmd_call(shagred, &extra),
        Command::List => cmd_list(),
        Command::Remove { name } => cmd_remove(&name),
    }
}

fn cmd_setup() -> Result<()> {
    require_interactive_terminal("setup")?;
    let config = config::load()?;
    match tui::wizard::run_wizard(config)? {
        tui::wizard::Outcome::Saved { name } => {
            println!("Saved provider '{name}'.");
        }
        tui::wizard::Outcome::Cancelled => println!("Setup cancelled; nothing was saved."),
    }
    Ok(())
}

fn cmd_call(shagred: Shagred, extra: &[String]) -> Result<()> {
    let config = config::load()?;
    if config.providers.is_empty() {
        bail!("No providers yet. Run `ostad setup` to add one.");
    }
    require_interactive_terminal("call")?;
    let providers = config.providers;
    match tui::picker::run_picker(providers, |p| {
        endpoint::list_models(&p.base_url, &p.api_key)
    })? {
        None => println!("Cancelled; nothing launched."),
        Some(sel) => {
            let spec = shagred::LaunchSpec {
                provider_name: sel.provider.name,
                base_url: sel.provider.base_url,
                api_key: sel.provider.api_key,
                model: sel.model.id,
                context_window: sel.model.context_window,
            };
            let env = shagred::prepare(shagred, &spec, &config::runtime_root()?)?;
            runner::run(shagred, extra, &env);
        }
    }
    Ok(())
}

/// The TUIs read keys from stdin and draw to stdout, so both streams must be
/// terminals: a piped stdin has no keys to read, and a redirected stdout
/// would capture the alternate-screen escape codes instead of showing a TUI.
fn require_interactive_terminal(command: &str) -> Result<()> {
    let stdin_is_tty = std::io::stdin().is_terminal();
    let stdout_is_tty = std::io::stdout().is_terminal();
    if let Some(stream) = non_tty_stream(stdin_is_tty, stdout_is_tty) {
        bail!(
            "`ostad {command}` needs an interactive terminal, but {stream} is not a TTY. \
             Run it directly in your terminal, not through a pipe or command runner."
        );
    }
    Ok(())
}

/// The first stream that is not a terminal, if any.
fn non_tty_stream(stdin_is_tty: bool, stdout_is_tty: bool) -> Option<&'static str> {
    if !stdin_is_tty {
        Some("stdin")
    } else if !stdout_is_tty {
        Some("stdout")
    } else {
        None
    }
}

fn cmd_list() -> Result<()> {
    let config = config::load()?;
    if config.providers.is_empty() {
        println!("No providers yet. Run `ostad setup` to add one.");
        return Ok(());
    }
    let header = ["NAME", "BASE URL", "API KEY"];
    let rows: Vec<Vec<String>> = config
        .providers
        .iter()
        .map(|p| vec![p.name.clone(), p.base_url.clone(), mask_api_key(&p.api_key)])
        .collect();
    print_table(&header, &rows);
    Ok(())
}

fn cmd_remove(name: &str) -> Result<()> {
    let mut config = config::load()?;
    if !config.remove(name) {
        bail!("no provider named '{name}'");
    }
    config::save(&config)?;
    println!("Removed provider '{name}'.");
    Ok(())
}

fn print_table(header: &[&str], rows: &[Vec<String>]) {
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let fmt = |cells: &[String]| -> String {
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c:width$}", width = widths[i]))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let header_cells: Vec<String> = header.iter().map(|h| h.to_string()).collect();
    println!("{}", fmt(&header_cells));
    for row in rows {
        println!("{}", fmt(row));
    }
}

/// Mask an API key for display: keep a small prefix and suffix, hide the
/// middle. A key is only partially shown when at least half of its
/// characters stay hidden; shorter keys are fully hidden, so `ostad list`
/// never prints most of a short key.
fn mask_api_key(key: &str) -> String {
    const PREFIX: usize = 3;
    const SUFFIX: usize = 4;
    let chars: Vec<char> = key.chars().collect();
    if chars.len() < (PREFIX + SUFFIX) * 2 {
        return "****".to_string();
    }
    let prefix: String = chars[..PREFIX].iter().collect();
    let suffix: String = chars[chars.len() - SUFFIX..].iter().collect();
    format!("{prefix}...{suffix}")
}

#[cfg(test)]
mod tests {
    use super::{mask_api_key, non_tty_stream};

    #[test]
    fn short_keys_fully_masked() {
        assert_eq!(mask_api_key(""), "****");
        assert_eq!(mask_api_key("abc"), "****");
        assert_eq!(mask_api_key("1234567"), "****"); // 7 chars
        assert_eq!(mask_api_key("sk-1234567890"), "****"); // 13 chars: half would show
    }

    #[test]
    fn long_keys_keep_prefix_and_suffix() {
        assert_eq!(mask_api_key("sk-abcdefghij3b4c"), "sk-...3b4c");
        // Exactly 14 chars: seven shown, seven hidden.
        assert_eq!(mask_api_key("abcdefghijklmn"), "abc...klmn");
    }

    #[test]
    fn tty_check_names_the_first_non_terminal_stream() {
        assert_eq!(non_tty_stream(false, false), Some("stdin"));
        assert_eq!(non_tty_stream(false, true), Some("stdin"));
        assert_eq!(non_tty_stream(true, false), Some("stdout"));
        assert_eq!(non_tty_stream(true, true), None);
    }
}
