//! muSnuS server: owns the SQLite database, exposes the JSON API, serves the
//! static site and output frontends, and installs/builds input modules.
//!
//! Run with no arguments to start the HTTP server, or with `key` to manage
//! API keys without starting the server.

use musns_server::{api, auth, db, modules, outputs, state};

use axum::{routing::get, Router};
use rusqlite::params;
use state::AppState;
use std::path::PathBuf;
use tower_http::services::ServeDir;

/// Read the value following the option at `index` and advance past it.
fn next_value(args: &[String], index: &mut usize) -> anyhow::Result<String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("missing value for argument"))
}

fn print_help() {
    println!(
        r#"musns-server - a small modular API server with public/private entries

Usage: musns-server [options]

Options:
  --root <dir>      project root (default: current directory)
  --addr <addr>     listen address (default: 127.0.0.1:8787)
  --db <path>       SQLite database path (default: <root>/data/mu.db)
  --site <dir>      static site directory (default: <data>/modules/site)
  --data <dir>      data/modules and temp directory (default: <root>/data)
  --modules-dir <dir>  installed module folder (default: <data>/modules)
  --help            show this help

Environment overrides: MUSNS_ADDR, MUSNS_DB, MUSNS_SITE, MUSNS_DATA, MUSNS_PUBLIC_URL
"#
    );
}

/// Handle the `key` subcommand: create, list, or revoke API keys.
///
/// This path opens the database directly and exits, so it can be used to
/// manage keys while the HTTP server is not running.
fn run_key_command(args: &[String]) -> anyhow::Result<()> {
    let mut db_path = std::env::var("MUSNS_DB").unwrap_or_else(|_| "data/mu.db".to_string());
    let mut label: Option<String> = None;
    let mut scopes: Option<String> = None;
    let mut list = false;
    let mut revoke: Option<String> = None;

    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--db" => {
                index += 1;
                db_path = args
                    .get(index)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("--db needs a value"))?;
            }
            "--label" => {
                index += 1;
                label = Some(
                    args.get(index)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("--label needs a value"))?,
                );
            }
            "--scopes" => {
                index += 1;
                scopes = Some(
                    args.get(index)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("--scopes needs a value"))?,
                );
            }
            "--revoke" => {
                index += 1;
                revoke = Some(
                    args.get(index)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("--revoke needs a label"))?,
                );
            }
            "--list" => list = true,
            "-h" | "--help" => {
                println!(
                    "Usage: musns-server key --db <path> --label <label> --scopes <csv>
       musns-server key --db <path> --list
       musns-server key --db <path> --revoke <label>"
                );
                return Ok(());
            }
            other => anyhow::bail!("unknown key argument: {other}"),
        }
        index += 1;
    }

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
fn run_user_command(args: &[String]) -> anyhow::Result<()> {
    let mut db_path = std::env::var("MUSNS_DB").unwrap_or_else(|_| "data/mu.db".to_string());
    let mut list = false;
    let mut add = false;
    let mut username: Option<String> = None;
    let mut password: Option<String> = None;
    let mut scopes: Option<String> = None;

    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--db" => {
                index += 1;
                db_path = args
                    .get(index)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("--db needs a value"))?;
            }
            "--list" => list = true,
            "--add" => add = true,
            "add" => add = true,
            "list" => list = true,
            "--username" => {
                index += 1;
                username = Some(
                    args.get(index)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("--username needs a value"))?,
                );
            }
            "--password" => {
                index += 1;
                password = Some(
                    args.get(index)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("--password needs a value"))?,
                );
            }
            "--scopes" => {
                index += 1;
                scopes = Some(
                    args.get(index)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("--scopes needs a value"))?,
                );
            }
            "-h" | "--help" => {
                println!(
                    "Usage: musns-server user add --db <path> --username <name> --password <password> [--scopes <csv>]
       musns-server user list --db <path>"
                );
                return Ok(());
            }
            other => anyhow::bail!("unknown user argument: {other}"),
        }
        index += 1;
    }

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
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.first().map(|value| value.as_str()) == Some("key") {
        return run_key_command(&raw_args[1..]);
    }
    if raw_args.first().map(|value| value.as_str()) == Some("user") {
        return run_user_command(&raw_args[1..]);
    }

    let mut root = std::env::current_dir()?;
    let mut addr = std::env::var("MUSNS_ADDR").unwrap_or_else(|_| "127.0.0.1:8787".to_string());
    let mut db: Option<PathBuf> = None;
    let mut site: Option<PathBuf> = None;
    let mut data: Option<PathBuf> = None;
    let mut modules_dir: Option<PathBuf> = None;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--help" | "-h" => {
                print_help();
                return Ok(());
            }
            "--root" => root = PathBuf::from(next_value(&args, &mut index)?),
            "--addr" => addr = next_value(&args, &mut index)?,
            "--db" => db = Some(PathBuf::from(next_value(&args, &mut index)?)),
            "--site" => site = Some(PathBuf::from(next_value(&args, &mut index)?)),
            "--data" => data = Some(PathBuf::from(next_value(&args, &mut index)?)),
            "--modules-dir" => {
                modules_dir = Some(PathBuf::from(next_value(&args, &mut index)?))
            }
            other => {
                eprintln!("unknown argument: {other}");
                print_help();
                std::process::exit(2);
            }
        }
        index += 1;
    }

    // Resolve defaults after parsing so --data and --db can override each other.
    let data = data.unwrap_or_else(|| root.join("data"));
    let modules_dir = modules_dir
        .or_else(|| std::env::var("MUSNS_MODULES_DIR").ok().map(PathBuf::from))
        .unwrap_or_else(|| data.join("modules"));
    let site = site.unwrap_or_else(|| modules_dir.join("site"));
    let db = db.unwrap_or_else(|| data.join("mu.db"));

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
    };

    // Seed user keys first, then register built-ins; module-owned keys are
    // excluded from the "no keys yet" seed count by auth::ensure_keys.
    auth::ensure_keys(&app_state.pool, &data)?;
    modules::ensure_modules(&app_state)?;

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
                let mut cmd = std::process::Command::new(&bot_bin);
                cmd.env_clear()
                    .env("PATH", std::env::var("PATH").unwrap_or_default())
                    .env("HOME", std::env::var("HOME").unwrap_or_default())
                    .env("API_BASE", &app_state.api_url)
                    .env("API_KEY", &bot_key)
                    .env("TELEGRAM_BOT_TOKEN", &app_state.bot_token)
                    .env(
                        "MUSNS_PERSONALITY",
                        modules_dir.join("telegram/personality.json"),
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
