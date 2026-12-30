//! Everything that can be done with assets. Whoever asks is always given by a [`Person`], which
//! only comes from a token, and somebody else's asset is the same as one that doesn't exist.

use std::{sync::Arc, time::Duration};

use asset_host_core::{Address, Format, Labels, Limits, Refused, UnusableLabel, check};
use chrono::{DateTime, Utc};
use futures_util::{StreamExt as _, stream};
use mbr_blob_core::{BlobError, BlobKey, BlobStoreDyn, Body, PutOptions};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use sqlx::{PgPool, types::Json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use url::Url;
use uuid::Uuid;

/// Files being received at once. Each is held in memory.
const RECEIVED_AT_ONCE: usize = 8;
/// Pictures being decoded at once. Each takes up to about 4 bytes per allowed pixel.
const CHECKED_AT_ONCE: usize = 1;
const TICKET_LASTS: Duration = Duration::from_secs(600);
const MOST_LISTED: u32 = 50;
/// A picture never changes under its address, but it can be deleted.
pub(crate) const MAY_BE_KEPT: &str = "public, max-age=86400";

/// Who asks, and through which program.
#[derive(Debug, Clone)]
pub struct Person {
    pub tenant: String,
    pub program: String,
}

/// What the uploader says about a file.
#[derive(Debug, Clone, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct About {
    /// Words to find it by, such as `portrait` or `map`.
    pub labels: Vec<String>,
    /// How it was made, if a model made it. Only the owner sees this.
    pub generated: Option<Generated>,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Generated {
    pub generator: String,
    pub prompt: String,
    pub seed: Option<u64>,
}

/// An asset as its owner sees it.
#[derive(Debug, Clone, Serialize)]
pub struct Asset {
    pub id: Uuid,
    pub url: Url,
    pub content_type: &'static str,
    pub bytes: i64,
    pub width: i32,
    pub height: i32,
    pub labels: Vec<String>,
    pub generated: Option<Generated>,
    pub created_at: DateTime<Utc>,
}

/// What can go wrong. Except for `Broken`, the text is meant for whoever asked.
#[derive(Debug, thiserror::Error)]
pub enum Problem {
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error(transparent)]
    Label(#[from] UnusableLabel),
    #[error("{0}")]
    Unusable(&'static str),
    #[error("you have no such asset")]
    NoAsset,
    #[error("this upload address was used already, or it's too old")]
    NoTicket,
    #[error("the upload stopped before it was complete")]
    CutOff,
    #[error("something went wrong on the server")]
    Broken(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl From<sqlx::Error> for Problem {
    fn from(e: sqlx::Error) -> Self {
        Self::Broken(e.into())
    }
}

impl From<BlobError> for Problem {
    fn from(e: BlobError) -> Self {
        Self::Broken(e.into())
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    format: String,
    bytes: i64,
    width: i32,
    height: i32,
    labels: Vec<String>,
    generated: Option<Json<Generated>>,
    created_at: DateTime<Utc>,
}

const COLUMNS: &str = "id, format, bytes, width, height, labels, generated, created_at";

#[derive(Clone)]
pub struct Assets {
    pool: PgPool,
    blobs: Arc<dyn BlobStoreDyn>,
    origin: Url,
    limits: Limits,
    receiving: Arc<Semaphore>,
    checking: Arc<Semaphore>,
}

impl Assets {
    pub fn new(pool: PgPool, blobs: Arc<dyn BlobStoreDyn>, origin: Url, limits: Limits) -> Self {
        Self {
            pool,
            blobs,
            origin,
            limits,
            receiving: Arc::new(Semaphore::new(RECEIVED_AT_ONCE)),
            checking: Arc::new(Semaphore::new(CHECKED_AT_ONCE)),
        }
    }

    pub(crate) const fn limits(&self) -> Limits {
        self.limits
    }

    pub(crate) fn blobs(&self) -> &dyn BlobStoreDyn {
        &*self.blobs
    }

    /// A place to receive a file. Held for as long as the file is in memory.
    pub(crate) async fn place(&self) -> Result<OwnedSemaphorePermit, Problem> {
        self.receiving.clone().acquire_owned().await.map_err(|e| Problem::Broken(e.into()))
    }

    /// Checks a file, stores it and gives it a public address.
    pub async fn save(&self, person: Person, about: About, file: Vec<u8>) -> Result<Asset, Problem> {
        let about = usable(about)?;
        let this = self.clone();
        // On its own, so that a caller who leaves can't stop it between the file and its row.
        tokio::spawn(async move { this.keep(person, about, file).await })
            .await
            .map_err(|e| Problem::Broken(e.into()))?
    }

    async fn keep(&self, person: Person, about: About, file: Vec<u8>) -> Result<Asset, Problem> {
        let turn = self.checking.clone().acquire_owned().await.map_err(|e| Problem::Broken(e.into()))?;
        let limits = self.limits;
        let checked = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            check(&file, limits)
        })
        .await
        .map_err(|e| Problem::Broken(e.into()))??;

        let address = Address::random(checked.format);
        let key = key(address)?;
        let size = checked.bytes.len() as i64;
        let options =
            PutOptions::default().content_type(address.format.content_type()).cache_control(MAY_BE_KEPT).create_only();
        self.blobs.put_dyn(&key, Body::from(checked.bytes), options).await?;

        let row = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO assets (id, tenant, uploaded_by, format, bytes, width, height, labels, generated)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING {COLUMNS}"
        )))
        .bind(address.id)
        .bind(&person.tenant)
        .bind(&person.program)
        .bind(address.format.extension())
        .bind(size)
        .bind(checked.width as i32)
        .bind(checked.height as i32)
        .bind(&about.labels)
        .bind(about.generated.map(Json))
        .fetch_one(&self.pool)
        .await;
        match row {
            Ok(row) => self.asset(row),
            Err(e) => {
                // Nobody knows the address, so the file must not stay.
                if let Err(e) = self.blobs.delete_dyn(&key).await {
                    tracing::warn!(error = %e, key = %key, "a file without an owner stays in storage");
                }
                Err(e.into())
            }
        }
    }

    /// The person's assets, newest first, after `after` if that is given.
    pub async fn list(
        &self,
        person: &Person,
        label: Option<&str>,
        after: Option<Uuid>,
        limit: Option<u32>,
    ) -> Result<Vec<Asset>, Problem> {
        let label = label.map(Labels::one).transpose()?;
        let limit = limit.unwrap_or(20).clamp(1, MOST_LISTED);
        let mut after = after;
        let mut found = Vec::new();
        // Files that have expired are left out, so it may take another look to fill the list.
        loop {
            let wanted = limit as usize - found.len();
            let rows = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(format!(
                "SELECT {COLUMNS} FROM assets
                 WHERE tenant = $1 AND gone_at IS NULL AND ($2::text IS NULL OR labels @> ARRAY[$2])
                   AND ($3::uuid IS NULL OR (created_at, id) <
                        (SELECT created_at, id FROM assets WHERE id = $3 AND tenant = $1))
                 ORDER BY created_at DESC, id DESC LIMIT $4"
            )))
            .bind(&person.tenant)
            .bind(&label)
            .bind(after)
            .bind(wanted as i64)
            .fetch_all(&self.pool)
            .await?;
            let last = rows.len() < wanted;
            after = rows.last().map(|r| r.id).or(after);
            let looked: Vec<_> = stream::iter(rows).map(|row| self.present(row)).buffered(8).collect().await;
            for asset in looked {
                found.extend(asset?);
            }
            if last || found.len() >= limit as usize {
                return Ok(found);
            }
        }
    }

    /// The asset, unless storage no longer has its file.
    async fn present(&self, row: Row) -> Result<Option<Asset>, Problem> {
        let id = row.id;
        let format = format_of(&row)?;
        if self.blobs.head_dyn(&key(Address { id, format })?).await?.is_some() {
            return self.asset(row).map(Some);
        }
        sqlx::query("UPDATE assets SET gone_at = now() WHERE id = $1").bind(id).execute(&self.pool).await?;
        Ok(None)
    }

    pub async fn relabel(&self, person: &Person, id: Uuid, labels: &[String]) -> Result<Asset, Problem> {
        let row = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(format!(
            "UPDATE assets SET labels = $3 WHERE id = $1 AND tenant = $2 AND gone_at IS NULL RETURNING {COLUMNS}"
        )))
        .bind(id)
        .bind(&person.tenant)
        .bind(Labels::new(labels)?.into_vec())
        .fetch_optional(&self.pool)
        .await?;
        self.asset(row.ok_or(Problem::NoAsset)?)
    }

    /// Deletes the file for good.
    pub async fn delete(&self, person: &Person, id: Uuid) -> Result<(), Problem> {
        let row = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM assets WHERE id = $1 AND tenant = $2"
        )))
        .bind(id)
        .bind(&person.tenant)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(Problem::NoAsset)?;
        // The file first: if the row stays behind, the next listing finds that its file is gone.
        self.blobs.delete_dyn(&key(Address { id, format: format_of(&row)? })?).await?;
        sqlx::query("DELETE FROM assets WHERE id = $1 AND tenant = $2")
            .bind(id)
            .bind(&person.tenant)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// An address where one file can be uploaded without signing in, once.
    pub async fn ticket(&self, person: &Person, about: About) -> Result<Url, Problem> {
        let about = usable(about)?;
        let secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        sqlx::query("DELETE FROM tickets WHERE expires_at < now()").execute(&self.pool).await?;
        sqlx::query("INSERT INTO tickets (hash, tenant, uploaded_by, about, expires_at) VALUES ($1, $2, $3, $4, $5)")
            .bind(hash(&secret))
            .bind(&person.tenant)
            .bind(&person.program)
            .bind(Json(about))
            .bind(Utc::now() + TICKET_LASTS)
            .execute(&self.pool)
            .await?;
        self.at(&format!("u/{secret}"))
    }

    /// Uses a ticket up, whatever comes of the upload.
    pub(crate) async fn redeem(&self, secret: &str) -> Result<(Person, About), Problem> {
        let row: Option<(String, String, Json<About>)> = sqlx::query_as(
            "DELETE FROM tickets WHERE hash = $1 AND expires_at > now() RETURNING tenant, uploaded_by, about",
        )
        .bind(hash(secret))
        .fetch_optional(&self.pool)
        .await?;
        let (tenant, program, Json(about)) = row.ok_or(Problem::NoTicket)?;
        Ok((Person { tenant, program }, about))
    }

    /// The id in what a person gives as "this asset": its public address or the bare id.
    pub fn id_in(&self, given: &str) -> Result<Uuid, Problem> {
        let given = given.trim();
        let path = given.strip_prefix(self.origin.as_str()).unwrap_or(given);
        path.parse::<Address>()
            .map(|a| a.id)
            .or_else(|_| Uuid::try_parse(path))
            .map_err(|_| Problem::Unusable("give the public address or the id of an asset"))
    }

    fn asset(&self, row: Row) -> Result<Asset, Problem> {
        let address = Address { id: row.id, format: format_of(&row)? };
        Ok(Asset {
            id: row.id,
            url: self.at(&address.to_string())?,
            content_type: address.format.content_type(),
            bytes: row.bytes,
            width: row.width,
            height: row.height,
            labels: row.labels,
            generated: row.generated.map(|g| g.0),
            created_at: row.created_at,
        })
    }

    fn at(&self, path: &str) -> Result<Url, Problem> {
        self.origin.join(path).map_err(|e| Problem::Broken(e.into()))
    }
}

pub(crate) fn key(address: Address) -> Result<BlobKey, Problem> {
    Ok(BlobKey::new(address.to_string())?)
}

fn format_of(row: &Row) -> Result<Format, Problem> {
    let format = Format::ALL.into_iter().find(|f| f.extension() == row.format);
    format.ok_or_else(|| Problem::Broken(format!("unknown format {:?} in the database", row.format).into()))
}

fn hash(secret: &str) -> Vec<u8> {
    Sha256::digest(secret).to_vec()
}

fn usable(about: About) -> Result<About, Problem> {
    let fits = |text: &str, most: usize| {
        text.chars().count() <= most && !text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    };
    if about.generated.as_ref().is_some_and(|g| !fits(&g.generator, 200) || !fits(&g.prompt, 10_000)) {
        return Err(Problem::Unusable("the generator's name or the prompt is too long or has control characters"));
    }
    Ok(About { labels: Labels::new(&about.labels)?.into_vec(), generated: about.generated })
}
