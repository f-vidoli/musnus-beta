// Integration tests for the bot session persistence and developer-module
// invocation status APIs, run against a real temporary server instance.
use serde_json::{json, Value};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

static SERVER: OnceLock<Mutex<Server>> = OnceLock::new();

fn server() -> MutexGuard<'static, Server> {
    SERVER
        .get_or_init(|| Mutex::new(Server::start()))
        .lock()
        .unwrap()
}

struct Server {
    child: Child,
    base: String,
    db: PathBuf,
    keys: Value,
}
impl Server {
    fn start() -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let tmp = std::env::temp_dir().join(format!(
            "musns-bot-ux-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let data = tmp.join("data");
        let db = data.join("mu.db");
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let base = format!("http://127.0.0.1:{port}");
        let child = Command::new(env!("CARGO_BIN_EXE_musns-server"))
            .args([
                "--root",
                root.to_str().unwrap(),
                "--data",
                data.to_str().unwrap(),
                "--db",
                db.to_str().unwrap(),
                "--addr",
                &format!("127.0.0.1:{port}"),
            ])
            .env("MUSNS_RUN_BOT", "0")
            .env("TELEGRAM_BOT_USERNAME", "musns_test_bot")
            .env("TELEGRAM_BOT_TOKEN", "smoketoken")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(2))
            .build();
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            if agent.get(&format!("{base}/api/health")).call().is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let keys: Value =
            serde_json::from_str(&std::fs::read_to_string(data.join("keys.json")).unwrap())
                .unwrap();
        Self {
            child,
            base,
            db,
            keys,
        }
    }
    fn key(&self, name: &str) -> &str {
        self.keys[name].as_str().unwrap()
    }
    fn get(&self, path: &str, token: Option<&str>) -> (u16, Value) {
        let mut req = ureq::get(&format!("{}{}", self.base, path));
        if let Some(token) = token {
            req = req.set("Authorization", &format!("Bearer {token}"));
        }
        match req.call() {
            Ok(resp) => (resp.status(), resp.into_json().unwrap_or(Value::Null)),
            Err(ureq::Error::Status(code, resp)) => (code, resp.into_json().unwrap_or(Value::Null)),
            Err(err) => panic!("GET {path} failed: {err}"),
        }
    }
    fn post(&self, path: &str, token: Option<&str>, body: Value) -> (u16, Value) {
        let mut req = ureq::post(&format!("{}{}", self.base, path));
        if let Some(token) = token {
            req = req.set("Authorization", &format!("Bearer {token}"));
        }
        match req.send_json(body) {
            Ok(resp) => (resp.status(), resp.into_json().unwrap_or(Value::Null)),
            Err(ureq::Error::Status(code, resp)) => (code, resp.into_json().unwrap_or(Value::Null)),
            Err(err) => panic!("POST {path} failed: {err}"),
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn bootstrap_exposes_bot_username() {
    let s = server();
    let (code, body) = s.get("/api/bootstrap", None);
    assert_eq!(code, 200);
    assert_eq!(body["ok"], true);
    assert_eq!(body["bot_username"], "musns_test_bot");
}

#[test]
fn telegram_chat_links_survive_restarts_and_logout_revokes() {
    let s = server();
    let bot = s.key("bot");
    let site = s.key("site");

    let (code, reg) = s.post(
        "/api/register",
        None,
        json!({"username": "alice", "password": "secret123"}),
    );
    assert_eq!(code, 200, "{reg}");
    let alice = reg["token"].as_str().unwrap();

    // Only the bot key may redeem a link code for a Telegram chat.
    let (_, link) = s.post("/api/link/code", Some(alice), json!({}));
    let link_code = link["code"].as_str().unwrap();
    let (code, _) = s.post(
        "/api/bot/link",
        Some(site),
        json!({"chat_id": 4242, "code": link_code}),
    );
    assert_eq!(code, 403);

    let (code, redeemed) = s.post(
        "/api/bot/link",
        Some(bot),
        json!({"chat_id": 4242, "code": link_code}),
    );
    assert_eq!(code, 200, "{redeemed}");
    assert_eq!(redeemed["username"], "alice");
    let chat_token = redeemed["token"].as_str().unwrap();
    let (code, me) = s.get("/api/me", Some(chat_token));
    assert_eq!(code, 200);
    assert_eq!(me["username"], "alice");

    // Startup re-mints tokens for persisted chats.
    let (code, sessions) = s.get("/api/bot/sessions", Some(bot));
    assert_eq!(code, 200);
    let restored = sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["chat_id"] == 4242)
        .expect("linked chat missing from restored sessions");
    let fresh_token = restored["token"].as_str().unwrap();
    assert_ne!(fresh_token, chat_token);
    let (code, _) = s.get("/api/me", Some(fresh_token));
    assert_eq!(code, 200);

    // Logout removes the persisted link and revokes the token.
    let (code, out) = s.post(
        "/api/bot/logout",
        Some(bot),
        json!({"chat_id": 4242, "token": fresh_token}),
    );
    assert_eq!(code, 200, "{out}");
    assert_eq!(out["removed"], true);
    let (_, sessions) = s.get("/api/bot/sessions", Some(bot));
    assert!(sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry["chat_id"] != 4242));
    let (code, _) = s.get("/api/me", Some(fresh_token));
    assert_eq!(code, 403);
}

#[test]
fn module_invocations_include_failures_and_timeouts() {
    let s = server();
    let admin = s.key("admin");
    let site = s.key("site");

    let (code, call) = s.post(
        "/api/modules/ticker/call",
        Some(admin),
        json!({"function": "status", "args": {}}),
    );
    assert_eq!(code, 200, "{call}");

    // Insert a timed-out invocation directly so the status logic is verified
    // without waiting for a real module timeout.
    {
        let conn = rusqlite::Connection::open(&s.db).unwrap();
        conn.execute(
            "INSERT INTO invocations (module_id, function_name, ok, error, created_at)
             SELECT id, 'status', 0, 'module timed out after 30s', ?1 FROM modules WHERE name = 'ticker'",
            rusqlite::params![db_now()],
        )
        .unwrap();
    }

    let (code, info) = s.get("/api/modules/ticker/invocations", Some(admin));
    assert_eq!(code, 200, "{info}");
    assert_eq!(info["status"], "timed_out");
    assert_eq!(info["last_run"]["timed_out"], true);
    assert!(info["total"].as_i64().unwrap() >= 2);
    assert!(info["failures"].as_i64().unwrap() >= 1);
    assert!(info["invocations"].as_array().unwrap().len() >= 2);

    // Admin-only: regular users cannot inspect developer module errors.
    let (code, _) = s.get("/api/modules/ticker/invocations", Some(site));
    assert_eq!(code, 403);
}

#[test]
fn module_calls_expose_fallback_abstract_and_output_dependent_modes() {
    let s = server();
    let admin = s.key("admin");

    // Legacy modules emit plain JSON and get a fallback envelope unchanged.
    let (code, fallback) = s.post(
        "/api/modules/card/call",
        Some(admin),
        json!({"function": "ping", "args": {}}),
    );
    assert_eq!(code, 200, "{fallback}");
    assert_eq!(fallback["output"]["mode"], "fallback");
    assert_eq!(fallback["output"]["payload"], fallback["data"]);
    assert_eq!(fallback["data"]["pong"], true);

    // Abstract output is frontend-neutral; the server keeps `data` intact.
    let (code, abstract_call) = s.post(
        "/api/modules/card/call",
        Some(admin),
        json!({"function": "abstract_note", "args": {"title": "Idea", "body": "Hello"}}),
    );
    assert_eq!(code, 200, "{abstract_call}");
    assert_eq!(abstract_call["output"]["mode"], "abstract");
    assert_eq!(abstract_call["output"]["abstract"]["kind"], "note");
    assert_eq!(abstract_call["output"]["abstract"]["title"], "Card: Idea");
    assert!(abstract_call["data"]["feed_id"].as_i64().unwrap() > 0);
    assert!(abstract_call["output"]["abstract"]["reply"]
        .as_str()
        .unwrap()
        .contains("Idea"));

    // Direct per-frontend outputs: without a frontend the full map is returned.
    let (code, all) = s.post(
        "/api/modules/card/call",
        Some(admin),
        json!({"function": "direct", "args": {"title": "Demo", "body": "Hello"}}),
    );
    assert_eq!(code, 200, "{all}");
    assert_eq!(all["output"]["mode"], "output-dependent");
    assert_eq!(all["output"]["frontend"], Value::Null);
    assert!(all["output"]["outputs"]["site"]["html"]
        .as_str()
        .unwrap()
        .contains("Demo"));
    assert!(all["output"]["outputs"]["telegram"]["reply_keyboard"].is_array());

    // Frontend can be selected by query string, body field, or header.
    let (code, site) = s.post(
        "/api/modules/card/call?frontend=site",
        Some(admin),
        json!({"function": "direct", "args": {"title": "Demo", "body": "Hello"}}),
    );
    assert_eq!(code, 200, "{site}");
    assert_eq!(site["output"]["frontend"], "site");
    assert!(site["output"]["payload"]["html"]
        .as_str()
        .unwrap()
        .contains("<h3>"));
    assert!(site["output"]["payload"]["actions"].is_array());
    assert_eq!(site["data"]["output"]["mode"], "output-dependent");

    let (code, telegram) = s.post(
        "/api/modules/card/call",
        Some(admin),
        json!({"function": "direct", "args": {}, "frontend": "telegram"}),
    );
    assert_eq!(code, 200, "{telegram}");
    assert_eq!(telegram["output"]["frontend"], "telegram");
    assert!(telegram["output"]["payload"]["text"]
        .as_str()
        .unwrap()
        .contains("Card: Direct"));
    assert_eq!(
        telegram["output"]["payload"]["functions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Header takes precedence over the other two selectors.
    let req = ureq::post(&format!("{}/api/modules/card/call?frontend=site", s.base))
        .set("Authorization", &format!("Bearer {admin}"))
        .set("X-Musns-Frontend", "telegram");
    let resp = req
        .send_json(json!({"function": "direct", "args": {}, "frontend": "site"}))
        .unwrap();
    let body: Value = resp.into_json().unwrap();
    assert_eq!(body["output"]["frontend"], "telegram");
    assert!(body["output"]["payload"]["reply_keyboard"].is_array());
}

fn db_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}
