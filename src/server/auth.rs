//! Logins: the cookie, the session behind it, the failed-attempt limit and the auth endpoints.

use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use zeroize::Zeroizing;

use super::api::{json_response, no_store, ok, ApiError, ApiResult};
use super::{Tok, Web, SPACE};
use crate::crypto;
use crate::shared::Session;

const MAX_FAILS_PER_MIN: usize = 5;

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

const COOKIE_TLS: &str = "dp_session";
/// Its own name: a browser that still has the `Secure` one refuses to replace it over plain HTTP.
const COOKIE_PLAIN: &str = "dp_session_http";

fn set_cookie(name: &str, value: &str, max_age: Option<u64>) -> HeaderValue {
    let secure = if name == COOKIE_TLS { " Secure;" } else { "" };
    let age = max_age.map(|a| format!("; Max-Age={a}")).unwrap_or_default();
    HeaderValue::from_str(&format!("{name}={value}; Path=/; HttpOnly;{secure} SameSite=Strict{age}")).unwrap()
}

impl Web {
    /// The login cookie for this request. Browsers drop `Secure` cookies on plain HTTP; a tunnel that adds HTTPS says so.
    fn cookie_name(&self, headers: &HeaderMap) -> &'static str {
        let tunnel = || headers.get("x-forwarded-proto").is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"));
        if self.https || tunnel() { COOKIE_TLS } else { COOKIE_PLAIN }
    }

    fn tok(&self, headers: &HeaderMap) -> ApiResult<(String, Tok)> {
        let locked = || ApiError::new(StatusCode::UNAUTHORIZED, "locked");
        let token = cookie(headers, self.cookie_name(headers)).ok_or_else(locked)?;
        let tok = self.sessions.lock().unwrap().get(&token).cloned().ok_or_else(locked)?;
        if tok.gen != self.st.web_gen.load(std::sync::atomic::Ordering::SeqCst) {
            self.sessions.lock().unwrap().remove(&token);
            return Err(locked());
        }
        Ok((token, tok))
    }

    /// The private vault this device unlocked, if still unlocked.
    fn private_of(&self, tok: &Tok) -> Option<Arc<Session>> {
        tok.private.as_ref().and_then(Weak::upgrade).filter(|s| self.st.is_current(s))
    }

    /// The library or vault the request is for (by route), after login.
    pub(super) fn session(&self, headers: &HeaderMap) -> ApiResult<Arc<Session>> {
        let (_, tok) = self.tok(headers)?;
        if headers.get(SPACE).is_some() {
            let s = self.private_of(&tok).ok_or(ApiError::new(StatusCode::UNAUTHORIZED, "private_locked"))?;
            self.st.touch();
            return Ok(s);
        }
        self.st.public().ok_or(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "no_library"))
    }

    /// The library or vault to change: like `session`, but only with the master password entered on this device.
    pub(super) fn editor(&self, headers: &HeaderMap) -> ApiResult<Arc<Session>> {
        self.owner(headers)?;
        self.session(headers)
    }

    /// Where an upload goes. Like edits, it needs the master password on this device.
    pub(super) fn upload_session(&self, headers: &HeaderMap) -> ApiResult<Arc<Session>> {
        let sess = self.session(headers)?;
        self.owner(headers)?;
        Ok(sess)
    }

    /// Uploads, edits and deletes: only with the private vault unlocked on this device.
    pub(super) fn owner(&self, headers: &HeaderMap) -> ApiResult<()> {
        let (_, tok) = self.tok(headers)?;
        match self.private_of(&tok) {
            Some(_) => {
                self.st.touch(); // no auto-lock in the middle of a long upload
                Ok(())
            }
            None => Err(ApiError(StatusCode::FORBIDDEN, "read_only", "Enter the master password first.".into())),
        }
    }

    /// Wrong passwords: 5 a minute.
    fn check_rate(&self) -> ApiResult<()> {
        let mut fails = self.fails.lock().unwrap();
        while fails.front().is_some_and(|t| t.elapsed() > Duration::from_secs(60)) {
            fails.pop_front();
        }
        if fails.len() >= MAX_FAILS_PER_MIN {
            return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "Too many attempts. Wait a minute.".into()));
        }
        Ok(())
    }

    fn failed(&self) -> ApiError {
        self.fails.lock().unwrap().push_back(Instant::now());
        ApiError::new(StatusCode::UNAUTHORIZED, "bad_password")
    }
}

// ------------------------------------------------------------------ auth endpoints

#[derive(Deserialize)]
pub(super) struct StatusQuery {
    /// "1": a video is playing there, so hold off auto-lock.
    active: Option<String>,
}

pub(super) async fn status(State(web): State<Arc<Web>>, headers: HeaderMap, Query(q): Query<StatusQuery>) -> Response {
    let tok = web.tok(&headers).ok();
    if q.active.is_some() && tok.as_ref().is_some_and(|(_, t)| web.private_of(t).is_some()) {
        web.st.touch();
    }
    let body = json!({
        "authed": tok.is_some(),
        "private": tok.as_ref().is_some_and(|(_, t)| web.private_of(t).is_some()),
        "library": web.st.public().is_some(),
        "skip": web.st.config.lock().unwrap().skip_seconds,
    });
    json_response(body)
}

#[derive(Deserialize)]
pub(super) struct LoginReq {
    password: String,
}

/// Public password → a token for the library.
pub(super) async fn login(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<LoginReq>) -> ApiResult<Response> {
    let password = Zeroizing::new(req.password);
    web.check_rate()?;
    if web.st.public().is_none() {
        return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "no_library"));
    }
    let lib = web.st.library();
    if !lib.has_password() {
        return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE, "no_password", "Network access isn't set up on the laptop.".into()));
    }
    let ok = tokio::task::spawn_blocking(move || lib.verify(&password).is_ok()).await.map_err(ApiError::internal)?;
    if !ok {
        return Err(web.failed());
    }
    let token = hex::encode(crypto::random::<32>());
    {
        let gen = web.st.web_gen.load(std::sync::atomic::Ordering::SeqCst);
        let mut map = web.sessions.lock().unwrap();
        map.retain(|_, t| t.gen == gen);
        map.insert(token.clone(), Tok { gen, private: None });
    }
    let mut res = Json(json!({ "ok": true })).into_response();
    res.headers_mut().insert(header::SET_COOKIE, set_cookie(web.cookie_name(&headers), &token, None));
    Ok(no_store(res))
}

pub(super) async fn logout(State(web): State<Arc<Web>>, headers: HeaderMap) -> Response {
    if let Some(t) = cookie(&headers, web.cookie_name(&headers)) {
        web.sessions.lock().unwrap().remove(&t);
    }
    let mut res = Json(json!({ "ok": true })).into_response();
    res.headers_mut().insert(header::SET_COOKIE, set_cookie(web.cookie_name(&headers), "", Some(0)));
    no_store(res)
}

/// Master password → this device may open the private vault (unlocking it if needed).
pub(super) async fn unlock(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<LoginReq>) -> ApiResult<Response> {
    let (token, _) = web.tok(&headers)?;
    let password = Zeroizing::new(req.password);
    web.check_rate()?;
    let st = web.st.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<Arc<Session>> {
        let vault = st.vault();
        if !vault.exists() {
            return Err(anyhow!("no vault"));
        }
        match st.private() {
            Some(s) => {
                vault.verify(&password)?;
                Ok(s)
            }
            None => {
                let (master, index) = vault.unlock(&password)?;
                st.set_session(Session { vault, master, index: Mutex::new(index), subs: Default::default() });
                st.private().ok_or_else(|| anyhow!("locked"))
            }
        }
    })
    .await
    .map_err(ApiError::internal)?;
    // No vault and a wrong password look the same.
    let sess = res.map_err(|_| web.failed())?;
    if let Some(t) = web.sessions.lock().unwrap().get_mut(&token) {
        t.private = Some(Arc::downgrade(&sess));
    }
    web.st.touch();
    Ok(ok())
}

/// Leave private on this device (the vault itself stays as it is on the laptop).
pub(super) async fn lock(State(web): State<Arc<Web>>, headers: HeaderMap) -> ApiResult<Response> {
    let (token, _) = web.tok(&headers)?;
    if let Some(t) = web.sessions.lock().unwrap().get_mut(&token) {
        t.private = None;
    }
    Ok(ok())
}
