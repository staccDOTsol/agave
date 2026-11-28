//! Hot-reloaded list of programs whose transactions this leader drops.
//!
//! Same file and same rules as anza-xyz/agave#16377, so one file serves both
//! clients: `AGAVE_BLOCKED_PROGRAM_IDS_FILE` names a KEY=VALUE env file whose
//! `AGAVE_BLOCKED_PROGRAM_IDS` entry lists base58 ids separated by commas or
//! whitespace. A transaction is dropped when any account it references is on
//! the list, whether invoked, passed for CPI, or loaded through a lookup table.
//! If the file can't be read or holds an invalid id, the current list stays.
//!
//! This is an inclusion policy for this node's own blocks. It never makes
//! another leader's block invalid.

use {
    crate::site::Site,
    std::{collections::HashSet, fs, io, path::PathBuf, time::Duration},
};

pub const FILE_ENV_VAR: &str = "AGAVE_BLOCKED_PROGRAM_IDS_FILE";
const IDS_KEY: &str = "AGAVE_BLOCKED_PROGRAM_IDS";
pub const RELOAD_INTERVAL: Duration = Duration::from_secs(5);

pub struct Blocklist {
    path: PathBuf,
    /// Keys that are blocked whatever the file says.
    base: HashSet<Site>,
    blocked: HashSet<Site>,
    /// What the previous reload read, so an unchanged file or error is skipped.
    last_seen: Option<Result<String, io::ErrorKind>>,
}

impl Blocklist {
    pub fn new(path: PathBuf, base: HashSet<Site>) -> Self {
        let mut blocklist = Self {
            path,
            blocked: base.clone(),
            base,
            last_seen: None,
        };
        blocklist.reload();
        blocklist
    }

    /// The list named by `AGAVE_BLOCKED_PROGRAM_IDS_FILE`, if it is set.
    pub fn from_env() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os(FILE_ENV_VAR)?);
        Some(Self::new(path, HashSet::new()))
    }

    pub fn reload(&mut self) {
        let current = fs::read_to_string(&self.path).map_err(|err| err.kind());
        if self.last_seen.as_ref() == Some(&current) {
            return;
        }
        match &current {
            Ok(contents) => match parse_env_file(contents) {
                Ok(ids) => self.blocked = self.base.iter().copied().chain(ids).collect(),
                Err(err) => eprintln!("{err} in {}; keeping the current list", self.path.display()),
            },
            Err(kind) => eprintln!(
                "failed to read {}: {kind}; keeping the current list",
                self.path.display()
            ),
        }
        self.last_seen = Some(current);
    }

    pub fn len(&self) -> usize {
        self.blocked.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocked.is_empty()
    }

    /// The first blocked key a transaction references, if any.
    pub fn blocks<'a>(&self, keys: impl IntoIterator<Item = &'a Site>) -> Option<Site> {
        keys.into_iter()
            .find(|key| self.blocked.contains(key))
            .copied()
    }
}

/// Parses the last `AGAVE_BLOCKED_PROGRAM_IDS=` assignment in `contents`.
/// `#` and `;` comment lines are skipped, an `export ` prefix and quotes around
/// the value are allowed, and a missing assignment means no ids.
fn parse_env_file(contents: &str) -> Result<Vec<Site>, String> {
    let value = contents
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| !line.starts_with(['#', ';']))
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim().trim_start_matches("export ").trim() == IDS_KEY)
        .map(|(_, value)| value.trim().trim_matches(['"', '\'']))
        .unwrap_or_default();
    value
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|id| !id.is_empty())
        .map(|id| {
            id.parse()
                .map_err(|err| format!("invalid {IDS_KEY} entry {id:?}: {err}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(n: u8) -> Site {
        Site([n; 32])
    }

    #[test]
    fn parses_the_env_file() {
        let [a, b, c] = [1, 2, 3].map(site);
        assert_eq!(
            parse_env_file(&format!("{IDS_KEY}= {a},{b}\t{c} ,")).unwrap(),
            vec![a, b, c]
        );
        assert_eq!(
            parse_env_file(&format!(
                "# comment\nOTHER=1\n{IDS_KEY}={a}\n; {IDS_KEY}={c}\n  export {IDS_KEY} = \
                 \"{b}, {c}\"\n"
            ))
            .unwrap(),
            vec![b, c]
        );
        assert_eq!(parse_env_file("OTHER=1\n").unwrap(), vec![]);
        assert_eq!(parse_env_file(&format!("{IDS_KEY}=")).unwrap(), vec![]);
        assert!(parse_env_file(&format!("{IDS_KEY}={a},notapubkey"))
            .unwrap_err()
            .starts_with(&format!("invalid {IDS_KEY} entry \"notapubkey\": ")));
    }

    #[test]
    fn reload_swaps_and_keeps_the_list() {
        let path = std::env::temp_dir().join(format!("holosol-blocklist-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let write = |ids: &[Site]| {
            let ids: Vec<_> = ids.iter().map(Site::to_string).collect();
            fs::write(&path, format!("{IDS_KEY}={}\n", ids.join(","))).unwrap();
        };
        let [base, a, b] = [1, 2, 3].map(site);

        // A missing file leaves the base set alone.
        let mut blocklist = Blocklist::new(path.clone(), HashSet::from([base]));
        assert_eq!(blocklist.blocked, HashSet::from([base]));

        write(&[a]);
        blocklist.reload();
        assert_eq!(blocklist.blocked, HashSet::from([base, a]));
        assert_eq!(blocklist.blocks(&[b, a]), Some(a));
        assert_eq!(blocklist.blocks(&[b]), None);

        write(&[b]);
        blocklist.reload();
        assert_eq!(blocklist.blocked, HashSet::from([base, b]));

        // A bad entry or an unreadable file keeps the current list.
        fs::write(&path, format!("{IDS_KEY}={a},notapubkey\n")).unwrap();
        blocklist.reload();
        assert_eq!(blocklist.blocked, HashSet::from([base, b]));
        fs::remove_file(&path).unwrap();
        blocklist.reload();
        assert_eq!(blocklist.blocked, HashSet::from([base, b]));

        fs::write(&path, format!("{IDS_KEY}=\n")).unwrap();
        blocklist.reload();
        assert_eq!(blocklist.blocked, HashSet::from([base]));
        fs::remove_file(&path).unwrap();
    }
}
