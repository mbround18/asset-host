//! A whole asset host for tests: the real service on a local port, with a throwaway Postgres and S3
//! in containers, and a made-up provider to sign in with.

use std::{collections::HashMap, io::Cursor, sync::Arc};

use asset_host_core::{Format, Limits};
use asset_host_server::{MIGRATOR, Settings, build};
use axum::{
    Router,
    body::Body,
    http::{HeaderName, Request, StatusCode, header},
};
use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use image::{DynamicImage, ImageFormat, RgbImage};
use mbr_auth_axum::AuthState;
use mbr_auth_testkit::{ClaimsBuilder, FakeProvider, SessionJar};
use mbr_blob_s3::{S3BlobStore, S3Config};
use mbr_store_testkit::containers::{self, Minio, Postgres};
use mbr_testkit::SystemClock;
use reqwest::Client;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

pub const BACK: &str = "http://127.0.0.1:9/callback";

pub struct Host {
    pub origin: Url,
    pub router: Router,
    pub pool: PgPool,
    pub blobs: Arc<S3BlobStore>,
    pub web: Client,
    provider: FakeProvider,
    _running: (Arc<Postgres>, Arc<Minio>),
}

impl Host {
    pub async fn start() -> Self {
        Self::start_with(Limits::default(), None).await
    }

    pub async fn start_with(limits: Limits, caller_header: Option<HeaderName>) -> Self {
        let (postgres, s3) = tokio::join!(containers::postgres(), containers::minio());
        let (postgres, s3) = (postgres.unwrap(), s3.unwrap());
        let pool = PgPool::connect(postgres.owner_url.expose_secret()).await.unwrap();
        MIGRATOR.run(&pool).await.unwrap();
        let config: HashMap<String, String> = [
            ("S3_BUCKET", s3.bucket.as_str()),
            ("S3_ENDPOINT", &s3.endpoint),
            ("S3_REGION", &s3.region),
            ("S3_ACCESS_KEY_ID", &s3.access_key),
            ("S3_SECRET_ACCESS_KEY", s3.secret_key.expose_secret()),
            ("S3_ALLOW_HTTP", "true"),
            ("S3_PATH_STYLE", "true"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into();
        let blobs = Arc::new(S3BlobStore::connect(S3Config::from_lookup(config).unwrap()).unwrap());
        blobs.ensure_bucket(true).await.unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let provider = FakeProvider::new(Url::parse("https://id.example.test").unwrap(), Arc::new(SystemClock));
        let sign_in = AuthState::builder(origin.clone()).provider(provider.clone());
        let settings = Settings { origin: origin.clone(), limits, caller_header };
        let service = build(settings, pool.clone(), blobs.clone(), sign_in).await.unwrap();
        let router = service.router.clone();
        tokio::spawn(async move { axum::serve(listener, service.router).await });
        let web = Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        Self { origin, router, pool, blobs, web, provider, _running: (postgres, s3) }
    }

    pub fn at(&self, path: &str) -> Url {
        self.origin.join(path).unwrap()
    }

    /// A new person in a browser, not signed in yet.
    pub fn person(&self) -> Browser<'_> {
        Browser { host: self, name: format!("person-{}", Uuid::new_v4()), jar: SessionJar::new() }
    }
}

pub struct Browser<'a> {
    host: &'a Host,
    pub name: String,
    pub jar: SessionJar,
}

impl Browser<'_> {
    pub async fn get(&mut self, path: &str) -> (StatusCode, String, String) {
        let answer = self.jar.get(&self.host.router, path).await;
        let to = answer.headers().get(header::LOCATION).map(|v| v.to_str().unwrap().to_owned());
        (answer.status(), to.unwrap_or_default(), String::from_utf8_lossy(answer.body()).into_owned())
    }

    pub async fn post(&mut self, path: &str, form: &[(&str, &str)]) -> (StatusCode, String, String) {
        let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::HOST, self.host.origin.authority())
            .header(header::ORIGIN, self.host.origin.origin().ascii_serialization())
            .body(Body::from(body))
            .unwrap();
        let answer = self.jar.send(&self.host.router, request).await;
        let to = answer.headers().get(header::LOCATION).map(|v| v.to_str().unwrap().to_owned());
        (answer.status(), to.unwrap_or_default(), String::from_utf8_lossy(answer.body()).into_owned())
    }

    /// Goes through the provider, from a page that asks for signing in. Gives where it leads back to.
    pub async fn sign_in(&mut self, login: &str) -> String {
        let (status, to, body) = self.get(login).await;
        assert!(status.is_redirection(), "{status} {body}");
        let state = value(&Url::parse(&to).unwrap(), "state");
        let code = Uuid::new_v4().to_string();
        self.host.provider.stage_code(&code, ClaimsBuilder::new(&self.name).build());
        let (status, to, body) = self.get(&format!("/auth/callback?code={code}&state={state}")).await;
        assert!(status.is_redirection(), "{status} {body}");
        to
    }

    /// Follows a program's authorization address up to the consent page, signing in on the way.
    /// Gives the page.
    pub async fn open_consent(&mut self, authorize: &Url) -> String {
        let (status, to, body) = self.get(&authorize[url::Position::BeforePath..]).await;
        assert!(status.is_redirection(), "{status} {body}");
        let consent = Url::parse(&to).unwrap()[url::Position::BeforePath..].to_owned();
        let (mut status, mut to, mut page) = self.get(&consent).await;
        if status.is_redirection() {
            to = self.sign_in(&to).await;
            let path = self.host.at(&to)[url::Position::BeforePath..].to_owned();
            (status, to, page) = self.get(&path).await;
        }
        assert_eq!(status, StatusCode::OK, "{to} {page}");
        page
    }

    /// Says yes to everything on the consent page. Gives the address the program gets its answer at.
    pub async fn approve(&mut self, authorize: &Url) -> Url {
        let page = self.open_consent(authorize).await;
        let (req, csrf) = (field(&page, "req"), field(&page, "csrf"));
        let mut form = vec![("req", req.as_str()), ("csrf", &csrf), ("decision", "approve")];
        for scope in ["scope_assets:read", "scope_assets:write"] {
            if page.contains(scope) {
                form.push((scope, "on"));
            }
        }
        let (status, to, body) = self.post("/consent", &form).await;
        assert!(status.is_redirection(), "{status} {body}");
        Url::parse(&to).unwrap()
    }

    /// A token for one of the host's resources (`/mcp` or `/api`), as a program would get it.
    pub async fn token(&mut self, resource: &str, scopes: &str) -> String {
        let (host, web) = (self.host, &self.host.web);
        let new =
            json!({ "client_name": "test program", "redirect_uris": [BACK], "token_endpoint_auth_method": "none" });
        let client: Value = web.post(host.at("/oauth/register")).json(&new).send().await.unwrap().json().await.unwrap();
        let client = client["client_id"].as_str().unwrap();
        let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let resource = host.at(resource);
        let mut authorize = host.at("/oauth/authorize");
        authorize.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", client),
            ("redirect_uri", BACK),
            ("scope", scopes),
            ("state", "ours"),
            ("resource", resource.as_str()),
            ("code_challenge", &BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier))),
            ("code_challenge_method", "S256"),
        ]);
        let back = self.approve(&authorize).await;
        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", client),
            ("redirect_uri", BACK),
            ("code", &value(&back, "code")),
            ("code_verifier", &verifier),
            ("resource", resource.as_str()),
        ];
        let answer: Value = web.post(host.at("/oauth/token")).form(&form).send().await.unwrap().json().await.unwrap();
        answer["access_token"].as_str().unwrap_or_else(|| panic!("{answer}")).to_owned()
    }
}

pub fn value(url: &Url, name: &str) -> String {
    let found = url.query_pairs().find(|(k, _)| k == name);
    found.unwrap_or_else(|| panic!("no {name} in {url}")).1.into_owned()
}

/// The value of a hidden field.
pub fn field(page: &str, name: &str) -> String {
    let start = format!("name={name} value=\"");
    let rest = page.split_once(&start).unwrap_or_else(|| panic!("no {name} in {page}")).1;
    rest.split_once('"').unwrap().0.to_owned()
}

/// A small picture that is different every time.
pub fn picture(format: Format) -> Vec<u8> {
    let shade = Uuid::new_v4().as_bytes()[0];
    let picture = RgbImage::from_fn(40, 30, |x, y| image::Rgb([x as u8 * 6, y as u8 * 8, shade]));
    let to = match format {
        Format::Png => ImageFormat::Png,
        Format::Jpeg => ImageFormat::Jpeg,
        Format::Webp => ImageFormat::WebP,
    };
    let mut out = Cursor::new(Vec::new());
    DynamicImage::from(picture).write_to(&mut out, to).unwrap();
    out.into_inner()
}

/// A JPEG whose EXIF has the given text in it.
pub fn telling_jpeg(secret: &str) -> Vec<u8> {
    let plain = picture(Format::Jpeg);
    let exif = [b"Exif\0\0".as_slice(), secret.as_bytes()].concat();
    let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
    out.extend((exif.len() as u16 + 2).to_be_bytes());
    out.extend(exif);
    out.extend(&plain[2..]);
    out
}
