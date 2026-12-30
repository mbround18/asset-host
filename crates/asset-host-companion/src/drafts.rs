use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use asset_host_core::{About, Format};
use uuid::Uuid;

const OLDEST: Duration = Duration::from_secs(7 * 24 * 3600);
const MOST: usize = 100;
const NAME: usize = 8;

/// Pictures that were made but not uploaded. Each is a picture file, and a json file beside it
/// that says how it was made.
#[derive(Clone)]
pub struct Drafts {
    folder: PathBuf,
}

fn is_name(name: &str) -> bool {
    name.len() == NAME && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Drafts {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    /// Keeps a picture, and says what it's called and where it is. Old drafts make room for it.
    pub fn keep(&self, picture: &[u8], about: &About) -> io::Result<(String, PathBuf)> {
        let end = Format::of(picture).ok_or_else(|| io::Error::other("the generator gave no usable picture"))?;
        crate::private_folder(&self.folder)?;
        let mut name = Uuid::new_v4().simple().to_string();
        name.truncate(NAME);
        let file = self.folder.join(&name).with_extension(end.extension());
        fs::write(&file, picture)?;
        fs::write(self.about(&name), serde_json::to_vec(about)?)?;
        // Failing to tidy up is no reason to lose the picture.
        if let Err(e) = self.sweep() {
            tracing::warn!(error = %e, "old drafts weren't removed");
        }
        Ok((name, file))
    }

    pub fn open(&self, name: &str) -> io::Result<(Vec<u8>, About)> {
        let none = || io::Error::new(io::ErrorKind::NotFound, format!("there's no such draft: {name}"));
        if !is_name(name) {
            return Err(none());
        }
        let about = fs::read(self.about(name)).map_err(|_| none())?;
        let file = self.picture(name).ok_or_else(none)?;
        Ok((fs::read(file)?, serde_json::from_slice(&about)?))
    }

    pub fn remove(&self, name: &str) {
        if is_name(name) {
            for file in self.picture(name).into_iter().chain([self.about(name)]) {
                // What stays goes with the old ones.
                drop(fs::remove_file(file));
            }
        }
    }

    fn about(&self, name: &str) -> PathBuf {
        self.folder.join(name).with_extension("json")
    }

    fn picture(&self, name: &str) -> Option<PathBuf> {
        Format::ALL.iter().map(|f| self.folder.join(name).with_extension(f.extension())).find(|p| p.is_file())
    }

    fn sweep(&self) -> io::Result<()> {
        let mut drafts: HashMap<String, SystemTime> = HashMap::new();
        for file in fs::read_dir(&self.folder)? {
            let file = file?;
            let path = file.path();
            let Some(name) = path.file_stem().and_then(|n| n.to_str()).filter(|n| is_name(n) && ours(&path)) else {
                continue;
            };
            let Ok(changed) = file.metadata().and_then(|m| m.modified()) else {
                continue;
            };
            let newest = drafts.entry(name.to_owned()).or_insert(changed);
            *newest = changed.max(*newest);
        }
        let mut drafts: Vec<_> = drafts.into_iter().collect();
        drafts.sort_by_key(|(_, changed)| std::cmp::Reverse(*changed));
        for (place, (name, changed)) in drafts.iter().enumerate() {
            if place >= MOST || changed.elapsed().is_ok_and(|age| age > OLDEST) {
                self.remove(name);
            }
        }
        Ok(())
    }
}

fn ours(path: &Path) -> bool {
    let end = path.extension().and_then(|e| e.to_str());
    end == Some("json") || Format::ALL.iter().any(|f| end == Some(f.extension()))
}
