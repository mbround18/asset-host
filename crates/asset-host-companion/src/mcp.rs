use std::{fmt::Display, path::PathBuf, sync::Arc};

use asset_host_client::{Client, Trouble};
use asset_host_core::{About, Address, Format, Labels};
use mbr_mcp_core::{
    guard::{ReadOnly, annotations},
    result::{failed, respond},
    schema::compact,
    server_info,
};
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ErrorData, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::{sync::Mutex, task::JoinHandle};
use uuid::Uuid;

use crate::painter::{Painter, Wish};

/// The host has its own, usually lower limit. This one keeps this program's memory in bounds.
const LARGEST: u64 = 1024 * 1024 * 1024;

/// The tools on a person's own computer.
#[derive(Clone)]
pub struct Companion {
    router: ToolRouter<Self>,
    host: Client,
    painter: Painter,
    read_only: ReadOnly,
    signing_in: Arc<Mutex<Option<JoinHandle<()>>>>,
}

#[derive(Deserialize, JsonSchema)]
struct SignInAgain {
    /// Sign in even though a sign-in is kept already, for instance as somebody else.
    #[serde(default)]
    again: bool,
}

#[derive(Deserialize, JsonSchema)]
struct Upload {
    /// The full path of a png, jpeg or webp picture on this computer.
    path: PathBuf,
    /// Words to find it by, such as `portrait` or `map`.
    #[serde(default)]
    labels: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
struct Generate {
    /// What the picture shows, in plain sentences.
    prompt: String,
    /// 256 to 2048, in steps of 16. 1024 if not given.
    width: Option<u32>,
    /// 256 to 2048, in steps of 16. 1024 if not given.
    height: Option<u32>,
    /// The same seed, prompt and size give the same picture.
    seed: Option<u64>,
    /// Words to find it by, such as `portrait` or `map`.
    #[serde(default)]
    labels: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
struct Listed {
    /// Only assets with this label.
    label: Option<String>,
    /// The id of the last asset of the previous page.
    after: Option<Uuid>,
    /// At most this many, up to 50. 20 if not given.
    limit: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
struct Relabelled {
    /// The public address or the id of one of your assets.
    asset: String,
    /// All labels it should have from now on. The old ones are replaced.
    labels: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
struct Deleted {
    /// The public address or the id of one of your assets.
    asset: String,
    /// Set to true only after the person has said yes to deleting this very asset.
    #[serde(default)]
    confirm: bool,
}

type Answer = Result<CallToolResult, ErrorData>;

fn answer<E: Display>(outcome: Result<impl Serialize, E>) -> Answer {
    match outcome.map(|value| serde_json::to_string(&value)) {
        Ok(text) => respond(text),
        Err(e) => Ok(failed(e)),
    }
}

fn refuse(why: impl Display) -> Answer {
    Ok(failed(why))
}

#[tool_router]
impl Companion {
    pub fn new(host: Client, painter: Painter, read_only: bool) -> Self {
        let mut router = compact(Self::tool_router());
        annotations::set(&mut router, "list_assets", annotations::read_only());
        annotations::set(&mut router, "set_labels", annotations::idempotent());
        annotations::set(&mut router, "delete_asset", annotations::destructive());
        Self { router, host, painter, read_only: ReadOnly(read_only), signing_in: Arc::default() }
    }

    #[tool(description = "Sign in to the asset host. Give the person the address from the answer: they open it in a \
                          browser on this computer, within 10 minutes. After that the other tools work.")]
    async fn sign_in(&self, Parameters(p): Parameters<SignInAgain>) -> Answer {
        if !p.again {
            match self.host.ready().await {
                Ok(()) => return respond::<_, Trouble>(Ok("You're signed in already.".to_owned())),
                Err(Trouble::SignInFirst) => {}
                Err(e) => return refuse(e),
            }
        }
        let sign_in = match self.host.sign_in().await {
            Ok(sign_in) => sign_in,
            Err(e) => return refuse(e),
        };
        let url = sign_in.url().to_string();
        let waiting = tokio::spawn(async move {
            match sign_in.finish().await {
                Ok(()) => tracing::info!("signed in"),
                Err(e) => tracing::warn!(error = %e, "not signed in"),
            }
        });
        // Only the newest address counts.
        if let Some(old) = self.signing_in.lock().await.replace(waiting) {
            old.abort();
        }
        respond::<_, Trouble>(Ok(format!("Open this address in a browser on this computer to sign in:\n{url}")))
    }

    #[tool(description = "Upload a png, jpeg or webp picture from this computer. Anyone who has the public address \
                          can open it without signing in. Location and other hidden data are removed.")]
    async fn upload_image(&self, Parameters(p): Parameters<Upload>) -> Answer {
        if let Err(e) = self.read_only.ensure_writable("upload_image") {
            return refuse(e);
        }
        let file = match read(p.path).await {
            Ok(file) => file,
            Err(e) => return refuse(format!("couldn't read the file: {e}")),
        };
        answer(self.host.upload(file, &About { labels: p.labels, generated: None }).await)
    }

    #[tool(
        description = "Make a picture from a description on this computer's GPU, and upload it. Anyone who has the \
                          public address can open it without signing in. This can take a few minutes."
    )]
    async fn generate_image(&self, Parameters(p): Parameters<Generate>) -> Answer {
        if let Err(e) = self.read_only.ensure_writable("generate_image") {
            return refuse(e);
        }
        // What would stop the upload is found before the GPU works for nothing.
        if let Err(e) = Labels::new(&p.labels) {
            return refuse(e);
        }
        if let Err(e) = self.host.ready().await {
            return refuse(e);
        }
        let wish =
            Wish { prompt: p.prompt, width: p.width.unwrap_or(1024), height: p.height.unwrap_or(1024), seed: p.seed };
        let painting = match self.painter.paint(&wish).await {
            Ok(painting) => painting,
            Err(e) => return refuse(e),
        };
        let about = About { labels: p.labels, generated: Some(painting.generated) };
        match self.host.upload(painting.bytes.clone(), &about).await {
            Ok(asset) => answer(Ok::<_, Trouble>(asset)),
            Err(e) => refuse(match keep(&painting.bytes) {
                Ok(path) => format!("the picture was made, but not uploaded: {e}. It's in {}", path.display()),
                Err(lost) => format!("the picture was made, but not uploaded: {e}. Keeping it here failed too: {lost}"),
            }),
        }
    }

    #[tool(description = "List your own assets, newest first.")]
    async fn list_assets(&self, Parameters(p): Parameters<Listed>) -> Answer {
        answer(self.host.list(p.label.as_deref(), p.after, p.limit).await)
    }

    #[tool(description = "Replace the labels of one of your assets.")]
    async fn set_labels(&self, Parameters(p): Parameters<Relabelled>) -> Answer {
        if let Err(e) = self.read_only.ensure_writable("set_labels") {
            return refuse(e);
        }
        match self.id_in(&p.asset) {
            Some(id) => answer::<Trouble>(self.host.relabel(id, &p.labels).await),
            None => refuse(NO_ASSET),
        }
    }

    #[tool(description = "Delete one of your assets for good. Every link to it stops working and it can't be brought \
                          back. Ask the person about this very asset first.")]
    async fn delete_asset(&self, Parameters(p): Parameters<Deleted>) -> Answer {
        if let Err(e) = self.read_only.ensure_writable("delete_asset") {
            return refuse(e);
        }
        if !p.confirm {
            return refuse(
                "nothing was deleted: ask the person whether this asset may go for good, then set confirm to true",
            );
        }
        let Some(id) = self.id_in(&p.asset) else {
            return refuse(NO_ASSET);
        };
        respond(
            self.host
                .delete(id)
                .await
                .map(|()| format!("Deleted {id}. Copies in caches can stay visible for up to a day.")),
        )
    }

    fn id_in(&self, given: &str) -> Option<Uuid> {
        let given = given.trim();
        let path = given.strip_prefix(self.host.origin().as_str()).unwrap_or(given);
        path.parse::<Address>().map(|a| a.id).or_else(|_| Uuid::try_parse(path)).ok()
    }
}

const NO_ASSET: &str = "give the public address or the id of an asset";

async fn read(path: PathBuf) -> std::io::Result<Vec<u8>> {
    let about = tokio::fs::metadata(&path).await?;
    if !about.is_file() || about.len() > LARGEST {
        return Err(std::io::Error::other("it isn't a file, or it's too large"));
    }
    tokio::fs::read(path).await
}

/// A picture that took the GPU minutes isn't thrown away.
fn keep(bytes: &[u8]) -> std::io::Result<PathBuf> {
    let end = Format::of(bytes).map_or("bin", Format::extension);
    let file = tempfile::Builder::new().prefix("asset-host-").suffix(&format!(".{end}")).tempfile()?;
    std::fs::write(file.path(), bytes)?;
    Ok(file.keep()?.1)
}

#[tool_handler(router = self.router)]
impl ServerHandler for Companion {
    fn get_info(&self) -> ServerConfig {
        server_info!(
            name = "asset-host",
            "Uploads pictures from this computer to the person's asset host, and makes new ones on its GPU. Everything \
             uploaded is public to whoever has the address. When a tool says that nobody is signed in, call sign_in."
        )
    }
}
