use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// What sort of thing an asset is. Each kind has its own first part in the address, so storage
/// rules can go by kind. A new kind is a new variant here, its formats and its check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
}

impl Kind {
    pub const ALL: [Self; 1] = [Self::Image];

    /// The first part of the address.
    pub const fn folder(self) -> &'static str {
        match self {
            Self::Image => "images",
        }
    }
}

/// A file format that is accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Png,
    Jpeg,
    Webp,
}

impl Format {
    pub const ALL: [Self; 3] = [Self::Png, Self::Jpeg, Self::Webp];

    pub const fn kind(self) -> Kind {
        match self {
            Self::Png | Self::Jpeg | Self::Webp => Kind::Image,
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }

    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    /// The format, going by how the file begins. Names and claimed types are never looked at.
    pub fn of(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            Some(Self::Webp)
        } else {
            None
        }
    }
}

/// Where an asset is, both in the public address and in storage: `images/UUID.png`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Address {
    pub id: Uuid,
    pub format: Format,
}

impl Address {
    /// A new address that can't be guessed.
    pub fn random(format: Format) -> Self {
        Self { id: Uuid::new_v4(), format }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let folder = self.format.kind().folder();
        write!(f, "{folder}/{}.{}", self.id.hyphenated(), self.format.extension())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not the address of an asset")]
pub struct NotAnAddress;

impl FromStr for Address {
    type Err = NotAnAddress;

    /// Takes only the exact form that [`Display`](fmt::Display) writes, so every asset has one address.
    fn from_str(text: &str) -> Result<Self, NotAnAddress> {
        let (_, name) = text.split_once('/').ok_or(NotAnAddress)?;
        let (id, extension) = name.split_once('.').ok_or(NotAnAddress)?;
        let format = Format::ALL.into_iter().find(|f| f.extension() == extension);
        let address = Self { id: Uuid::try_parse(id).map_err(|_| NotAnAddress)?, format: format.ok_or(NotAnAddress)? };
        (address.to_string() == text).then_some(address).ok_or(NotAnAddress)
    }
}
