//! The whole service over HTTP, on a throwaway Postgres and S3.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use asset_host_core::{Format, Limits};
use asset_host_testkit::{Browser, Host, field, picture, telling_jpeg, value};
use reqwest::{
    Method, Response, StatusCode, header,
    multipart::{Form, Part},
};
use serde_json::{Value, json};
use url::Url;

const BOTH: &str = "assets:read assets:write";

async fn upload(host: &Host, token: &str, about: Value, file: Vec<u8>) -> Response {
    let form = Form::new().text("about", about.to_string()).part("file", Part::bytes(file));
    host.web.post(host.at("/api/assets")).bearer_auth(token).multipart(form).send().await.unwrap()
}

async fn ask(host: &Host, token: &str, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    let answer = host.web.request(method, host.at(path)).bearer_auth(token).json(&body).send().await.unwrap();
    let status = answer.status();
    (status, serde_json::from_str(&answer.text().await.unwrap()).unwrap_or_default())
}

/// A signed-in MCP client.
struct Mcp<'a> {
    host: &'a Host,
    token: String,
    session: String,
}

impl<'a> Mcp<'a> {
    async fn open(host: &'a Host, person: &mut Browser<'_>) -> Self {
        let token = person.token("/mcp", BOTH).await;
        let mut mcp = Self { host, token, session: String::new() };
        let hello = json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": { "name": "test", "version": "1" } });
        let answer = mcp.send(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": hello })).await;
        assert_eq!(answer.status(), StatusCode::OK);
        if let Some(session) = answer.headers().get("mcp-session-id") {
            mcp.session = session.to_str().unwrap().to_owned();
        }
        mcp.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
        mcp
    }

    async fn send(&self, message: Value) -> Response {
        let mut request = self
            .host
            .web
            .post(self.host.at("/mcp"))
            .bearer_auth(&self.token)
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-06-18");
        if !self.session.is_empty() {
            request = request.header("mcp-session-id", &self.session);
        }
        request.json(&message).send().await.unwrap()
    }

    /// The tool's answer, and whether it's an error.
    async fn call(&self, tool: &str, arguments: Value) -> (bool, String) {
        let params = json!({ "name": tool, "arguments": arguments });
        let answer = self.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": params })).await;
        let text = answer.text().await.unwrap();
        let line = text.lines().filter_map(|l| l.strip_prefix("data:")).find(|l| l.contains("\"id\":2"));
        let answer: Value = serde_json::from_str(line.unwrap_or(&text)).unwrap_or_else(|_| panic!("{text}"));
        let result = &answer["result"];
        let said = result["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{text}"));
        (result["isError"] == true, said.to_owned())
    }

    async fn ok(&self, tool: &str, arguments: Value) -> Value {
        let (failed, said) = self.call(tool, arguments).await;
        assert!(!failed, "{said}");
        serde_json::from_str(&said).unwrap()
    }
}

#[tokio::test]
async fn pictures_go_in_through_the_signed_in_mcp_and_anyone_can_see_them() {
    let host = Host::start().await;
    let mcp = Mcp::open(&host, &mut host.person()).await;
    for (format, kind) in [(Format::Png, "png"), (Format::Jpeg, "jpeg"), (Format::Webp, "webp")] {
        let file = picture(format);
        let to = mcp.ok("create_upload", json!({ "labels": ["Map"] })).await;
        let to = to["upload_to"].as_str().unwrap();
        let sent = host.web.put(to).body(file.clone()).send().await.unwrap();
        assert_eq!(sent.status(), StatusCode::CREATED);
        let asset: Value = sent.json().await.unwrap();
        assert_eq!((&asset["labels"], &asset["width"], &asset["height"]), (&json!(["map"]), &json!(40), &json!(30)));

        let address = Url::parse(asset["url"].as_str().unwrap()).unwrap();
        let extension = format.extension();
        assert_eq!(address.path(), format!("/images/{}.{extension}", asset["id"].as_str().unwrap()));
        let seen = host.web.get(address.clone()).send().await.unwrap();
        assert_eq!(seen.status(), StatusCode::OK);
        let headers = seen.headers().clone();
        assert_eq!(headers[header::CONTENT_TYPE], format!("image/{kind}"));
        assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert_eq!(headers["cross-origin-resource-policy"], "cross-origin");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::CONTENT_LENGTH], asset["bytes"].to_string());
        assert_eq!(seen.bytes().await.unwrap(), file);
        let again = host.web.get(address).header(header::IF_NONE_MATCH, &headers[header::ETAG]).send().await.unwrap();
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED);

        // Once is all an upload address is good for.
        let twice = host.web.put(to).body(file).send().await.unwrap();
        assert_eq!(twice.status(), StatusCode::NOT_FOUND);
    }
    let listed = mcp.ok("list_assets", json!({ "label": "map" })).await;
    let kinds: Vec<_> = listed.as_array().unwrap().iter().map(|a| a["content_type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["image/webp", "image/jpeg", "image/png"]);
}

#[tokio::test]
async fn pictures_go_in_through_the_api_with_what_is_known_about_them() {
    let host = Host::start().await;
    let token = host.person().token("/api", BOTH).await;
    let made = json!({ "generator": "a model", "prompt": "a lighthouse\nat dusk", "seed": 7 });
    let sent = upload(&host, &token, json!({ "labels": ["portrait"], "generated": made }), picture(Format::Png)).await;
    assert_eq!(sent.status(), StatusCode::CREATED);
    let asset: Value = sent.json().await.unwrap();
    assert_eq!(asset["generated"], made);
    let (_, listed) = ask(&host, &token, Method::GET, "/api/assets", Value::Null).await;
    assert_eq!(listed, json!([asset]));

    let nonsense = upload(&host, &token, json!({ "tenant": "someone" }), picture(Format::Png)).await;
    assert_eq!(nonsense.status(), StatusCode::BAD_REQUEST);
    let label = upload(&host, &token, json!({ "labels": ["<b>"] }), picture(Format::Png)).await;
    assert_eq!(label.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn wrong_types_and_oversized_files_are_refused_and_locations_removed() {
    let limits = Limits { bytes: 20_000, pixels: 5_000 };
    let host = Host::start_with(limits, None).await;
    let token = host.person().token("/api", BOTH).await;
    for wrong in [b"GIF89a\x01\0\x01\0\0\0\0;".to_vec(), b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(), vec![]]
    {
        let sent = upload(&host, &token, json!({}), wrong).await;
        assert_eq!(sent.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let sent = upload(&host, &token, json!({}), vec![0; 20_001]).await;
    assert_eq!(sent.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let mut cut = picture(Format::Png);
    cut.truncate(cut.len() / 2);
    assert_eq!(upload(&host, &token, json!({}), cut).await.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let (_, listed) = ask(&host, &token, Method::GET, "/api/assets", Value::Null).await;
    assert_eq!(listed, json!([]));

    let secret = "52.3702N 4.8952E";
    let sent = upload(&host, &token, json!({}), telling_jpeg(secret)).await;
    assert_eq!(sent.status(), StatusCode::CREATED);
    let asset: Value = sent.json().await.unwrap();
    let seen = host.web.get(asset["url"].as_str().unwrap()).send().await.unwrap().bytes().await.unwrap();
    assert!(!seen.windows(secret.len()).any(|w| w == secret.as_bytes()));
    assert_eq!(asset["bytes"], seen.len());
}

#[tokio::test]
async fn too_many_pixels_are_refused() {
    let host = Host::start_with(Limits { bytes: 20_000, pixels: 1_000 }, None).await;
    let token = host.person().token("/api", BOTH).await;
    let sent = upload(&host, &token, json!({}), picture(Format::Webp)).await;
    assert_eq!(sent.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(sent.json::<Value>().await.unwrap()["code"], "too_many_pixels");
}

#[tokio::test]
async fn nobody_can_see_or_change_the_assets_of_somebody_else() {
    let host = Host::start().await;
    let (mut ada, mut bo) = (host.person(), host.person());
    let (adas, bos) = (ada.token("/api", BOTH).await, bo.token("/api", BOTH).await);
    let asset: Value =
        upload(&host, &adas, json!({ "labels": ["map"] }), picture(Format::Png)).await.json().await.unwrap();
    let (id, address) = (asset["id"].as_str().unwrap(), asset["url"].as_str().unwrap());
    let path = format!("/api/assets/{id}");

    let (_, listed) = ask(&host, &bos, Method::GET, "/api/assets", Value::Null).await;
    assert_eq!(listed, json!([]));
    let (status, _) = ask(&host, &bos, Method::PATCH, &path, json!({ "labels": ["mine"] })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = ask(&host, &bos, Method::DELETE, &path, Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let mcp = Mcp::open(&host, &mut bo).await;
    for (tool, more) in [("set_labels", json!({ "labels": ["mine"] })), ("delete_asset", json!({ "confirm": true }))] {
        let mut arguments = more;
        arguments["asset"] = json!(address);
        assert_eq!(mcp.call(tool, arguments).await, (true, "you have no such asset".to_owned()));
    }
    let (_, listed) = ask(&host, &adas, Method::GET, "/api/assets", Value::Null).await;
    assert_eq!(listed, json!([asset]));

    let (status, changed) = ask(&host, &adas, Method::PATCH, &path, json!({ "labels": ["b", "a"] })).await;
    assert_eq!((status, changed["labels"].as_array().unwrap().len()), (StatusCode::OK, 2));
    let (status, _) = ask(&host, &adas, Method::DELETE, &path, Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let gone = host.web.get(address).send().await.unwrap();
    assert_eq!(
        (gone.status(), gone.headers()[header::CACHE_CONTROL].to_str().unwrap()),
        (StatusCode::NOT_FOUND, "no-store")
    );
}

#[tokio::test]
async fn the_mcp_deletes_only_after_a_yes() {
    let host = Host::start().await;
    let mcp = Mcp::open(&host, &mut host.person()).await;
    let to = mcp.ok("create_upload", json!({})).await;
    let sent = host.web.put(to["upload_to"].as_str().unwrap()).body(picture(Format::Png)).send().await.unwrap();
    let asset: Value = sent.json().await.unwrap();
    let address = asset["url"].as_str().unwrap();
    let (failed, said) = mcp.call("delete_asset", json!({ "asset": address })).await;
    assert!(failed && said.contains("nothing was deleted"), "{said}");
    assert_eq!(host.web.get(address).send().await.unwrap().status(), StatusCode::OK);
    mcp.ok("delete_asset", json!({ "asset": address, "confirm": true })).await;
    assert_eq!(host.web.get(address).send().await.unwrap().status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_upload_needs_a_token_for_the_right_place_and_purpose() {
    let host = Host::start().await;
    let none = host.web.post(host.at("/api/assets")).send().await.unwrap();
    assert_eq!(none.status(), StatusCode::UNAUTHORIZED);
    assert!(none.headers()[header::WWW_AUTHENTICATE].to_str().unwrap().contains("resource_metadata"));
    let mut person = host.person();
    let reading = person.token("/api", "assets:read").await;
    assert_eq!(upload(&host, &reading, json!({}), picture(Format::Png)).await.status(), StatusCode::FORBIDDEN);
    let elsewhere = person.token("/mcp", BOTH).await;
    assert_eq!(upload(&host, &elsewhere, json!({}), picture(Format::Png)).await.status(), StatusCode::UNAUTHORIZED);
    let made_up = host.web.put(host.at("/u/made-up")).body(picture(Format::Png)).send().await.unwrap();
    assert_eq!(made_up.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_file_that_expired_in_storage_leaves_the_list() {
    use mbr_blob_core::{BlobKey, BlobStore as _};
    let host = Host::start().await;
    let token = host.person().token("/api", BOTH).await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        let asset: Value = upload(&host, &token, json!({}), picture(Format::Png)).await.json().await.unwrap();
        ids.push(asset["id"].as_str().unwrap().to_owned());
    }
    host.blobs.delete(&BlobKey::new(format!("images/{}.png", ids[2])).unwrap()).await.unwrap();
    let listed = async |query: &str| {
        let (_, listed) = ask(&host, &token, Method::GET, &format!("/api/assets{query}"), Value::Null).await;
        listed.as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(listed("?limit=1").await, [ids[1].clone()]);
    assert_eq!(listed(&format!("?after={}", ids[1])).await, [ids[0].clone()]);
    assert_eq!(listed("").await, [ids[1].clone(), ids[0].clone()]);
}

#[tokio::test]
async fn only_known_addresses_reach_storage() {
    let host = Host::start().await;
    for path in ["/images/x.png", "/images/..%2Fsecret", "/images/", "/images/00000000-0000-4000-8000-000000000000.gif"]
    {
        assert_eq!(host.web.get(host.at(path)).send().await.unwrap().status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn signing_in_stays_in_the_browser_it_began_in() {
    let host = Host::start().await;
    let mut person = host.person();
    let (_, to, _) = person.get("/auth/login?return_to=/connections").await;
    let state = value(&Url::parse(&to).unwrap(), "state");
    let (status, _, _) = host.person().get(&format!("/auth/callback?code=x&state={state}")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for elsewhere in ["return_to=//example.com", "return_to=https://example.com", "other=1"] {
        assert_eq!(person.get(&format!("/auth/login?{elsewhere}")).await.0, StatusCode::FORBIDDEN);
    }
    assert_eq!(person.get("/auth/me").await.0, StatusCode::NOT_FOUND);
    assert_eq!(person.sign_in("/auth/login?return_to=/connections").await, "/connections");
}

#[tokio::test]
async fn a_program_can_be_disconnected_by_its_owner_only() {
    let host = Host::start().await;
    let (mut ada, mut bo) = (host.person(), host.person());
    let token = ada.token("/api", BOTH).await;
    let (_, _, page) = ada.get("/connections").await;
    assert!(page.contains("test program"), "{page}");
    let path = page.split_once("action=\"").unwrap().1.split_once('"').unwrap().0.to_owned();

    bo.token("/api", BOTH).await;
    let (_, _, bos) = bo.get("/connections").await;
    let (status, ..) = bo.post(&path, &[("csrf", &field(&bos, "csrf"))]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, ..) = ada.post(&path, &[("csrf", "made up")]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(ask(&host, &token, Method::GET, "/api/assets", Value::Null).await.0, StatusCode::OK);

    let (status, ..) = ada.post(&path, &[("csrf", &field(&page, "csrf"))]).await;
    assert!(status.is_redirection());
    assert_eq!(ask(&host, &token, Method::GET, "/api/assets", Value::Null).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn whoever_knocks_too_often_has_to_wait() {
    let host = Host::start_with(Limits::default(), Some(header::HeaderName::from_static("x-caller"))).await;
    let knock =
        async |who: &str| host.web.put(host.at("/u/made-up")).header("x-caller", who).send().await.unwrap().status();
    let mut last = StatusCode::OK;
    for _ in 0..100 {
        last = knock("a").await;
        if last == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(knock("b").await, StatusCode::NOT_FOUND);
}
