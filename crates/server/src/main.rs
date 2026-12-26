//! muSnuS server: owns the SQLite database, exposes the JSON API, serves the
//! static site and output frontends, and installs/builds input modules.
//!
//! Run with no arguments to start the HTTP server, or with `key` to manage
//! API keys without starting the server.

use musns_server::{
    api, auth, db, modules, outputs,
    settings::{self, Registration, Settings},
    state,
};

use axum::{extract::State, response::IntoResponse, routing::get, Router};
use clap::{Args, Parser, Subcommand};
use rusqlite::params;
use serde_json::Value;
use state::AppState;
use std::path::{Path, PathBuf};
use tower_http::services::ServeDir;

#[derive(Parser, Debug)]
#[command(name = "musns-server", version, about = "a small modular API server")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Project root (default: current directory).
    #[arg(long, env = "MUSNS_ROOT", default_value = ".")]
    root: PathBuf,
    /// Listen address.
    #[arg(long, env = "MUSNS_ADDR", default_value = "127.0.0.1:8787")]
    addr: String,
    /// SQLite database path.
    #[arg(long, env = "MUSNS_DB")]
    db: Option<PathBuf>,
    /// Static site directory.
    #[arg(long, env = "MUSNS_SITE")]
    site: Option<PathBuf>,
    /// Data directory (modules and temp files).
    #[arg(long, env = "MUSNS_DATA")]
    data: Option<PathBuf>,
    /// Installed module folder (default: <data>/modules).
    #[arg(long, env = "MUSNS_MODULES_DIR")]
    modules_dir: Option<PathBuf>,
    /// Custom folder (default: <root>/custom).
    #[arg(long, env = "MUSNS_CUSTOM_DIR")]
    custom_dir: Option<PathBuf>,
    /// Community name (overrides the settings file).
    #[arg(long, env = "MUSNS_NAME")]
    name: Option<String>,
    /// Logo URL or path (overrides the settings file).
    #[arg(long, env = "MUSNS_LOGO")]
    logo: Option<String>,
    /// Accent colour #rrggbb (overrides the settings file).
    #[arg(long, env = "MUSNS_ACCENT")]
    accent: Option<String>,
    /// UI language code (overrides the settings file).
    #[arg(long, env = "MUSNS_LANGUAGE")]
    language: Option<String>,
    /// Registration mode: open or closed (overrides the settings file).
    #[arg(long, env = "MUSNS_REGISTRATION")]
    registration: Option<String>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Manage API keys.
    Key(KeyArgs),
    /// Manage users.
    User {
        #[command(subcommand)]
        action: UserAction,
        #[command(flatten)]
        args: UserArgs,
    },
    /// Create a community setup (settings, admin account, optional bot token).
    Init(InitArgs),
    /// Write data/ and custom/ to a gzip tar.
    Backup {
        /// Data directory to include.
        #[arg(long, env = "MUSNS_DATA", default_value = "data")]
        data: PathBuf,
        /// Custom folder to include.
        #[arg(long, env = "MUSNS_CUSTOM_DIR", default_value = "custom")]
        custom: PathBuf,
        /// Archive output path.
        #[arg(long, default_value = "backup.tar.gz")]
        output: PathBuf,
    },
    /// Restore data/ and custom/ from a gzip tar.
    Restore {
        /// Archive to read.
        archive: PathBuf,
        /// Data directory to replace.
        #[arg(long, env = "MUSNS_DATA", default_value = "data")]
        data: PathBuf,
        /// Custom folder to replace.
        #[arg(long, env = "MUSNS_CUSTOM_DIR", default_value = "custom")]
        custom: PathBuf,
    },
    /// Create a new module folder (`module new`, use --frontend for an output).
    Module {
        #[command(subcommand)]
        action: ModuleAction,
    },
}

#[derive(Subcommand, Debug)]
enum ModuleAction {
    New(ModuleNewArgs),
}

#[derive(Args, Debug)]
struct ModuleNewArgs {
    name: String,
    #[arg(long)]
    frontend: bool,
    /// Project root (default: current directory).
    #[arg(long, env = "MUSNS_ROOT", default_value = ".")]
    root: PathBuf,
    /// Installed module folder (default: <root>/data/modules).
    #[arg(long, env = "MUSNS_MODULES_DIR")]
    modules_dir: Option<PathBuf>,
}

#[derive(Args, Debug)]
struct KeyArgs {
    #[arg(long, env = "MUSNS_DB", default_value = "data/mu.db")]
    db: PathBuf,
    #[arg(long)]
    label: Option<String>,
    #[arg(long)]
    scopes: Option<String>,
    #[arg(long)]
    list: bool,
    #[arg(long)]
    revoke: Option<String>,
}

#[derive(Subcommand, Debug)]
enum UserAction {
    Add,
    List,
}

#[derive(Args, Debug)]
struct UserArgs {
    #[arg(long, env = "MUSNS_DB", default_value = "data/mu.db")]
    db: PathBuf,
    #[arg(long)]
    username: Option<String>,
    #[arg(long)]
    password: Option<String>,
    #[arg(long)]
    scopes: Option<String>,
}

#[derive(Args, Debug)]
struct InitArgs {
    /// Project root (default: current directory).
    #[arg(long, env = "MUSNS_ROOT", default_value = ".")]
    root: PathBuf,
    /// Data directory (default: <root>/data).
    #[arg(long, env = "MUSNS_DATA")]
    data: Option<PathBuf>,
    /// Settings file (default: <root>/custom/settings.toml).
    #[arg(long, env = "MUSNS_SETTINGS")]
    settings: Option<PathBuf>,
    /// Community name (prompted when omitted).
    #[arg(long, env = "MUSNS_NAME")]
    name: Option<String>,
    /// Language code (default: en).
    #[arg(long, env = "MUSNS_LANGUAGE", default_value = "en")]
    language: Option<String>,
    /// Admin username (prompted when omitted).
    #[arg(long)]
    username: Option<String>,
    /// Admin password (prompted when omitted).
    #[arg(long)]
    password: Option<String>,
    /// Optional Telegram bot token (written to data/bot_token, not settings).
    #[arg(long)]
    bot_token: Option<String>,
    /// Overwrite an existing settings file/admin without confirmation.
    #[arg(long)]
    force: bool,
}

/// Handle `musns-server init`: write custom/settings.toml and create the admin.
fn run_module_new(name: &str, frontend: bool, root: &Path, modules_dir: Option<&Path>) -> anyhow::Result<()> {
    let dir = modules_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.join("data/modules"))
        .join(name);
    std::fs::create_dir_all(&dir)?;
    if frontend {
        let manifest = format!(
            "{{\n  \"name\": \"{}\",\n  \"kind\": \"output\",\n  \"entrypoint\": \"index.html\"\n}}\n",
            name.replace('"', "\\\"")
        );
        std::fs::write(dir.join("manifest.json"), manifest)?;
        let html = format!(
            "<!doctype html>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<link rel=\"stylesheet\" href=\"/style.css\">\n<main id=\"app\"></main>\n<script src=\"/sdk/musns.js\"></script>\n<script>\n  musns.frontend = \"{}\"\n    .replace(\"{}\", \"\")\n    .trim();\n  musns.requireLogin()\n    .then(() => musns.form(document.getElementById(\"app\"), \"{}\", \"main\"))\n    .catch((error) => {{ document.getElementById(\"app\").textContent = error.message; }});\n</script>\n",
            name.replace('"', "\\\""),
            name,
            name
        );
        std::fs::write(dir.join("index.html"), html)?;
    } else {
        std::fs::write(
            dir.join("manifest.json"),
            format!(
                "{{\n  \"name\": \"{}\",\n  \"kind\": \"input\",\n  \"entrypoint\": \"main.py\",\n  \"build\": {{ \"command\": \"true\" }},\n  \"functions\": [{{ \"name\": \"greet\", \"params\": [{{ \"name\": \"who\", \"required\": false }}] }}]\n}}\n",
                name.replace('"', "\\\"")
            ),
        )?;
        std::fs::write(
            dir.join("main.py"),
            "#!/usr/bin/env python3\nimport musns\n\n\n@musns.function\ndef greet(who: str = \"world\"):\n    return {\"reply\": f\"Hello {who}\"}\n\n\nmusns.run()\n",
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir.join("main.py"), std::fs::Permissions::from_mode(0o755));
        }
    }
    println!("created {} (edit manifest.json and the UI/entry point)", dir.display());
    Ok(())
}

fn run_init(args: InitArgs) -> anyhow::Result<()> {
    use std::io::{self, IsTerminal, Write};

    let root = args.root;
    let data = args.data.unwrap_or_else(|| root.join("data"));
    let settings = args
        .settings
        .unwrap_or_else(|| root.join("custom/settings.toml"));
    let interactive = io::stdin().is_terminal();

    let mut name = args.name;
    let language_given = args.language.is_some();
    let mut language = args.language.unwrap_or_else(|| "en".to_string());
    let mut username = args.username;
    let mut password = args.password;
    let bot_token = args.bot_token;

    if settings.exists() && !args.force {
        if !interactive {
            anyhow::bail!(
                "{} already exists; re-run with --force to overwrite it",
                settings.display()
            );
        }
        print!("{} already exists. Overwrite? [y/N] ", settings.display());
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !answer.trim().eq_ignore_ascii_case("y") {
            anyhow::bail!("aborted; existing setup left unchanged");
        }
    }

    let prompt = |label: &str, value: &mut Option<String>| -> anyhow::Result<()> {
        if value.is_some() {
            return Ok(());
        }
        print!("{label}: ");
        io::stdout().flush()?;
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        *value = Some(input.trim().to_string());
        Ok(())
    };

    if interactive || name.is_none() || username.is_none() || password.is_none() {
        prompt("Community name", &mut name)?;
        if language == "en" && !language_given {
            print!("Language [en]: ");
            io::stdout().flush()?;
            let mut input = String::new();
            io::stdin().read_line(&mut input)?;
            if !input.trim().is_empty() {
                language = input.trim().to_string();
            }
        }
        prompt("Admin username", &mut username)?;
        prompt("Admin password", &mut password)?;
    }

    let name = name.filter(|value| !value.is_empty()).unwrap_or_else(|| "muSnuS".to_string());
    let username = username.ok_or_else(|| anyhow::anyhow!("--username is required"))?;
    let password = password.ok_or_else(|| anyhow::anyhow!("--password is required"))?;
    if password.len() < 6 {
        anyhow::bail!("password must be at least 6 characters");
    }

    std::fs::create_dir_all(settings.parent().unwrap_or_else(|| Path::new(".")))?;
    std::fs::create_dir_all(&data)?;
    let settings_text = format!(
        "community_name = {}\nlogo = \"\"\naccent_color = \"\"\nlanguage = {}\npublic_address = \"\"\nregistration = \"open\"\nenabled_modules = []\n",
                toml_string(&name),
                toml_string(&language),
    );
    std::fs::write(&settings, settings_text)?;
    if let Some(token) = bot_token.filter(|value| !value.is_empty()) {
        std::fs::write(data.join("bot_token"), token)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(data.join("bot_token"), std::fs::Permissions::from_mode(0o600));
        }
    }

    let pool = db::init(&data.join("mu.db"))?;
    match auth::create_user(&pool, &username, &password, "admin") {
        Ok(_) => println!("created admin user '{username}'"),
        Err(err) => println!("admin user not created: {err}"),
    }
    println!(
        "setup complete: {} (admin: {username}). Start with `musns-server --root {}`.",
        settings.display(),
        root.display()
    );
    Ok(())
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Handle the `key` subcommand: create, list, or revoke API keys.
///
/// This path opens the database directly and exits, so it can be used to
/// manage keys while the HTTP server is not running.
fn run_key_command(args: KeyArgs) -> anyhow::Result<()> {
    let db_path = args.db;
    let label = args.label;
    let scopes = args.scopes;
    let mut list = args.list;
    let mut revoke = args.revoke;

    if let Some(parent) = std::path::Path::new(&db_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    let pool = db::init(std::path::Path::new(&db_path))?;

    // `--list` is a read-only operation; return before handling create/revoke.
    if list {
        let conn = pool.get()?;
        let mut statement =
            conn.prepare("SELECT label, scopes, created_at FROM api_keys ORDER BY label")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        println!("label\t scopes\t created_at");
        for row in rows {
            let (label, scopes, created_at) = row?;
            println!("{label}\t{scopes}\t{created_at}");
        }
        return Ok(());
    }

    // Revocation is by label, which is the human-facing key identifier.
    if let Some(target) = revoke {
        let conn = pool.get()?;
        let affected = conn.execute("DELETE FROM api_keys WHERE label = ?1", params![target])?;
        if affected == 0 {
            anyhow::bail!("no key with label '{target}'");
        }
        println!("revoked key label '{target}'");
        return Ok(());
    }

    // Creating a key prints the token once; only the SHA-256 hash is stored.
    let label = label.ok_or_else(|| anyhow::anyhow!("--label is required for key create"))?;
    let scopes =
        scopes.unwrap_or_else(|| "read:public,read:private,write:entries,call:modules".to_string());

    let token = auth::generate_token();
    let conn = pool.get()?;
    conn.execute(
        "INSERT INTO api_keys (key_hash, label, scopes, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![auth::hash_token(&token), label, scopes, db::now()],
    )?;

    println!("created API key '{label}': {token}");
    println!("scopes: {scopes}");
    println!("This value is shown once; store it securely.");
    Ok(())
}

/// Manage username/password accounts without starting the HTTP server.
fn run_user_command(action: UserAction, args: UserArgs) -> anyhow::Result<()> {
    let db_path = args.db;
    let mut list = matches!(action, UserAction::List);
    let mut add = matches!(action, UserAction::Add);
    let mut username = args.username;
    let mut password = args.password;
    let mut scopes = args.scopes;

    if let Some(parent) = std::path::Path::new(&db_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    let pool = db::init(std::path::Path::new(&db_path))?;

    if list {
        let conn = pool.get()?;
        let mut statement =
            conn.prepare("SELECT username, scopes, created_at FROM users ORDER BY username")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        println!("username\tscopes\tcreated_at");
        for row in rows {
            let (username, scopes, created_at) = row?;
            println!("{username}\t{scopes}\t{created_at}");
        }
        return Ok(());
    }

    if !add {
        anyhow::bail!("use `user add` or `user list`");
    }
    let username =
        username.ok_or_else(|| anyhow::anyhow!("--username is required for user add"))?;
    let password =
        password.ok_or_else(|| anyhow::anyhow!("--password is required for user add"))?;
    let key = auth::create_user(&pool, &username, &password, scopes.as_deref().unwrap_or(""))?;
    println!(
        "created user '{}' with scopes {}",
        key.label,
        key.scopes.join(",")
    );
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Key(args)) => return run_key_command(args),
        Some(Command::User { action, args }) => return run_user_command(action, args),
        Some(Command::Init(args)) => return run_init(args),
        Some(Command::Backup {
            data,
            custom,
            output,
        }) => musns_server::backup::create_archive(&data, &custom, &output).map_err(Into::into),
        Some(Command::Restore {
            archive,
            data,
            custom,
        }) => musns_server::backup::extract_archive(&archive, &data, &custom).map_err(Into::into),
        Some(Command::Module {
            action: ModuleAction::New(args),
        }) => run_module_new(&args.name, args.frontend, &args.root, args.modules_dir.as_deref()),
        None => run_server(cli).await,
    }
}

async fn sdk_js(State(app): State<AppState>) -> axum::response::Response {
    let path = app.repo_root.join("sdk/musns.js");
    match std::fs::read(&path) {
        Ok(body) => (
            [(axum::http::header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
            body,
        )
            .into_response(),
        Err(_) => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

async fn style_css(State(app): State<AppState>) -> axum::response::Response {
    let path = app.custom_dir.join("style.css");
    let path = if path.is_file() { path } else { app.site_dir.join("style.css") };
    match std::fs::read(&path) {
        Ok(body) => (
            [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
            body,
        )
            .into_response(),
        Err(_) => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

async fn run_server(cli: Cli) -> anyhow::Result<()> {
    let root = cli.root;
    let addr = cli.addr;
    let db = cli.db;
    let site = cli.site;
    let data = cli.data;
    let modules_dir = cli.modules_dir;

    // Resolve defaults after parsing so --data and --db can override each other.
    let data = data.unwrap_or_else(|| root.join("data"));
    let modules_dir = modules_dir
        .or_else(|| std::env::var("MUSNS_MODULES_DIR").ok().map(PathBuf::from))
        .unwrap_or_else(|| data.join("modules"));
    let custom_dir = cli
        .custom_dir
        .or_else(|| std::env::var("MUSNS_CUSTOM_DIR").ok().map(PathBuf::from))
        .unwrap_or_else(|| root.join("custom"));
    let site = site.unwrap_or_else(|| modules_dir.join("site"));
    let db = db.unwrap_or_else(|| data.join("mu.db"));

    // Community settings: MUSNS_SETTINGS, then <root>/custom/settings.toml,
    // then <data>/custom/settings.toml; defaults when none exist.
    let settings_path = std::env::var_os("MUSNS_SETTINGS")
        .map(PathBuf::from)
        .or_else(|| root.join("custom/settings.toml").exists().then(|| root.join("custom/settings.toml")))
        .or_else(|| data.join("custom/settings.toml").exists().then(|| data.join("custom/settings.toml")));
    let mut settings = match settings_path {
        Some(path) => Settings::load(&path)
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .unwrap_or_default(),
        None => Settings::default(),
    };
    if let Some(value) = cli.name {
        settings.community_name = value;
    }
    if let Some(value) = cli.logo {
        settings.logo = value;
    }
    if let Some(value) = cli.accent {
        settings.accent_color = value;
    }
    if let Some(value) = cli.language {
        settings.language = value;
    }
    if let Some(value) = cli.registration {
        settings.registration = match value.to_lowercase().as_str() {
            "open" => Registration::Open,
            "closed" => Registration::Closed,
            _ => anyhow::bail!("invalid --registration '{value}' (use open or closed)"),
        };
    }

    if let Some(parent) = db.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir_all(&data)?;
    std::fs::create_dir_all(&modules_dir)?;

    // Create the database/schema and the connection pool before seeding state.
    let pool = db::init(&db)?;
    // The bot can fetch its token from SnuS when it is not configured in its
    // own environment. Keep the file private if persisted.
    let token_json = std::fs::read_to_string(root.join("token.json"))
        .or_else(|_| std::fs::read_to_string(data.join("token.json")))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let bot_token = std::env::var("TELEGRAM_BOT_TOKEN")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            token_json.as_ref().and_then(|v| {
                v.get("telegram_bot_token")
                    .or_else(|| v.get("telegram"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            })
        })
        .unwrap_or_else(|| std::fs::read_to_string(data.join("bot_token")).unwrap_or_default());
    let bot_username = std::env::var("TELEGRAM_BOT_USERNAME")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            token_json.as_ref().and_then(|v| {
                v.get("bot_username")
                    .or_else(|| v.get("telegram_bot_username"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim_start_matches('@').to_string())
            })
        })
        .unwrap_or_default();
    let app_state = AppState {
        pool,
        data_dir: data.clone(),
        modules_dir: modules_dir.clone(),
        custom_dir: custom_dir.clone(),
        repo_root: root.clone(),
        site_dir: site.clone(),
        api_url: std::env::var("MUSNS_PUBLIC_URL").unwrap_or_else(|_| {
            let host = if addr.starts_with("0.0.0.0:") || addr.starts_with("[::]:") {
                format!("127.0.0.1:{}", addr.rsplit(':').next().unwrap_or("8787"))
            } else {
                addr.clone()
            };
            format!("http://{host}")
        }),
        bot_token,
        bot_username,
        settings,
    };

    // Seed user keys first, then register built-ins; module-owned keys are
    // excluded from the "no keys yet" seed count by auth::ensure_keys.
    auth::ensure_keys(&app_state.pool, &data)?;
    modules::ensure_modules(&app_state).await?;

    // Optionally spawn the Telegram bot so one command runs the whole system.
    let mut bot_child: Option<std::process::Child> = None;
    let run_bot = std::env::var("MUSNS_RUN_BOT")
        .map(|v| v != "0" && v.to_lowercase() != "false")
        .unwrap_or(true);
    if run_bot {
        let bot_key = std::fs::read_to_string(data.join("keys.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("bot").and_then(|x| x.as_str()).map(|s| s.to_string()));
        if let Some(bot_key) = bot_key {
            let bot_bin = std::env::var("MUSNS_BOT_BIN")
                .ok()
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .and_then(|p| p.parent().map(|d| d.join("musns-bot")))
                });
            if let Some(bot_bin) = bot_bin.filter(|p| p.exists()) {
                // Merge custom/bot/personality.json over the built-in replies so
                // a custom file can override only some keys.
                let builtin_personality = modules_dir.join("telegram/personality.json");
                let custom_personality = custom_dir.join("bot/personality.json");
                let personality_path = if custom_personality.is_file() {
                    let merged = data.join("bot_personality.json");
                    let merged_json = match (
                        std::fs::read_to_string(&builtin_personality),
                        std::fs::read_to_string(&custom_personality),
                    ) {
                        (Ok(builtin), Ok(custom)) => match (
                            serde_json::from_str::<serde_json::Value>(&builtin),
                            serde_json::from_str::<serde_json::Value>(&custom),
                        ) {
                            (Ok(mut base), Ok(over)) => {
                                if let (Some(base), Value::Object(over)) =
                                    (base.as_object_mut(), over)
                                {
                                    for (key, value) in over {
                                        base.insert(key, value);
                                    }
                                }
                                let _ = std::fs::write(&merged, base.to_string());
                                merged
                            }
                            _ => custom_personality,
                        },
                        _ => custom_personality,
                    };
                    merged_json
                } else {
                    builtin_personality
                };
                let mut cmd = std::process::Command::new(&bot_bin);
                cmd.env_clear()
                    .env("PATH", std::env::var("PATH").unwrap_or_default())
                    .env("HOME", std::env::var("HOME").unwrap_or_default())
                    .env("API_BASE", &app_state.api_url)
                    .env("API_KEY", &bot_key)
                    .env("TELEGRAM_BOT_TOKEN", &app_state.bot_token)
                    .env(
                        "MUSNS_PERSONALITY",
                        &personality_path,
                    )
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::inherit())
                    .stderr(std::process::Stdio::inherit());
                match cmd.spawn() {
                    Ok(child) => {
                        println!("  bot:      {} (pid {})", bot_bin.display(), child.id());
                        bot_child = Some(child);
                    }
                    Err(e) => eprintln!("bot spawn failed ({}): {e}", bot_bin.display()),
                }
            } else {
                eprintln!("bot not started (set MUSNS_RUN_BOT=0 to silence, or MUSNS_BOT_BIN=...): musns-bot binary not found");
            }
        } else {
            eprintln!("bot not started: no bot key in data/keys.json");
        }
    }

    // Routes are ordered by specificity: output paths and the two extra site
    // pages are explicit, then the API nest, then the static site fallback.
    let app = Router::new()
        .route("/outputs/{name}", get(outputs::serve_output_root))
        .route("/outputs/{name}/", get(outputs::serve_output_root))
        .route("/outputs/{name}/{*rest}", get(outputs::serve_output))
        .route("/browse", get(outputs::serve_browse))
        .route("/developers", get(outputs::serve_developers))
        .route("/events", get(outputs::serve_events))
        .route("/feed", get(outputs::serve_events))
        .route("/login", get(outputs::serve_login))
        .route("/register", get(outputs::serve_register))
        .route("/style.css", get(style_css))
        .route("/sdk/musns.js", get(sdk_js))
        .nest("/api", api::router())
        .fallback_service(ServeDir::new(&site))
        .with_state(app_state);

    // Bind after all setup so a bad address fails before serving traffic.
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    println!("musns server listening on http://{addr}");
    println!("  database: {}", db.display());
    println!("  site:     {}", site.display());
    println!(
        "  outputs:  /outputs/<name>/  (installed modules in {})",
        modules_dir.display()
    );
    println!("  api:      /api");
    println!();

    axum::serve(listener, app).await?;
    if let Some(mut child) = bot_child {
        let _ = child.kill();
        let _ = child.wait();
    }
    Ok(())
}
