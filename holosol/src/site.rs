//! A site: the 32-byte identity of anything on the screen (an address, a
//! blockhash, a transaction).

use std::{fmt, str::FromStr};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Site(pub [u8; 32]);

impl Site {
    /// The site of an arbitrary byte string.
    pub fn of(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }
}

impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&bs58::encode(self.0).into_string())
    }
}

impl fmt::Debug for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FromStr for Site {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = bs58::decode(s)
            .into_vec()
            .map_err(|err| format!("not base58: {err}"))?;
        let bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|bytes: Vec<u8>| format!("{} bytes, expected 32", bytes.len()))?;
        Ok(Self(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base58_round_trip() {
        let system: Site = "11111111111111111111111111111111".parse().unwrap();
        assert_eq!(system, Site::default());
        let vote = "Vote111111111111111111111111111111111111111";
        assert_eq!(vote.parse::<Site>().unwrap().to_string(), vote);
        assert!("abc".parse::<Site>().is_err());
        assert!("0OIl".parse::<Site>().is_err());
    }
}
