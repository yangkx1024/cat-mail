use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! row_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub i64);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

row_id!(AccountId);
row_id!(IdentityId);
row_id!(
    /// Local identifier for a folder (IMAP mailbox).
    FolderId
);
row_id!(
    /// Local identifier for a server message.
    ///
    /// On a standard IMAP account, this identifies one `(mailbox, UID)` pair: a copy in
    /// another folder gets a separate ID. Moving a message preserves its ID if the server
    /// returns the new UID (`UIDPLUS`); otherwise, the next sync assigns a new ID. On
    /// Gmail, this identifies one `X-GM-MSGID`, which keeps the same ID across folders.
    MessageId
);
row_id!(
    /// Local identifier for an attachment or inline part of a downloaded message.
    AttachmentId
);
row_id!(DraftId);
row_id!(DraftAttachmentId);
row_id!(OutboxId);
row_id!(PendingOpId);

/// Lowercase hexadecimal SHA-256 digest of a blob's contents.
///
/// Construction and deserialization both validate the format because the blob store
/// uses this value directly in file paths.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BlobHash(String);

impl BlobHash {
    /// Parses a `BlobHash` from a string with 64 lowercase hexadecimal characters.
    pub fn parse(s: &str) -> Option<Self> {
        let valid = s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        valid.then(|| Self(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BlobHash {
    type Error = String;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::parse(&s).ok_or_else(|| format!("invalid blob hash `{s}`"))
    }
}

impl std::str::FromStr for BlobHash {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| format!("invalid blob hash `{s}`"))
    }
}

impl From<BlobHash> for String {
    fn from(hash: BlobHash) -> Self {
        hash.0
    }
}

impl fmt::Display for BlobHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_hash_parse() {
        let ok = "a".repeat(64);
        assert_eq!(BlobHash::parse(&ok).unwrap().as_str(), ok);
        assert!(BlobHash::parse(&"A".repeat(64)).is_none());
        assert!(BlobHash::parse(&"a".repeat(63)).is_none());
        assert!(BlobHash::parse("../etc/passwd").is_none());
    }

    #[test]
    fn blob_hash_serde_validates() {
        let ok = format!("\"{}\"", "a".repeat(64));
        let hash: BlobHash = serde_json::from_str(&ok).unwrap();
        assert_eq!(serde_json::to_string(&hash).unwrap(), ok);

        for bad in [r#""""#, r#""aa../../victim""#] {
            assert!(serde_json::from_str::<BlobHash>(bad).is_err(), "{bad}");
        }
    }
}
