//! An asset host as seen from a person's own computer: signing in through the browser, keeping
//! the tokens, and what can be done with one's own assets.

mod sign_in;
mod tokens;

use std::{path::PathBuf, time::Duration};

use asset_host_core::{About, Asset, Format};
use bytes::Bytes;
use reqwest::{
    Method, RequestBuilder, Response, StatusCode,
    multipart::{Form, Part},
    redirect::Policy,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use url::Url;
use uuid::Uuid;

pub use sign_in::SignIn;

/// Why something didn't work. The text is meant for the person, or for the model helping them.
#[derive(Debug, thiserror::Error)]
pub enum Trouble {
    #[error("you aren't signed in to the asset host, or no longer. Sign in first")]
    SignInFirst,
    #[error("signing in didn't work: {0}")]
    NotSignedIn(String),
    #[error("{0}")]
    Refused(String),
    #[error("only png, jpeg and webp pictures can be uploaded")]
    NotAPicture,
    #[error("the asset host can't be reached: {0}")]
    Unreachable(String),
    #[error("the asset host gave an answer that makes no sense: {0}")]
    Strange(String),
    #[error("the address of the asset host has to start with https://, or be on this computer")]
    NotPrivate,
    #[error("couldn't keep the sign-in on this computer: {0}")]
    Keeping(#[from] std::io::Error),
}

impl From<reqwest::Error> for Trouble {
    fn from(e: reqwest::Error) -> Self {
        // Without the address, because it can hold a one-time code.
        let e = e.without_url();
        if e.is_decode() { Self::Strange(e.to_string()) } else { Self::Unreachable(root(&e)) }
    }
}

fn root(e: &dyn std::error::Error) -> String {
    let mut deepest = e;
    while let Some(source) = deepest.source() {
        deepest = source;
    }
    deepest.to_string()
}

/// One asset host, for one person.
#[derive(Clone)]
pub struct Client {
    pub(crate) web: reqwest::Client,
    pub(crate) origin: Url,
    pub(crate) kept: tokens::Kept,
}

impl Client {
    /// `folder` is where the sign-in is kept, readable only by the person.
    pub fn new(host: &Url, folder: PathBuf) -> Result<Self, Trouble> {
        let here = match host.host() {
            Some(url::Host::Domain(name)) => name == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        };
        if host.scheme() != "https" && !(host.scheme() == "http" && here) {
            return Err(Trouble::NotPrivate);
        }
        let origin = host.join("/").map_err(|_| Trouble::NotPrivate)?;
        let web = reqwest::Client::builder()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(120))
            .build()?;
        let kept = tokens::Kept::new(folder, &origin);
        Ok(Self { web, origin, kept })
    }

    pub fn origin(&self) -> &Url {
        &self.origin
    }

    /// Whether requests can be made now. This asks the host for a new token if the old one is over.
    pub async fn ready(&self) -> Result<(), Trouble> {
        self.token(None).await.map(drop)
    }

    pub async fn upload(&self, file: Vec<u8>, about: &About) -> Result<Asset, Trouble> {
        // The host checks this too. Here it keeps other files from leaving the computer.
        let format = Format::of(&file).ok_or(Trouble::NotAPicture)?;
        let about = serde_json::to_string(about).map_err(|e| Trouble::Strange(e.to_string()))?;
        let file = Bytes::from(file);
        let answer = self
            .ask(Method::POST, "/api/assets", |request| {
                let file = Part::stream_with_length(file.clone(), file.len() as u64)
                    .file_name(format!("picture.{}", format.extension()));
                request.multipart(Form::new().text("about", about.clone()).part("file", file))
            })
            .await?;
        read(answer).await
    }

    pub async fn list(
        &self,
        label: Option<&str>,
        after: Option<Uuid>,
        limit: Option<u32>,
    ) -> Result<Vec<Asset>, Trouble> {
        let which = [
            ("label", label.map(ToOwned::to_owned)),
            ("after", after.map(|a| a.to_string())),
            ("limit", limit.map(|l| l.to_string())),
        ];
        let path = {
            let mut path = url::form_urlencoded::Serializer::new("/api/assets?".to_owned());
            path.extend_pairs(which.iter().filter_map(|(name, value)| Some((name, value.as_ref()?))));
            path.finish()
        };
        read(self.ask(Method::GET, &path, |r| r).await?).await
    }

    /// Replaces all labels.
    pub async fn relabel(&self, id: Uuid, labels: &[String]) -> Result<Asset, Trouble> {
        let path = format!("/api/assets/{id}");
        read(self.ask(Method::PATCH, &path, |r| r.json(&json!({ "labels": labels }))).await?).await
    }

    /// Deletes for good.
    pub async fn delete(&self, id: Uuid) -> Result<(), Trouble> {
        self.ask(Method::DELETE, &format!("/api/assets/{id}"), |r| r).await.map(drop)
    }

    async fn ask(
        &self,
        method: Method,
        path: &str,
        with: impl Fn(RequestBuilder) -> RequestBuilder,
    ) -> Result<Response, Trouble> {
        let address = self.at(path)?;
        let mut token = self.token(None).await?;
        let mut answer = with(self.web.request(method.clone(), address.clone())).bearer_auth(&token).send().await?;
        if answer.status() == StatusCode::UNAUTHORIZED {
            token = self.token(Some(&token)).await?;
            answer = with(self.web.request(method, address)).bearer_auth(&token).send().await?;
        }
        accepted(answer).await
    }

    pub(crate) fn at(&self, path: &str) -> Result<Url, Trouble> {
        self.origin.join(path).map_err(|e| Trouble::Strange(e.to_string()))
    }
}

async fn read<T: DeserializeOwned>(answer: Response) -> Result<T, Trouble> {
    Ok(answer.json().await?)
}

async fn accepted(answer: Response) -> Result<Response, Trouble> {
    #[derive(Deserialize)]
    struct Said {
        error: String,
    }
    let status = answer.status();
    if status.is_success() {
        return Ok(answer);
    }
    // What stands in front of a host, such as a proxy, doesn't answer in the host's way.
    let said = answer.json::<Said>().await.map(|s| s.error);
    Err(match status {
        StatusCode::UNAUTHORIZED => Trouble::SignInFirst,
        StatusCode::FORBIDDEN => {
            Trouble::Refused("your sign-in doesn't allow this. Sign in again and allow uploading".to_owned())
        }
        StatusCode::PAYLOAD_TOO_LARGE => Trouble::Refused(said.unwrap_or_else(|_| "the file is too large".to_owned())),
        _ => match said {
            Ok(said) => Trouble::Refused(said),
            Err(_) => Trouble::Unreachable(format!("it answered with status {status}")),
        },
    })
}
