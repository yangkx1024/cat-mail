use std::fmt;
use std::str::FromStr;

/// The place of a MIME part in its message, as IMAP numbers it (RFC 3501 §6.4.5): `2` is the
/// second part of the message, `1.2` the second part of its first part. A message that isn't
/// multipart has one part, `1`.
///
/// The default is the message itself, which has no number. The text form ([`as_str`], and
/// what [`FromStr`] reads) is what goes between the brackets of `BODY[…]`, and what the
/// database keeps.
///
/// [`as_str`]: Self::as_str
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PartPath(String);

impl PartPath {
    /// The one part of a message that isn't multipart: `1`.
    pub fn single() -> Self {
        Self("1".to_owned())
    }

    /// The parts directly inside this one, in their order: `1.1`, `1.2` and so on for `1`.
    /// Never ends; the caller pairs it with the parts there are.
    pub fn children(&self) -> impl Iterator<Item = Self> + '_ {
        (1u32..).map(move |n| match self.0.is_empty() {
            true => Self(n.to_string()),
            false => Self(format!("{}.{n}", self.0)),
        })
    }

    /// Empty for the message itself.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PartPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Lets a part be compared with its text form: `part == "1.2"`.
impl PartialEq<&str> for PartPath {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// Reads `1.2`: numbers from 1 up, written without a sign or leading zeros, so that a part
/// has one text form. The empty string names no part.
impl FromStr for PartPath {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let number = |n: &str| {
            n.bytes().all(|b| b.is_ascii_digit()) && !n.starts_with('0') && n.parse::<u32>().is_ok()
        };
        match s.split('.').all(number) {
            true => Ok(Self(s.to_owned())),
            false => Err(format!("invalid body part `{s}`")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_part_numbers_only() {
        for valid in ["1", "1.2", "10.3.4294967295"] {
            assert_eq!(valid.parse::<PartPath>().unwrap().as_str(), valid);
        }
        for invalid in [
            "",
            "0",
            "1.0",
            "01",
            "1..2",
            "1.",
            ".1",
            "+1",
            "1.TEXT",
            "1] BODY[",
            "4294967296",
        ] {
            assert!(invalid.parse::<PartPath>().is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn numbers_children_from_one() {
        let top: Vec<_> = PartPath::default().children().take(2).collect();
        assert_eq!(top, ["1", "2"]);
        assert_eq!(top[0], PartPath::single());
        let nested: Vec<_> = top[0].children().skip(9).take(1).collect();
        assert_eq!(nested[0].as_str(), "1.10");
    }
}
