//! When replay outpaces root delivery, keep a bank's sorting indexes in the same
//! anonymous spool as its raw callbacks. These bytes are private to this process.
use {
    super::{AccountWrite, Pending, Site, Span, TransactionWrite},
    std::{
        collections::BTreeMap,
        io::{self, Read, Seek, SeekFrom, Write},
    },
};

#[derive(Debug)]
pub(super) struct SpilledIndex {
    start: u64,
    accounts: usize,
    transactions: usize,
    checksum: blake3::Hash,
}

const ACCOUNT_BYTES: usize = 32 + 8 + 32 + 32 + 16;
const TRANSACTION_BYTES: usize = 8 + 32 + 1 + 32 + 16;

fn read_array<const N: usize>(input: &mut &[u8]) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn number(input: &mut &[u8]) -> io::Result<u64> {
    Ok(u64::from_le_bytes(read_array(input)?))
}

fn span(input: &mut &[u8]) -> io::Result<Span> {
    Ok(Span {
        start: number(input)?,
        len: number(input)?,
    })
}

impl Pending {
    pub(super) fn spill_index(&mut self) -> io::Result<()> {
        if self.spilled.is_some() {
            return Ok(());
        }
        let mut bytes = Vec::with_capacity(
            self.accounts.len() * ACCOUNT_BYTES + self.receipts.len() * TRANSACTION_BYTES,
        );
        for (key, entry) in &self.accounts {
            bytes.extend_from_slice(&key.0);
            bytes.extend_from_slice(&entry.version.to_le_bytes());
            bytes.extend_from_slice(&entry.native.0);
            bytes.extend_from_slice(entry.raw.as_bytes());
            bytes.extend_from_slice(&entry.span.start.to_le_bytes());
            bytes.extend_from_slice(&entry.span.len.to_le_bytes());
        }
        for (index, entry) in &self.receipts {
            bytes.extend_from_slice(&(*index as u64).to_le_bytes());
            bytes.extend_from_slice(&entry.receipt.0);
            bytes.push(u8::from(entry.success));
            bytes.extend_from_slice(entry.raw.as_bytes());
            bytes.extend_from_slice(&entry.span.start.to_le_bytes());
            bytes.extend_from_slice(&entry.span.len.to_le_bytes());
        }
        let start = if bytes.is_empty() {
            0
        } else {
            let file = self
                .spool
                .file_for_seeking()
                .ok_or_else(|| io::Error::other("missing bank spool"))?;
            let start = file.seek(SeekFrom::End(0))?;
            file.write_all(&bytes)?;
            start
        };
        self.spilled = Some(SpilledIndex {
            start,
            accounts: self.accounts.len(),
            transactions: self.receipts.len(),
            checksum: blake3::hash(&bytes),
        });
        self.accounts.clear();
        self.receipts.clear();
        Ok(())
    }

    pub(super) fn restore_index(&mut self) -> io::Result<()> {
        let Some(saved) = &self.spilled else {
            return Ok(());
        };
        if saved.accounts == 0 && saved.transactions == 0 {
            self.spilled = None;
            return Ok(());
        }
        let file = self
            .spool
            .file_for_seeking()
            .ok_or_else(|| io::Error::other("missing bank spool"))?;
        let mut bytes =
            vec![0; saved.accounts * ACCOUNT_BYTES + saved.transactions * TRANSACTION_BYTES];
        file.seek(SeekFrom::Start(saved.start))?;
        file.read_exact(&mut bytes)?;
        if blake3::hash(&bytes) != saved.checksum {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bank index checksum mismatch",
            ));
        }
        let mut input = bytes.as_slice();
        let mut accounts = BTreeMap::new();
        for _ in 0..saved.accounts {
            let key = Site(read_array(&mut input)?);
            accounts.insert(
                key,
                AccountWrite {
                    version: number(&mut input)?,
                    native: Site(read_array(&mut input)?),
                    raw: blake3::Hash::from_bytes(read_array(&mut input)?),
                    span: span(&mut input)?,
                },
            );
        }
        let mut receipts = BTreeMap::new();
        for _ in 0..saved.transactions {
            let index = usize::try_from(number(&mut input)?).map_err(io::Error::other)?;
            receipts.insert(
                index,
                TransactionWrite {
                    receipt: Site(read_array(&mut input)?),
                    success: read_array::<1>(&mut input)?[0] != 0,
                    raw: blake3::Hash::from_bytes(read_array(&mut input)?),
                    span: span(&mut input)?,
                },
            );
        }
        // The spilled index is always the last append. Keep all original raw spans.
        file.set_len(saved.start)?;
        self.accounts = accounts;
        self.receipts = receipts;
        self.spilled = None;
        Ok(())
    }
}
