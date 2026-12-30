#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{fs::File, path::Path};

use asset_host_client::Client;
use asset_host_companion::{Companion, Drafts, Painter};
use asset_host_core::Format;
use asset_host_testkit::{Host, picture};
use base64::Engine as _;
use mbr_imagegen::{DynImageGenerator, MemGenerator};
use mbr_mcp_testkit::duplex_client;
use rmcp::{RoleClient, model::CallToolRequestParams, service::RunningService};
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;

struct Desk {
    tools: RunningService<RoleClient, ()>,
    folder: TempDir,
}

impl Desk {
    async fn new(host: &Host, generator: MemGenerator, read_only: bool) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let client = Client::new(&host.origin, folder.path().join("kept")).unwrap();
        let painter = Painter::new(DynImageGenerator::new(generator), folder.path().join("turns/8086"))
            .sharing(folder.path().join("gpu.lock"));
        let drafts = Drafts::new(folder.path().join("drafts"));
        let (tools, _server) = duplex_client(Companion::new(client, painter, drafts, read_only)).await.unwrap();
        Self { tools, folder }
    }

    /// A draft: what the answer says, and the picture in it.
    async fn draft(&self, with: Value) -> (Value, image::DynamicImage) {
        let mut with = with;
        with["draft"] = json!(true);
        let asked = CallToolRequestParams::new("generate_image").with_arguments(with.as_object().unwrap().clone());
        let answer = self.tools.call_tool(asked).await.unwrap();
        let text = &answer.content[0].as_text().unwrap().text;
        assert_ne!(answer.is_error, Some(true), "{text}");
        let shown = answer.content[1].as_image().unwrap();
        assert_eq!(shown.mime_type, "image/jpeg");
        let bytes = base64::engine::general_purpose::STANDARD.decode(&shown.data).unwrap();
        (serde_json::from_str(text).unwrap(), image::load_from_memory(&bytes).unwrap())
    }

    /// The text of the answer, and whether it worked.
    async fn call(&self, tool: &'static str, with: Value) -> (bool, String) {
        let asked = CallToolRequestParams::new(tool).with_arguments(with.as_object().unwrap().clone());
        let answer = self.tools.call_tool(asked).await.unwrap();
        (answer.is_error != Some(true), answer.content[0].as_text().unwrap().text.clone())
    }

    async fn done(&self, tool: &'static str, with: Value) -> Value {
        let (worked, text) = self.call(tool, with).await;
        assert!(worked, "{text}");
        serde_json::from_str(&text).unwrap()
    }

    async fn refused(&self, tool: &'static str, with: Value) -> String {
        let (worked, text) = self.call(tool, with).await;
        assert!(!worked, "{text}");
        text
    }

    async fn sign_in(&self, host: &Host) {
        let (worked, text) = self.call("sign_in", json!({})).await;
        assert!(worked, "{text}");
        let back = host.person().approve(&Url::parse(text.lines().last().unwrap()).unwrap()).await;
        let page = host.web.get(back).send().await.unwrap().text().await.unwrap();
        assert!(page.contains("You're signed in"), "{page}");
        assert!(self.call("sign_in", json!({})).await.1.contains("already"));
    }

    fn put(&self, name: &str, bytes: &[u8]) -> String {
        let path = self.folder.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    }
}

async fn status(host: &Host, asset: &Value) -> u16 {
    host.web.get(asset["url"].as_str().unwrap()).send().await.unwrap().status().as_u16()
}

#[tokio::test(flavor = "multi_thread")]
async fn files_go_up_and_can_be_managed() {
    let host = Host::start().await;
    let desk = Desk::new(&host, MemGenerator::new(), false).await;
    let png = desk.put("a.png", &picture(Format::Png));
    assert!(desk.refused("upload_image", json!({ "path": png })).await.contains("Sign in first"));
    desk.sign_in(&host).await;

    for format in Format::ALL {
        let path = desk.put("picture", &picture(format));
        let asset = desk.done("upload_image", json!({ "path": path, "labels": ["map"] })).await;
        assert_eq!(status(&host, &asset).await, 200);
        assert_eq!(asset["content_type"], format.content_type());
    }
    let text = desk.put("notes.png", b"my secret notes");
    assert!(desk.refused("upload_image", json!({ "path": text })).await.contains("only png, jpeg and webp"));
    desk.refused("upload_image", json!({ "path": desk.folder.path() })).await;

    let mine = desk.done("list_assets", json!({ "label": "map" })).await;
    assert_eq!(mine.as_array().unwrap().len(), 3);
    let (url, id) = (&mine[0]["url"], &mine[1]["id"]);
    assert_eq!(desk.done("set_labels", json!({ "asset": id, "labels": ["token"] })).await["labels"][0], "token");
    assert!(desk.refused("delete_asset", json!({ "asset": url })).await.contains("nothing was deleted"));
    assert_eq!(status(&host, &mine[0]).await, 200);
    assert!(desk.call("delete_asset", json!({ "asset": url, "confirm": true })).await.0);
    assert_eq!(status(&host, &mine[0]).await, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_made_picture_goes_up_with_how_it_was_made() {
    let host = Host::start().await;
    let desk = Desk::new(&host, MemGenerator::new(), false).await;
    assert!(desk.refused("generate_image", json!({ "prompt": "a fox" })).await.contains("Sign in first"));
    desk.sign_in(&host).await;
    let asset = desk.done("generate_image", json!({ "prompt": " a fox ", "seed": 7, "labels": ["portrait"] })).await;
    assert_eq!(status(&host, &asset).await, 200);
    assert_eq!(asset["generated"]["prompt"], "a fox");
    assert_eq!(asset["generated"]["seed"], 7);
    assert_eq!(asset["labels"][0], "portrait");

    assert!(desk.refused("generate_image", json!({ "prompt": "a fox", "width": 1000 })).await.contains("steps of 16"));
    assert!(desk.refused("generate_image", json!({ "prompt": " " })).await.contains("prompt"));
    desk.refused("generate_image", json!({ "prompt": "a fox", "labels": ["<b>"] })).await;
    assert_eq!(desk.done("list_assets", json!({})).await.as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_generator_that_is_off_is_named() {
    let host = Host::start().await;
    let desk = Desk::new(&host, MemGenerator::new().unreachable(), false).await;
    desk.sign_in(&host).await;
    assert!(desk.refused("generate_image", json!({ "prompt": "a fox" })).await.contains("isn't running"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gpu_is_only_used_in_turn() {
    let host = Host::start().await;
    let desk = Desk::new(&host, MemGenerator::new(), false).await;
    desk.sign_in(&host).await;
    let other: &Path = &desk.folder.path().join("gpu.lock");
    let other = File::create(other).unwrap();
    other.lock().unwrap();
    let mut made = Box::pin(desk.done("generate_image", json!({ "prompt": "a fox" })));
    let early = tokio::time::timeout(std::time::Duration::from_millis(1500), &mut made).await;
    assert!(early.is_err(), "it didn't wait for its turn");
    other.unlock().unwrap();
    assert_eq!(status(&host, &made.await).await, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn read_only_changes_nothing() {
    let host = Host::start().await;
    let desk = Desk::new(&host, MemGenerator::new(), true).await;
    desk.sign_in(&host).await;
    let png = desk.put("a.png", &picture(Format::Png));
    desk.refused("upload_image", json!({ "path": png })).await;
    desk.refused("generate_image", json!({ "prompt": "a fox" })).await;
    desk.refused("generate_image", json!({ "prompt": "a fox", "draft": true })).await;
    desk.refused("upload_draft", json!({ "draft": "00000000" })).await;
    assert_eq!(desk.done("list_assets", json!({})).await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draft_is_shown_without_a_sign_in_and_goes_up_when_chosen() {
    let host = Host::start().await;
    let desk = Desk::new(&host, MemGenerator::new(), false).await;
    let (first, shown) = desk.draft(json!({ "prompt": " a fox ", "seed": 7, "labels": ["portrait"] })).await;
    assert_eq!((shown.width(), shown.height()), (1, 1));
    assert_eq!(first["seed"], 7);
    let (second, _) = desk.draft(json!({ "prompt": "a fox", "seed": 8, "labels": ["portrait"] })).await;
    assert_ne!(first["draft"], second["draft"]);

    // Being signed out costs nothing: the draft is still there afterwards.
    let chosen = json!({ "draft": first["draft"] });
    assert!(desk.refused("upload_draft", chosen.clone()).await.contains("Sign in first"));
    desk.sign_in(&host).await;
    assert_eq!(desk.done("list_assets", json!({})).await, json!([]));

    let asset = desk.done("upload_draft", chosen.clone()).await;
    assert_eq!(status(&host, &asset).await, 200);
    assert_eq!(asset["generated"]["prompt"], "a fox");
    assert_eq!(asset["generated"]["seed"], 7);
    assert_eq!(asset["labels"], json!(["portrait"]));
    assert!(desk.refused("upload_draft", chosen).await.contains("no such draft"), "it would go up twice");

    let asset = desk.done("upload_draft", json!({ "draft": second["draft"], "labels": ["map"] })).await;
    assert_eq!(asset["labels"], json!(["map"]));
}
