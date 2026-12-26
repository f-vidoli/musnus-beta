//! Personality strings and command metadata loaded from personality.json.

use serde::Deserialize;
use std::collections::HashMap;
use std::env;
use std::sync::OnceLock;

#[derive(Debug, Deserialize, Clone)]
pub struct CommandSpec {
    names: Vec<String>,
    args: Vec<String>,
    help: String,
    #[serde(default)]
    section: String,
}
#[derive(Debug, Deserialize)]
pub struct Personality {
    #[serde(flatten)]
    texts: HashMap<String, String>,
    commands: Vec<CommandSpec>,
}

static PERSONALITY: std::sync::OnceLock<Personality> = std::sync::OnceLock::new();

pub fn personality() -> &'static Personality {
    PERSONALITY.get_or_init(|| {
        let path = env::var("MUSNS_PERSONALITY")
            .unwrap_or_else(|_| "data/modules/telegram/personality.json".into());
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| {
                serde_json::from_str(include_str!("../personality.json"))
                    .expect("embedded personality.json is invalid")
            })
    })
}

pub fn say(key: &str) -> String {
    personality()
        .texts
        .get(key)
        .cloned()
        .unwrap_or_else(|| key.to_string())
}

pub fn say_fmt(key: &str, vars: &[(&str, &str)]) -> String {
    let mut s = say(key);
    for (k, v) in vars {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

pub fn command_spec(cmd: &str) -> Option<&'static CommandSpec> {
    personality()
        .commands
        .iter()
        .find(|c| c.names.iter().any(|n| n == cmd))
}

pub fn arg_prompt(cmd: &str, index: usize) -> Option<String> {
    command_spec(cmd)
        .and_then(|c| c.args.get(index))
        .map(|label| say_fmt("arg_prompt", &[("label", label)]))
}

pub fn required_args(cmd: &str) -> usize {
    command_spec(cmd).map(|c| c.args.len()).unwrap_or(0)
}

pub fn help_text() -> String {
    let mut lines = vec![say("title"), say("help_module_line"), String::new()];
    for section in ["Modules", "Account", "Entries"] {
        lines.push(format!("── {section} ──"));
        for c in personality()
            .commands
            .iter()
            .filter(|c| c.section.eq_ignore_ascii_case(section))
        {
            let label = c.names.join(" / ");
            let usage = c
                .args
                .iter()
                .map(|a| format!("<{}>", a.to_lowercase().replace(' ', "_")))
                .collect::<Vec<_>>()
                .join(" ");
            let cmd = if usage.is_empty() {
                format!("/{label}")
            } else {
                format!("/{label} {usage}")
            };
            lines.push(format!("{cmd}\n  {}", c.help));
        }
        lines.push(String::new());
    }
    lines.join("\n")
}

pub fn err_text(err: &str) -> String {
    say_fmt("error", &[("error", err)])
}

pub fn login_required() -> String {
    say("login_required")
}

pub fn usage(cmd: &str) -> String {
    say_fmt("usage", &[("usage", cmd)])
}
