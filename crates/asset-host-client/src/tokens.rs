//! The tokens on this computer. A refresh token works once, and using an old one ends the whole
//! sign-in, so programs that run side by side take turns through a lock on the disk.
// TODO(shared): 2026-12-30-native-sign-in

use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Write as _},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::{Client, Trouble};

/// A token is replaced this long before it ends.
const EARLY: u64 = 60;

#[derive(Serialize, Deserialize)]
pub(crate) struct Tokens {
    client: String,
    access: String,
    ends: u64,
    refresh: String,
}

/// What the token endpoint answers.
#[derive(Deserialize)]
pub(crate) struct Granted {
    access_token: String,
    expires_in: u64,
    refresh_token: String,
}

impl Granted {
    pub(crate) fn to(self, client: String) -> Tokens {
        Tokens { client, access: self.access_token, ends: now() + self.expires_in, refresh: self.refresh_token }
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs()
}

#[derive(Clone)]
pub(crate) struct Kept {
    file: PathBuf,
}

impl Kept {
    pub(crate) fn new(folder: PathBuf, origin: &Url) -> Self {
        let name: String =
            origin.authority().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        Self { file: folder.join(format!("{name}.json")) }
    }

    /// Waits until no other program changes the tokens. The turn ends when the file is dropped.
    async fn turn(&self) -> io::Result<File> {
        let path = self.file.with_extension("lock");
        tokio::task::spawn_blocking(move || {
            private_folder(path.parent().unwrap_or(Path::new(".")))?;
            let lock = OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
            lock.lock()?;
            Ok(lock)
        })
        .await
        .map_err(io::Error::other)?
    }

    fn read(&self) -> io::Result<Option<Tokens>> {
        match fs::read(&self.file) {
            // A file nobody can read any more is like no file: signing in replaces it.
            Ok(text) => Ok(serde_json::from_slice(&text).ok()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The new file takes the place of the old one in one step. Temporary files are private.
    fn write(&self, tokens: &Tokens) -> io::Result<()> {
        let mut new = tempfile::NamedTempFile::new_in(self.file.parent().unwrap_or(Path::new(".")))?;
        new.write_all(&serde_json::to_vec(tokens)?)?;
        new.as_file().sync_all()?;
        new.persist(&self.file)?;
        Ok(())
    }

    pub(crate) async fn keep(&self, tokens: &Tokens) -> io::Result<()> {
        let _turn = self.turn().await?;
        self.write(tokens)
    }
}

fn private_folder(folder: &Path) -> io::Result<()> {
    let mut new = fs::DirBuilder::new();
    new.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut new, 0o700);
    new.create(folder)
}

impl Client {
    /// A token that works now. `refused` is one that the host didn't take.
    pub(crate) async fn token(&self, refused: Option<&str>) -> Result<String, Trouble> {
        let (this, refused) = (self.clone(), refused.map(ToOwned::to_owned));
        // A task of its own goes on when whoever asked gives up: otherwise the host could have
        // replaced the refresh token without the new one being kept.
        tokio::spawn(async move { this.token_in_turn(refused.as_deref()).await })
            .await
            .map_err(|e| Trouble::Keeping(io::Error::other(e)))?
    }

    async fn token_in_turn(&self, refused: Option<&str>) -> Result<String, Trouble> {
        let _turn = self.kept.turn().await?;
        let tokens = self.kept.read()?.ok_or(Trouble::SignInFirst)?;
        if tokens.ends > now() + EARLY && refused != Some(&tokens.access) {
            return Ok(tokens.access);
        }
        let api = self.at("/api")?;
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", &tokens.client),
            ("refresh_token", &tokens.refresh),
            ("resource", api.as_str()),
        ];
        let answer = self.web.post(self.at("/oauth/token")?).form(&form).send().await?;
        let status = answer.status();
        if status == 400 || status == 401 {
            return Err(Trouble::SignInFirst);
        }
        if !status.is_success() {
            return Err(Trouble::Unreachable(format!("it answered with status {status}")));
        }
        let new = answer.json::<Granted>().await?.to(tokens.client);
        self.kept.write(&new)?;
        Ok(new.access)
    }
}
