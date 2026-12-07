//! UI password. The first visit sets it; afterwards every browser session unlocks with it.
//!
//! The password is stored as an argon2 PHC string in the `settings` table. Sessions are
//! random tokens kept in memory only and carried by an `HttpOnly` session cookie, so a
//! server restart or closing the browser locks the UI again.

use crate::api::{blocking, ApiError, ApiResult, AppState};
use crate::db;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use parking_lot::Mutex;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

pub const PASSWORD_KEY: &str = "password_hash";
const COOKIE: &str = "pe_session";
const MIN_LEN: usize = 4;

#[derive(Clone, Default)]
pub struct Auth {
    sessions: Arc<Mutex<HashSet<String>>>,
}

impl Auth {
    fn new_session(&self) -> String {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        self.sessions.lock().insert(token.clone());
        token
    }

    fn is_valid(&self, headers: &HeaderMap) -> bool {
        session_token(headers).is_some_and(|t| self.sessions.lock().contains(&t))
    }
}

/// Value of our session cookie, if the request carries one.
fn session_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v.to_string())
}

fn session_cookie(token: &str) -> HeaderValue {
    // No Max-Age: the cookie ends with the browser session.
    HeaderValue::from_str(&format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/")).unwrap()
}

fn clear_cookie() -> HeaderValue {
    HeaderValue::from_str(&format!("{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")).unwrap()
}

fn hash_password(pw: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("hashing password: {e}"))
}

fn verify_password(pw: &str, phc: &str) -> bool {
    PasswordHash::new(phc).is_ok_and(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
}

fn err(status: StatusCode, msg: &str) -> ApiError {
    ApiError(status, msg.into())
}

/// Middleware for every protected `/api` route.
pub async fn require_auth(State(st): State<AppState>, req: Request, next: Next) -> Response {
    if st.auth.is_valid(req.headers()) {
        next.run(req).await
    } else {
        err(StatusCode::UNAUTHORIZED, "locked").into_response()
    }
}

/// Public routes, nested under `/api/auth`.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/status", get(status))
        .route("/setup", post(setup))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/change", post(change))
}

async fn stored_hash(st: &AppState) -> ApiResult<Option<String>> {
    let db = st.db.clone();
    blocking(move || db.with(|c| db::get_setting(c, PASSWORD_KEY))).await
}

#[derive(Serialize)]
struct StatusOut {
    configured: bool,
    authenticated: bool,
}

async fn status(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Json<StatusOut>> {
    let configured = stored_hash(&st).await?.is_some();
    Ok(Json(StatusOut { configured, authenticated: configured && st.auth.is_valid(&headers) }))
}

#[derive(Deserialize)]
struct PasswordIn {
    password: String,
}

fn with_session(st: &AppState) -> Response {
    let token = st.auth.new_session();
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, session_cookie(&token))]).into_response()
}

async fn setup(State(st): State<AppState>, Json(body): Json<PasswordIn>) -> ApiResult<Response> {
    if body.password.chars().count() < MIN_LEN {
        return Err(err(StatusCode::BAD_REQUEST, "password must be at least 4 characters"));
    }
    let db = st.db.clone();
    let created = blocking(move || {
        let phc = hash_password(&body.password)?;
        db.with(|c| {
            // Insert only if none exists, so a second tab cannot overwrite the first setup.
            Ok(c.execute(
                "INSERT INTO settings(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO NOTHING",
                [PASSWORD_KEY, phc.as_str()],
            )? == 1)
        })
    })
    .await?;
    if !created {
        return Err(err(StatusCode::CONFLICT, "a password is already set"));
    }
    tracing::info!("UI password set");
    Ok(with_session(&st))
}

async fn login(State(st): State<AppState>, Json(body): Json<PasswordIn>) -> ApiResult<Response> {
    let Some(phc) = stored_hash(&st).await? else {
        return Err(err(StatusCode::CONFLICT, "no password set yet"));
    };
    let ok = blocking(move || Ok(verify_password(&body.password, &phc))).await?;
    if !ok {
        // Slow down guessing.
        tokio::time::sleep(Duration::from_millis(400)).await;
        return Err(err(StatusCode::UNAUTHORIZED, "wrong password"));
    }
    Ok(with_session(&st))
}

async fn logout(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(t) = session_token(&headers) {
        st.auth.sessions.lock().remove(&t);
    }
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, clear_cookie())]).into_response()
}

#[derive(Deserialize)]
struct ChangeIn {
    current: String,
    new: String,
}

async fn change(State(st): State<AppState>, headers: HeaderMap, Json(body): Json<ChangeIn>) -> ApiResult<StatusCode> {
    if !st.auth.is_valid(&headers) {
        return Err(err(StatusCode::UNAUTHORIZED, "locked"));
    }
    if body.new.chars().count() < MIN_LEN {
        return Err(err(StatusCode::BAD_REQUEST, "password must be at least 4 characters"));
    }
    let Some(phc) = stored_hash(&st).await? else {
        return Err(err(StatusCode::CONFLICT, "no password set yet"));
    };
    let db = st.db.clone();
    let ok = blocking(move || {
        if !verify_password(&body.current, &phc) {
            return Ok(false);
        }
        let new_phc = hash_password(&body.new)?;
        db.with(|c| db::set_setting(c, PASSWORD_KEY, &new_phc))?;
        Ok(true)
    })
    .await?;
    if !ok {
        tokio::time::sleep(Duration::from_millis(400)).await;
        return Err(err(StatusCode::UNAUTHORIZED, "current password is wrong"));
    }
    // Sign out every other session.
    let current = session_token(&headers);
    st.auth.sessions.lock().retain(|t| Some(t) == current.as_ref());
    tracing::info!("UI password changed");
    Ok(StatusCode::NO_CONTENT)
}
