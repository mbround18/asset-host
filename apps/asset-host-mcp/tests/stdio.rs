#![allow(clippy::unwrap_used)]

use mbr_mcp_testkit::{StdioClient, assert_tools_advertised};
use serde_json::json;

#[test]
fn the_program_offers_its_tools() {
    let folder = tempfile::tempdir().unwrap();
    let env = [("ASSET_HOST_URL", "http://127.0.0.1:9"), ("ASSET_HOST_FOLDER", folder.path().to_str().unwrap())];
    let companion = StdioClient::spawn(env!("CARGO_BIN_EXE_asset-host-mcp"), folder.path(), &env).unwrap();
    assert_tools_advertised(
        &companion,
        &["sign_in", "upload_image", "generate_image", "upload_draft", "list_assets", "set_labels", "delete_asset"],
    );
    assert_eq!(companion.call("list_assets", json!({})).unwrap().is_error, Some(true));
}
