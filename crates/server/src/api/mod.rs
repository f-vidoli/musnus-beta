//! JSON API router, shared types, and authorization helpers.
//!
//! Authorization is enforced per handler: public reads need no key, private
//! data needs `read:private`, writes need `write:entries`, module calls need
//! `call:modules`, and module removal/rebuild needs `admin`. Install is
//! intentionally available to any valid key (the product trusts key holders).

pub mod accounts;
pub mod bot;
pub mod entries;
pub mod events;
pub mod feed;
pub mod modules;
pub mod puppets;
pub mod subscriptions;
pub mod variables;

use crate::auth::Key;
use crate::db::DbPool;
use crate::error::AppError;
use crate::state::AppState;
use axum::{
    extract::{FromRequestParts, State},
    http::{request::Parts, HeaderMap, StatusCode},
    routing::{delete, get, post}, Json, Router,
};
use serde_json::Value;
use rusqlite::params;

pub use accounts::{
    create_link_code_handler, create_user_handler, Credentials, LinkCodeRequest, login_handler,
    logout_handler, list_users, redeem_link_code_handler, register, CreateUserRequest,
    RegisterRequest,
};
pub use bot::{BotLinkRequest, BotSessionRequest, BotLogoutRequest};
pub use entries::{EntryInput, ListParams, UpdateInput};
pub use events::replace_last_board_section;
pub use modules::{CallRequest, InstallRequest};
pub use variables::{VariableInput, VariableSubscriptionInput};


/// Authenticated principal extracted from the request headers.
///
/// Replaces the repeated `authenticate(pool, &headers)` calls in handlers.
pub struct Auth(pub Key);

impl FromRequestParts<AppState> for Auth {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        Ok(Auth(crate::auth::authenticate(&state.pool, &parts.headers)?))
    }
}

/// Optional authenticated principal: `None` when no valid credential is sent.
pub struct OptionalAuth(pub Option<Key>);

impl FromRequestParts<AppState> for OptionalAuth {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(OptionalAuth(
            crate::auth::authenticate_optional(&state.pool, &parts.headers)?,
        ))
    }
}

/// Scope check with a useful error naming the key and missing scope.
pub fn require(key: &Key, scope: &str) -> Result<(), AppError> {
    if key.has(scope) {
        Ok(())
    } else {
        Err(AppError::forbidden(format!(
            "API key '{}' lacks the required scope '{scope}'",
            key.label
        )))
    }
}

/// Only the bot key or an admin may manage Telegram chat links and fetch
/// fresh sessions for linked chats.
pub fn require_bot_token(key: &Key) -> Result<(), AppError> {
    if key.has("bot:token") || key.has("admin") {
        Ok(())
    } else {
        Err(AppError::forbidden("missing bot:token scope"))
    }
}

/// Shared entry validation: non-empty trimmed title, bounded sizes, and a
/// known visibility value. Applied to both create and partial update.
pub fn validate_entry(title: &str, body: &str, visibility: &str) -> Result<(), AppError> {
    if title.trim().is_empty() {
        return Err(AppError::bad_request("title is required"));
    }
    if title.len() > 200 {
        return Err(AppError::bad_request(
            "title must be at most 200 characters",
        ));
    }
    if body.len() > 200_000 {
        return Err(AppError::bad_request(
            "body must be at most 200000 characters",
        ));
    }
    if visibility != "public" && visibility != "private" {
        return Err(AppError::bad_request(
            "visibility must be 'public' or 'private'",
        ));
    }
    Ok(())
}

/// True when the request carries an admin-scoped key or session.
pub fn caller_is_admin(pool: &DbPool, headers: &HeaderMap) -> bool {
    crate::auth::authenticate_optional(pool, headers)
        .ok()
        .flatten()
        .map(|key| key.has("admin"))
        .unwrap_or(false)
}

pub use accounts::{bootstrap, health};
pub use bot::{bot_link, bot_logout, bot_sessions, bot_token, bot_remember_session};
pub use entries::{create_entry, delete_entry, get_entry, list_entries, update_entry};
pub use events::{list_events, publish_event};
pub use feed::list_feed;
pub use modules::{
    call_module, get_module_manifest, install_module, list_modules, module_invocations,
    remove_module, update_module,
};
pub use puppets::{get_puppet, list_puppets, move_puppet, update_puppet};
pub use subscriptions::{
    add_subscription, get_me, list_subscriptions, remove_subscription,
};
pub use variables::{
    add_variable_subscription, create_variable, get_variable, list_variable_subscriptions,
    list_variables, remove_variable_subscription,
};

pub async fn config(State(app): State<AppState>) -> Json<Value> {
    Json(app.settings.public_json())
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/bootstrap", get(bootstrap))
        .route("/config", get(config))
        .route("/login", post(login_handler))
        .route("/register", post(register))
        .route("/logout", post(logout_handler))
        .route("/link/code", post(create_link_code_handler))
        .route("/link/redeem", post(redeem_link_code_handler))
        .route("/bot/token", get(bot_token))
        .route("/bot/link", post(bot_link))
        .route("/bot/session", post(bot_remember_session))
        .route("/bot/logout", post(bot_logout))
        .route("/bot/sessions", get(bot_sessions))
        .route("/users", post(create_user_handler).get(list_users))
        .route("/entries", get(list_entries).post(create_entry))
        .route(
            "/entries/{id}",
            get(get_entry).patch(update_entry).delete(delete_entry),
        )
        .route("/modules", get(list_modules))
        .route("/modules/{target}/manifest", get(get_module_manifest))
        .route("/modules/{target}/call", post(call_module))
        .route("/modules/{target}/invocations", get(module_invocations))
        .route("/me", get(get_me))
        .route("/subscriptions", get(list_subscriptions))
        .route(
            "/subscriptions/{target}",
            post(add_subscription).delete(remove_subscription),
        )
        .route("/modules/{target}", delete(remove_module))
        .route("/modules/{target}/update", post(update_module))
        .route("/modules/install", post(install_module))
        .route("/variables", get(list_variables).post(create_variable))
        .route("/variables/{name}", get(get_variable))
        .route(
            "/variables/{name}/subscriptions",
            get(list_variable_subscriptions)
                .post(add_variable_subscription)
                .delete(remove_variable_subscription),
        )
        .route("/events", get(list_events))
        .route("/modules/{target}/events", post(publish_event))
        .route("/feed", get(list_feed))
        .route("/puppets", get(list_puppets))
        .route("/puppets/{target}", get(get_puppet).put(update_puppet))
        .route("/puppets/{target}/move", post(move_puppet))
        .route(
            "/modules/{target}/puppet",
            get(get_puppet).put(update_puppet),
        )
        .route("/modules/{target}/puppet/move", post(move_puppet))
        .route("/modules/{target}/move", post(move_puppet))
}
