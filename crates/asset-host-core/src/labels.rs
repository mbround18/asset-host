use std::collections::BTreeSet;

use serde::Serialize;

const MOST: usize = 20;
const LONGEST: usize = 50;

/// What the owner calls an asset, such as `portrait` or `map`. Lowercase, sorted, no doubles.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Labels(BTreeSet<String>);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UnusableLabel {
    #[error("an asset can have at most {MOST} labels")]
    TooMany,
    #[error("a label has 1 to {LONGEST} letters, digits, spaces, '-' or '_'")]
    Unusable,
}

impl Labels {
    pub fn new(labels: impl IntoIterator<Item = impl AsRef<str>>) -> Result<Self, UnusableLabel> {
        let mut kept = BTreeSet::new();
        for label in labels {
            kept.insert(Self::one(label.as_ref())?);
            if kept.len() > MOST {
                return Err(UnusableLabel::TooMany);
            }
        }
        Ok(Self(kept))
    }

    /// One label in the form it's kept in.
    pub fn one(label: &str) -> Result<String, UnusableLabel> {
        let label = label.trim().to_lowercase();
        let usable = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_');
        if label.is_empty() || label.chars().count() > LONGEST || !label.chars().all(usable) {
            return Err(UnusableLabel::Unusable);
        }
        Ok(label)
    }

    pub fn into_vec(self) -> Vec<String> {
        self.0.into_iter().collect()
    }
}
