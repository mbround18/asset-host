//! Public reads and the upload API.

use std::time::Duration;

use asset_host_core::{About, Address, Asset, Refused};
use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State, multipart::Field},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, patch, post, put},
};
use futures_util::{Stream, StreamExt as _};
use mbr_auth_server::GrantIdentity;
use mbr_errors::ApiError;
use serde::Deserialize;
use uuid::Uuid;

use crate::assets::{Assets, MAY_BE_KEPT, Person, Problem, key};

/// The longest wait for the next piece of an upload.
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
const LARGEST_ABOUT: u64 = 64 * 1024;

impl From<&GrantIdentity> for Person {
    fn from(who: &GrantIdentity) -> Self {
        Self { tenant: who.subject.clone(), program: who.client_name.clone() }
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            Self::Refused(Refused::TooManyBytes { .. }) => (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
            Self::Refused(Refused::WrongType) => (StatusCode::UNSUPPORTED_MEDIA_TYPE, "wrong_type"),
            Self::Refused(Refused::TooManyPixels { .. }) => (StatusCode::UNPROCESSABLE_ENTITY, "too_many_pixels"),
            Self::Refused(Refused::Damaged) => (StatusCode::UNPROCESSABLE_ENTITY, "damaged"),
            Self::Label(_) => (StatusCode::UNPROCESSABLE_ENTITY, "label"),
            Self::Unusable(_) => (StatusCode::BAD_REQUEST, "unusable"),
            Self::NoAsset | Self::NoTicket => (StatusCode::NOT_FOUND, "not_found"),
            Self::CutOff => (StatusCode::BAD_REQUEST, "cut_off"),
            Self::Broken(e) => {
                tracing::error!(error = %e, "a request failed");
                (StatusCode::INTERNAL_SERVER_ERROR, "broken")
            }
        };
        ApiError::new(status, code, self.to_string()).into_response()
    }
}

/// Anyone may read, from any site.
pub(crate) fn public(assets: Assets) -> Router {
    Router::new().route("/images/{name}", get(read)).with_state(assets)
}

/// Uploads that carry their permission in the address.
pub(crate) fn by_ticket(assets: Assets) -> Router {
    Router::new().route("/u/{ticket}", put(redeem)).layer(DefaultBodyLimit::disable()).with_state(assets)
}

/// The file itself comes in here, so this has no limit of its own on the body.
pub(crate) fn upload(assets: Assets) -> Router {
    Router::new().route("/api/assets", post(create)).layer(DefaultBodyLimit::disable()).with_state(assets)
}

pub(crate) fn listing(assets: Assets) -> Router {
    Router::new().route("/api/assets", get(list)).with_state(assets)
}

pub(crate) fn changes(assets: Assets) -> Router {
    Router::new().route("/api/assets/{id}", patch(relabel).delete(delete)).with_state(assets)
}

async fn read(State(assets): State<Assets>, Path(name): Path<String>, asked: HeaderMap) -> Result<Response, Problem> {
    let Ok(address) = format!("images/{name}").parse::<Address>() else {
        return Ok(missing());
    };
    let key = key(address)?;
    let Some(blob) = assets.blobs().get_dyn(&key).await? else {
        return Ok(missing());
    };
    let tag = blob.meta.etag.as_deref().map(|t| format!("\"{}\"", t.trim_matches('"')));
    let tag = tag.and_then(|t| HeaderValue::from_str(&t).ok());
    let mut answer = Response::new(Body::empty());
    let headers = answer.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, address.format.content_type()),
        (header::CACHE_CONTROL, MAY_BE_KEPT),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers.insert("cross-origin-resource-policy", HeaderValue::from_static("cross-origin"));
    if let Some(tag) = &tag {
        headers.insert(header::ETAG, tag.clone());
    }
    if tag.is_some() && asked.get(header::IF_NONE_MATCH) == tag.as_ref() {
        *answer.status_mut() = StatusCode::NOT_MODIFIED;
        return Ok(answer);
    }
    headers.insert(header::CONTENT_LENGTH, blob.meta.size.into());
    *answer.body_mut() = Body::from_stream(blob.body.into_stream());
    Ok(answer)
}

fn missing() -> Response {
    (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")], "There is nothing here.\n").into_response()
}

async fn create(
    State(assets): State<Assets>,
    Extension(who): Extension<GrantIdentity>,
    mut form: Multipart,
) -> Result<(StatusCode, Json<Asset>), Problem> {
    const PARTS: Problem = Problem::Unusable("send a part named 'file', after an optional part 'about' with JSON");
    let _place = assets.place().await?;
    let mut about = About::default();
    let mut part = next(&mut form).await?.ok_or(PARTS)?;
    if part.name() == Some("about") {
        let text = receive(part, LARGEST_ABOUT).await?;
        about = serde_json::from_slice(&text)
            .map_err(|_| Problem::Unusable("'about' may have 'labels' and 'generated', and nothing else"))?;
        part = next(&mut form).await?.ok_or(PARTS)?;
    }
    if part.name() != Some("file") {
        return Err(PARTS);
    }
    let file = receive(part, assets.limits().bytes).await?;
    Ok((StatusCode::CREATED, Json(assets.save(Person::from(&who), about, file).await?)))
}

async fn next(form: &mut Multipart) -> Result<Option<Field<'_>>, Problem> {
    let part = tokio::time::timeout(LONGEST_PAUSE, form.next_field()).await;
    part.map_err(|_| Problem::CutOff)?.map_err(|_| Problem::CutOff)
}

async fn redeem(
    State(assets): State<Assets>,
    Path(ticket): Path<String>,
    file: Body,
) -> Result<(StatusCode, Json<Asset>), Problem> {
    let (person, about) = assets.redeem(&ticket).await?;
    let _place = assets.place().await?;
    let file = receive(file.into_data_stream(), assets.limits().bytes).await?;
    Ok((StatusCode::CREATED, Json(assets.save(person, about, file).await?)))
}

/// Reads until the end, or until it's more than allowed.
async fn receive<B: AsRef<[u8]>, E>(pieces: impl Stream<Item = Result<B, E>>, limit: u64) -> Result<Vec<u8>, Problem> {
    let mut pieces = std::pin::pin!(pieces);
    let mut all = Vec::new();
    while let Some(piece) = tokio::time::timeout(LONGEST_PAUSE, pieces.next()).await.map_err(|_| Problem::CutOff)? {
        let piece = piece.map_err(|_| Problem::CutOff)?;
        if (all.len() + piece.as_ref().len()) as u64 > limit {
            return Err(Refused::TooManyBytes { limit }.into());
        }
        all.extend_from_slice(piece.as_ref());
    }
    Ok(all)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    label: Option<String>,
    after: Option<Uuid>,
    limit: Option<u32>,
}

async fn list(
    State(assets): State<Assets>,
    Extension(who): Extension<GrantIdentity>,
    Query(which): Query<Which>,
) -> Result<Json<Vec<Asset>>, Problem> {
    let found = assets.list(&Person::from(&who), which.label.as_deref(), which.after, which.limit).await?;
    Ok(Json(found))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    labels: Vec<String>,
}

async fn relabel(
    State(assets): State<Assets>,
    Extension(who): Extension<GrantIdentity>,
    Path(id): Path<Uuid>,
    Json(change): Json<Change>,
) -> Result<Json<Asset>, Problem> {
    Ok(Json(assets.relabel(&Person::from(&who), id, &change.labels).await?))
}

async fn delete(
    State(assets): State<Assets>,
    Extension(who): Extension<GrantIdentity>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, Problem> {
    assets.delete(&Person::from(&who), id).await?;
    Ok(StatusCode::NO_CONTENT)
}
