mod cli;
mod config;
mod db;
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
        Command::Call { pairs, extra } => cmd_call(&pairs, &extra),
        Command::Default { profile } => cmd_default(&profile),
        Command::List { args } => cmd_list(&args),
    }
}

fn cmd_setup() -> Result<()> {
    if !std::io::stdin().is_terminal() {
        bail!(
            "`ostad setup` needs an interactive terminal, but stdin is not a TTY. \
             Run it directly in your terminal, not through a pipe or command runner."
        );
    }
    let db = db::Db::open_default()?;
    match tui::wizard::run_wizard(db)? {
        tui::wizard::Outcome::Saved { profile, scope } => {
            println!("Saved configuration for profile '{profile}' / scope '{scope}'.");
        }
        tui::wizard::Outcome::Cancelled => println!("Setup cancelled; nothing was saved."),
    }
    Ok(())
}

fn cmd_call(pairs: &[String], extra: &[String]) -> Result<()> {
    let args = cli::parse_call_pairs(pairs)?;
    let shagred = args
        .shagred
        .ok_or_else(|| anyhow::anyhow!("missing shagred=<name>; try: ostad call shagred=claude"))?;
    if !shagred::is_known(&shagred) {
        bail!(
            "unknown shagred '{shagred}'; ostad knows: {}",
            shagred::KNOWN_SHAGREDS.join(", ")
        );
    }
    let db = db::Db::open_default()?;
    let profile = match args.profile {
        Some(p) => p,
        None => db.default_profile(),
    };
    let cfg = db.resolve(&profile, &shagred)?;
    let spec = shagred::LaunchSpec {
        provider_name: cfg.profile.clone(),
        base_url: cfg.base_url,
        api_key: cfg.api_key,
        model: cfg.model_name,
        context_window: cfg.context_window,
    };
    let env = shagred::prepare(&shagred, &spec, &db::runtime_root()?)?;
    runner::run(&shagred, extra, &env)
}

fn cmd_default(profile: &str) -> Result<()> {
    let db = db::Db::open_default()?;
    db.set_default_profile(profile)?;
    println!("Default profile set to '{profile}'.");
    Ok(())
}

fn cmd_list(args: &[String]) -> Result<()> {
    let filter = cli::parse_list_args(args)?;
    let db = db::Db::open_default()?;
    let default_profile = db.default_profile();
    let rows = match &filter {
        Some(p) => db.list_configs_for_profile(p)?,
        None => db.list_configs()?,
    };
    if rows.is_empty() {
        match filter {
            Some(p) => println!("No configurations for profile '{p}'. Run `ostad setup` to create one."),
            None => println!("No configurations yet. Run `ostad setup` to create one."),
        }
        return Ok(());
    }
    print_table(&rows, &default_profile);
    Ok(())
}

fn print_table(rows: &[db::ConfigRow], default_profile: &str) {
    let header = ["PROFILE", "SCOPE", "BASE URL", "MODEL", "API KEY"];
    let body: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            let profile = if r.profile == default_profile {
                format!("* {}", r.profile)
            } else {
                r.profile.clone()
            };
            vec![
                profile,
                r.scope.clone(),
                r.base_url.clone(),
                r.model_name.clone(),
                mask_api_key(&r.api_key),
            ]
        })
        .collect();

    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for row in &body {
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
    for row in &body {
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
