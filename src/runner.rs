//! Spawns the shagred process with the resolved environment and propagates
//! its exit code.

use std::process::{Command, Stdio};

use crate::shagred::{EnvSpec, Shagred};

/// Spawn the shagred binary with `extra` arguments and the resolved
/// environment, inheriting stdin/stdout/stderr so interactive agents keep a
/// working TTY. Exits this process with the child's exact exit code.
pub fn run(shagred: Shagred, extra: &[String], env: &EnvSpec) -> ! {
    let name = shagred.name();
    let mut cmd = Command::new(name);
    cmd.args(extra)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .envs(env.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    for key in &env.removes {
        cmd.env_remove(key);
    }

    let status = match cmd.status() {
        Ok(status) => status,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("error: shagred binary '{name}' was not found in $PATH");
            eprintln!("hint : install '{name}' or check your PATH, then try again");
            std::process::exit(127);
        }
        Err(err) => {
            eprintln!("error: could not start '{name}': {err}");
            std::process::exit(1);
        }
    };

    std::process::exit(status.code().unwrap_or(1));
}
