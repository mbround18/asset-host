use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

/// What the uploader says about a file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct About {
    /// Words to find it by, such as `portrait` or `map`.
    pub labels: Vec<String>,
    /// How it was made, if a model made it. Only the owner sees this.
    pub generated: Option<Generated>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Generated {
    pub generator: String,
    pub prompt: String,
    pub seed: Option<u64>,
}

/// An asset as its owner sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub id: Uuid,
    pub url: Url,
    pub content_type: String,
    pub bytes: i64,
    pub width: i32,
    pub height: i32,
    pub labels: Vec<String>,
    pub generated: Option<Generated>,
    pub created_at: DateTime<Utc>,
}
