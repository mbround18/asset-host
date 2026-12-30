use std::{fmt::Display, path::PathBuf, sync::Arc};

use asset_host_client::{Client, Trouble};
use asset_host_core::{About, Address, Labels};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageError, codecs::jpeg::JpegEncoder};
use mbr_mcp_core::{
    guard::{ReadOnly, annotations},
    result::{failed, respond},
    schema::compact,
    server_info,
};
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, ErrorData, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::{sync::Mutex, task::JoinHandle};
use uuid::Uuid;

use crate::{Drafts, Painter, Wish};

/// The host has its own, usually lower limit. This one keeps this program's memory in bounds.
const LARGEST: u64 = 1024 * 1024 * 1024;

/// The tools on a person's own computer.
#[derive(Clone)]
pub struct Companion {
    router: ToolRouter<Self>,
    host: Client,
    painter: Painter,
    drafts: Drafts,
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
    /// Show the picture to you and keep it on this computer, instead of uploading it.
    #[serde(default)]
    draft: bool,
}

#[derive(Deserialize, JsonSchema)]
struct Chosen {
    /// The name of the draft, from the answer of generate_image.
    draft: String,
    /// Words to find it by. The ones given with the draft if not given.
    labels: Option<Vec<String>>,
}

#[derive(Serialize)]
struct Shown {
    draft: String,
    file: PathBuf,
    seed: Option<u64>,
    width: u32,
    height: u32,
    next: &'static str,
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
    pub fn new(host: Client, painter: Painter, drafts: Drafts, read_only: bool) -> Self {
        let mut router = compact(Self::tool_router());
        annotations::set(&mut router, "list_assets", annotations::read_only());
        annotations::set(&mut router, "set_labels", annotations::idempotent());
        annotations::set(&mut router, "delete_asset", annotations::destructive());
        Self { router, host, painter, drafts, read_only: ReadOnly(read_only), signing_in: Arc::default() }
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

    #[tool(description = "Make a picture from a description on this computer's GPU. When you're asked for one good \
                          picture, make drafts first: call this with draft set to true two or more times, with \
                          different seeds or a better description, look at each picture you get back, and pass the \
                          best one to upload_draft. Drafts stay on this computer and need no sign-in. Without draft, \
                          the picture is uploaded at once, unseen, and anyone who has the public address can open it \
                          without signing in. The generator starts by itself when it's off, which can take a few \
                          minutes, and stops by itself later.")]
    async fn generate_image(&self, Parameters(p): Parameters<Generate>) -> Answer {
        if let Err(e) = self.read_only.ensure_writable("generate_image") {
            return refuse(e);
        }
        // What would stop the upload is found before the GPU works for nothing.
        if let Err(e) = Labels::new(&p.labels) {
            return refuse(e);
        }
        if !p.draft
            && let Err(e) = self.host.ready().await
        {
            return refuse(e);
        }
        let wish =
            Wish { prompt: p.prompt, width: p.width.unwrap_or(1024), height: p.height.unwrap_or(1024), seed: p.seed };
        let painting = match self.painter.paint(&wish).await {
            Ok(painting) => painting,
            Err(e) => return refuse(e),
        };
        let about = About { labels: p.labels, generated: Some(painting.generated) };
        if p.draft {
            return self.show(&painting.bytes, &about);
        }
        match self.host.upload(painting.bytes.clone(), &about).await {
            Ok(asset) => answer(Ok::<_, Trouble>(asset)),
            // A picture that took the GPU minutes isn't thrown away.
            Err(e) => refuse(match self.drafts.keep(&painting.bytes, &about) {
                Ok((name, _)) => format!(
                    "the picture was made, but not uploaded: {e}. It's kept as draft {name}. When that's solved, \
                     upload it with upload_draft"
                ),
                Err(lost) => format!("the picture was made, but not uploaded: {e}. Keeping it here failed too: {lost}"),
            }),
        }
    }

    #[tool(description = "Upload a draft that generate_image made, with its description, seed and labels. Anyone who \
                          has the public address can open it without signing in. The draft is gone after that; the \
                          others are removed by themselves after a week.")]
    async fn upload_draft(&self, Parameters(p): Parameters<Chosen>) -> Answer {
        if let Err(e) = self.read_only.ensure_writable("upload_draft") {
            return refuse(e);
        }
        let name = p.draft.trim();
        let (picture, mut about) = match self.drafts.open(name) {
            Ok(draft) => draft,
            Err(e) => return refuse(e),
        };
        if let Some(labels) = p.labels {
            about.labels = labels;
        }
        let asset = self.host.upload(picture, &about).await;
        if asset.is_ok() {
            self.drafts.remove(name);
        }
        answer(asset)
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

    fn show(&self, picture: &[u8], about: &About) -> Answer {
        let (small, width, height) = match preview(picture) {
            Ok(preview) => preview,
            Err(e) => return refuse(format!("the generator gave no usable picture: {e}")),
        };
        let (draft, file) = match self.drafts.keep(picture, about) {
            Ok(kept) => kept,
            Err(e) => return refuse(format!("the picture was made, but couldn't be kept: {e}")),
        };
        let seed = about.generated.as_ref().and_then(|g| g.seed);
        let next = "look at the picture. Upload it with upload_draft, or make another draft";
        let mut shown = answer(Ok::<_, Trouble>(Shown { draft, file, seed, width, height, next }))?;
        shown.content.push(ContentBlock::image(small, "image/jpeg"));
        Ok(shown)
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

/// Larger pictures are shown smaller. The file keeps its size.
const SHOWN: u32 = 1024;

/// The picture as a small jpeg in base64, and the size it really has.
fn preview(picture: &[u8]) -> Result<(String, u32, u32), ImageError> {
    let picture = image::load_from_memory(picture)?;
    let (width, height) = (picture.width(), picture.height());
    let small = if width.max(height) > SHOWN { picture.thumbnail(SHOWN, SHOWN) } else { picture };
    let mut jpeg = Vec::new();
    DynamicImage::from(small.into_rgb8()).write_with_encoder(JpegEncoder::new_with_quality(&mut jpeg, 88))?;
    Ok((STANDARD.encode(jpeg), width, height))
}

#[tool_handler(router = self.router)]
impl ServerHandler for Companion {
    fn get_info(&self) -> ServerConfig {
        server_info!(
            name = "asset-host",
            "Uploads pictures from this computer to the person's asset host, and makes new ones on its GPU. For one \
             good picture, make a few drafts with generate_image, look at them, and upload the best with upload_draft. \
             No other program is needed: the picture generator starts and stops by itself. Everything uploaded is public to whoever has the address. When a tool says that nobody is signed in, call sign_in."
        )
    }
}
