//! The remote MCP server at `/mcp`. Files never go through it: it hands out an address to upload to.

use asset_host_core::About;
use mbr_auth_server::{GrantIdentity, mcp::mcp_scopes};
use mbr_mcp_http::identity_from_context;
use rmcp::{
    RoleServer, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, ErrorData, ServerCapabilities, ServerConfig},
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::assets::{Assets, Person, Problem};

#[derive(Clone)]
pub(crate) struct Desk {
    router: ToolRouter<Self>,
    /// Not there only while the list of tools is read at the start.
    assets: Option<Assets>,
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

fn answer(outcome: Result<impl Serialize, Problem>) -> Answer {
    let outcome = outcome.and_then(|value| serde_json::to_string(&value).map_err(|e| Problem::Broken(e.into())));
    Ok(match outcome {
        Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
        Err(problem) => {
            if let Problem::Broken(e) = &problem {
                tracing::error!(error = %e, "a tool failed");
            }
            CallToolResult::error(vec![ContentBlock::text(problem.to_string())])
        }
    })
}

#[tool_router]
impl Desk {
    pub(crate) fn new(assets: Assets) -> Self {
        Self { router: Self::tool_router(), assets: Some(assets) }
    }

    fn asked(&self, ctx: &RequestContext<RoleServer>) -> Result<(&Assets, Person), ErrorData> {
        let who = identity_from_context::<GrantIdentity>(ctx);
        match (&self.assets, who) {
            (Some(assets), Some(who)) => Ok((assets, Person::from(&who))),
            _ => Err(ErrorData::invalid_request("sign in first", None)),
        }
    }

    #[tool(
        description = "Get an address to upload one png, jpeg or webp picture to. Send the file with an HTTP PUT, for \
                       example `curl -T picture.png ADDRESS`. The answer has the public address, which anyone can \
                       open without signing in. The upload address works once, for 10 minutes.",
        meta = mcp_scopes(["assets:write"])
    )]
    async fn create_upload(&self, Parameters(about): Parameters<About>, ctx: RequestContext<RoleServer>) -> Answer {
        let (assets, person) = self.asked(&ctx)?;
        let limits = assets.limits();
        answer(assets.ticket(&person, about).await.map(|to| {
            json!({ "upload_to": to, "method": "PUT", "minutes_left": 10,
                    "most_bytes": limits.bytes, "most_pixels": limits.pixels })
        }))
    }

    #[tool(description = "List your own assets, newest first.", meta = mcp_scopes(["assets:read"]))]
    async fn list_assets(&self, Parameters(p): Parameters<Listed>, ctx: RequestContext<RoleServer>) -> Answer {
        let (assets, person) = self.asked(&ctx)?;
        answer(assets.list(&person, p.label.as_deref(), p.after, p.limit).await)
    }

    #[tool(description = "Replace the labels of one of your assets.", meta = mcp_scopes(["assets:write"]))]
    async fn set_labels(&self, Parameters(p): Parameters<Relabelled>, ctx: RequestContext<RoleServer>) -> Answer {
        let (assets, person) = self.asked(&ctx)?;
        answer(match assets.id_in(&p.asset) {
            Ok(id) => assets.relabel(&person, id, &p.labels).await,
            Err(e) => Err(e),
        })
    }

    #[tool(
        description = "Delete one of your assets for good. Every link to it stops working and it can't be brought \
                       back. Ask the person about this very asset first.",
        meta = mcp_scopes(["assets:write"])
    )]
    async fn delete_asset(&self, Parameters(p): Parameters<Deleted>, ctx: RequestContext<RoleServer>) -> Answer {
        let (assets, person) = self.asked(&ctx)?;
        if !p.confirm {
            return answer(Err::<(), _>(Problem::Unusable(
                "nothing was deleted: ask the person whether this asset may go for good, then set confirm to true",
            )));
        }
        answer(match assets.id_in(&p.asset) {
            Ok(id) => assets
                .delete(&person, id)
                .await
                .map(|()| json!({ "deleted": id, "note": "copies in caches can stay visible for up to a day" })),
            Err(e) => Err(e),
        })
    }
}

mbr_auth_server::tool_catalog!(Desk);

#[tool_handler(router = self.router)]
impl ServerHandler for Desk {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}
