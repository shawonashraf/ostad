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
        Command::Call { agent, extra } => cmd_call(&agent, &extra),
        Command::List => cmd_list(),
        Command::Remove { name } => cmd_remove(&name),
    }
}

fn cmd_setup() -> Result<()> {
    if !std::io::stdin().is_terminal() {
        bail!(
            "`ostad setup` needs an interactive terminal, but stdin is not a TTY. \
             Run it directly in your terminal, not through a pipe or command runner."
        );
    }
    let config = config::load()?;
    match tui::wizard::run_wizard(config)? {
        tui::wizard::Outcome::Saved { name } => {
            println!("Saved provider '{name}'.");
        }
        tui::wizard::Outcome::Cancelled => println!("Setup cancelled; nothing was saved."),
    }
    Ok(())
}

fn cmd_call(agent: &str, extra: &[String]) -> Result<()> {
    if !shagred::is_known(agent) {
        bail!(
            "unknown shagred '{agent}'; ostad knows: {}",
            shagred::KNOWN_SHAGREDS.join(", ")
        );
    }
    let config = config::load()?;
    if config.providers.is_empty() {
        bail!("No providers yet. Run `ostad setup` to add one.");
    }
    if !std::io::stdin().is_terminal() {
        bail!(
            "`ostad call` needs an interactive terminal, but stdin is not a TTY. \
             Run it directly in your terminal, not through a pipe or command runner."
        );
    }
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
            let env = shagred::prepare(agent, &spec, &config::runtime_root()?)?;
            runner::run(agent, extra, &env);
        }
    }
    Ok(())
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
/// middle. Keys shorter than 8 characters are fully hidden.
fn mask_api_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() < 8 {
        return "****".to_string();
    }
    let prefix: String = chars[..3].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}...{suffix}")
}

#[cfg(test)]
mod tests {
    use super::mask_api_key;

    #[test]
    fn short_keys_fully_masked() {
        assert_eq!(mask_api_key(""), "****");
        assert_eq!(mask_api_key("abc"), "****");
        assert_eq!(mask_api_key("1234567"), "****"); // 7 chars
    }

    #[test]
    fn long_keys_keep_prefix_and_suffix() {
        assert_eq!(mask_api_key("sk-…3b4c"), "sk-...3b4c");
        assert_eq!(mask_api_key("abcdefgh"), "abc...efgh"); // exactly 8
    }
}
