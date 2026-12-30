//! Signing in with a browser. The shared crate does the sign-in itself; this lets only the needed
//! requests through to it and ties each sign-in to the browser it began in.
// TODO(shared): 2026-12-28-sign-in-limits

use axum::{
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{Next, from_fn},
    response::{IntoResponse, Response},
};
use mbr_auth_axum::{AuthState, routes};
use subtle::ConstantTimeEq as _;
use url::Url;

const LOGIN: &str = "/auth/login";
const CALLBACK: &str = "/auth/callback";
const LOGOUT: &str = "/auth/logout";

pub(crate) fn sign_in(auth: AuthState, origin: &Url) -> axum::Router {
    let secure = origin.scheme() == "https";
    axum::Router::new()
        .nest("/auth", routes(auth))
        .layer(from_fn(move |request: Request, next: Next| guard(request, next, secure)))
}

async fn guard(request: Request, next: Next, secure: bool) -> Response {
    let path = request.uri().path().to_owned();
    let asked = request.uri().query().unwrap_or_default();
    let fine = match path.as_str() {
        LOGIN => begins_right(asked),
        CALLBACK => begun_here(asked, request.headers(), secure),
        LOGOUT => true,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    if !fine {
        return no_entry();
    }
    let mut response = next.run(request).await;
    let status = response.status();
    if path == LOGIN && status.is_redirection() {
        if let Some(cookie) = begun(&response, secure) {
            response.headers_mut().append(header::SET_COOKIE, cookie);
        }
    } else if path != LOGOUT && status.is_client_error() && status != StatusCode::TOO_MANY_REQUESTS {
        // The reason is in the log.
        return no_entry();
    }
    response
}

fn no_entry() -> Response {
    (StatusCode::FORBIDDEN, "You can't sign in here.\n").into_response()
}

/// Whether a sign-in leads back to one of our own pages.
fn begins_right(query: &str) -> bool {
    let page = |to: &str| {
        let plain = to.len() <= 200 && to.bytes().all(|b| b.is_ascii_graphic() && b != b'%');
        plain && (to == "/" || to == "/connections" || to.starts_with("/consent?req="))
    };
    url::form_urlencoded::parse(query.as_bytes()).all(|(k, v)| k == "return_to" && page(&v))
}

/// A cookie for each sign-in that has begun, so two tabs don't get in each other's way.
fn begun_name(state: &str, secure: bool) -> Option<String> {
    let known = state.get(..16)?;
    let safe = state.len() <= 200 && state.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    safe.then(|| format!("{}begun-{known}", if secure { "__Host-" } else { "" }))
}

/// Ties a sign-in to the browser it began in. Otherwise whoever gets hold of the address the
/// provider leads back to could use it first.
fn begun(response: &Response, secure: bool) -> Option<HeaderValue> {
    let to = Url::parse(response.headers().get(header::LOCATION)?.to_str().ok()?).ok()?;
    let state = to.query_pairs().find(|(k, _)| k == "state")?.1.into_owned();
    let name = begun_name(&state, secure)?;
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!("{name}={state}; Path=/; Max-Age=600; HttpOnly; SameSite=Lax{secure}")).ok()
}

/// Whether the provider's answer belongs to a sign-in that began in this browser. What it says
/// ends up in the log, so it can't contain anything that looks like a new line there.
fn begun_here(query: &str, headers: &HeaderMap, secure: bool) -> bool {
    let pairs: Vec<_> = url::form_urlencoded::parse(query.as_bytes()).collect();
    if pairs.iter().any(|(_, v)| v.chars().any(char::is_control)) {
        return false;
    }
    let mut states = pairs.iter().filter(|(k, _)| k == "state").map(|(_, v)| v);
    let (Some(state), None) = (states.next(), states.next()) else {
        return false;
    };
    let kept = begun_name(state, secure).and_then(|name| cookie(headers, &name));
    kept.is_some_and(|kept| bool::from(kept.as_bytes().ct_eq(state.as_bytes())))
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let lines = headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok());
    lines.flat_map(|line| line.split(';')).find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name).then_some(value)
    })
}
