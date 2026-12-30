//! The few pages for people: allowing a program to act for them, and taking that back.

use std::{collections::HashMap, fmt::Write as _, sync::Arc};

use axum::{
    Form, Router,
    extract::{FromRef, Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use mbr_auth_axum::{AuthState, OptionalUser, SessionUser};
use mbr_auth_server::{AuthorizationServer, Consent, ConsentRequest, Decision, ScopeSet};
use subtle::ConstantTimeEq as _;
use url::Url;

/// No `form-action`: after a yes, the browser goes on to the program on the person's own computer.
const POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'";
const STYLE: &str = "body{font:1rem/1.5 system-ui,sans-serif;max-width:36rem;margin:3rem auto;padding:0 1rem}\
    :root{color-scheme:light dark}button{font:inherit;padding:.5rem 1rem;margin-right:.5rem}\
    li{margin:1rem 0}code{overflow-wrap:anywhere}";

/// Sends a program's request for access to the consent page.
pub(crate) struct Ask(pub(crate) Url);

impl Consent for Ask {
    fn start(&self, request: &ConsentRequest) -> Url {
        let mut page = self.0.clone();
        page.set_path("/consent");
        page.query_pairs_mut().append_pair("req", &request.id);
        page
    }
}

#[derive(Clone, FromRef)]
struct Desk {
    auth: AuthState,
    authz: Arc<AuthorizationServer>,
}

pub(crate) fn pages(auth: AuthState, authz: Arc<AuthorizationServer>) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/consent", get(consent).post(decide))
        .route("/connections", get(connections))
        .route("/connections/{id}/revoke", post(revoke))
        .with_state(Desk { auth, authz })
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn page(status: StatusCode, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width\">\
         <title>Asset host</title><style>{STYLE}</style><body>{body}"
    );
    let headers = [
        (header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY)),
        (header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
    ];
    (status, headers, Html(html)).into_response()
}

fn stop(status: StatusCode, why: &str) -> Response {
    page(status, &format!("<h1>That didn't work</h1><p>{}</p>", escape(why)))
}

fn sign_in_first(back: &str) -> Response {
    let back: String = url::form_urlencoded::byte_serialize(back.as_bytes()).collect();
    Redirect::to(&format!("/auth/login?return_to={back}")).into_response()
}

async fn home() -> Response {
    page(
        StatusCode::OK,
        "<h1>Asset host</h1><p>Files here are public to anyone who has their address. Uploading needs an account.</p>\
         <p><a href=/connections>Programs that can use your account</a></p>",
    )
}

async fn consent(
    State(desk): State<Desk>,
    OptionalUser(session): OptionalUser,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Some(id) = query.get("req") else {
        return stop(StatusCode::BAD_REQUEST, "This page needs a request from a program.");
    };
    let Some(session) = session else {
        return sign_in_first(&format!("/consent?req={id}"));
    };
    let view = match desk.authz.consent_view(id, Some(session.user_id.as_str())).await {
        Ok(view) => view,
        Err(_) => return stop(StatusCode::NOT_FOUND, "This request is too old or was answered already. Start again."),
    };
    let mut rows = String::new();
    for scope in &view.scopes {
        let new = if scope.already_granted { "" } else { " (new)" };
        let (id, description) = (escape(&scope.id), escape(&scope.description));
        let _ =
            write!(rows, "<p><label><input type=checkbox name=\"scope_{id}\" checked> {description}{new}</label></p>");
    }
    page(
        StatusCode::OK,
        &format!(
            "<h1>Allow {name} to use your assets?</h1>\
             <p>It calls itself <b>{name}</b> and gets its answer at <code>{host}</code>. Only allow it if you have \
             just started this yourself.</p>\
             <form method=post action=/consent><input type=hidden name=req value=\"{req}\">\
             <input type=hidden name=csrf value=\"{csrf}\">{rows}\
             <button name=decision value=approve>Allow</button><button name=decision value=deny>Don't allow</button>\
             </form>",
            name = escape(&view.client_name),
            host = escape(&view.client_host),
            req = escape(&view.id),
            csrf = escape(&session.csrf_token()),
        ),
    )
}

/// Whether a form came from our own page.
fn is_ours(form: &HashMap<String, String>, token: &str) -> bool {
    form.get("csrf").is_some_and(|given| bool::from(given.as_bytes().ct_eq(token.as_bytes())))
}

async fn decide(
    State(desk): State<Desk>,
    SessionUser(session): SessionUser,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let (true, Some(id)) = (is_ours(&form, &session.csrf_token()), form.get("req")) else {
        return stop(StatusCode::FORBIDDEN, "This form is too old. Start again.");
    };
    let decision = if form.get("decision").is_some_and(|d| d == "approve") {
        let scopes: ScopeSet = form.keys().filter_map(|k| k.strip_prefix("scope_")).collect();
        Decision::Approve {
            subject: session.user_id.as_str().to_owned(),
            scopes: Some(scopes),
            extra: serde_json::Value::Null,
        }
    } else {
        Decision::Deny
    };
    match desk.authz.decide(id, decision).await {
        Ok(back) => Redirect::to(back.as_str()).into_response(),
        Err(_) => stop(StatusCode::BAD_REQUEST, "This request is too old or was answered already. Start again."),
    }
}

async fn connections(State(desk): State<Desk>, OptionalUser(session): OptionalUser) -> Response {
    let Some(session) = session else {
        return sign_in_first("/connections");
    };
    let Ok(grants) = desk.authz.grants_for(session.user_id.as_str()).await else {
        return stop(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong on the server.");
    };
    let csrf = escape(&session.csrf_token());
    let mut rows = String::new();
    for grant in &grants {
        let _ = write!(
            rows,
            "<li><b>{name}</b> ({scopes})<form method=post action=\"/connections/{id}/revoke\">\
             <input type=hidden name=csrf value=\"{csrf}\"><button>Disconnect</button></form></li>",
            name = escape(&grant.client_name),
            scopes = escape(&grant.scopes.to_string()),
            id = escape(&grant.grant_id),
        );
    }
    let list = if rows.is_empty() { "<p>None yet.</p>".to_owned() } else { format!("<ul>{rows}</ul>") };
    page(
        StatusCode::OK,
        &format!(
            "<h1>Programs that can use your account</h1>{list}\
             <form method=post action=/auth/logout><button>Sign out</button></form>"
        ),
    )
}

async fn revoke(
    State(desk): State<Desk>,
    SessionUser(session): SessionUser,
    Path(id): Path<String>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if !is_ours(&form, &session.csrf_token()) {
        return stop(StatusCode::FORBIDDEN, "This form is too old. Start again.");
    }
    let own = desk.authz.grants_for(session.user_id.as_str()).await;
    if !own.is_ok_and(|grants| grants.iter().any(|g| g.grant_id == id)) {
        return stop(StatusCode::NOT_FOUND, "There is no such program.");
    }
    match desk.authz.revoke_grant(&id).await {
        Ok(_) => Redirect::to("/connections").into_response(),
        Err(_) => stop(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong on the server."),
    }
}
