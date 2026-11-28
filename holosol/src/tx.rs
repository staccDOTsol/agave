//! Solana transactions as they travel: legacy, v0 and v1 (SIMD-0385).

use {
    crate::site::Site,
    base64::Engine,
    ed25519_dalek::{Signature, VerifyingKey},
    serde_json::Value,
};

/// The version byte of a v1 transaction.
const V1: u8 = 129;

#[derive(Debug, PartialEq, Eq)]
pub struct Instruction {
    pub program: u8,
    pub accounts: Vec<u8>,
    pub data: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Lookup {
    pub table: Site,
    pub writable: Vec<u8>,
    pub readonly: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Transaction {
    pub signatures: Vec<[u8; 64]>,
    /// The bytes that were signed.
    pub message: Vec<u8>,
    /// `None` for a legacy message.
    pub version: Option<u8>,
    pub required_signatures: u8,
    pub readonly_signed: u8,
    pub readonly_unsigned: u8,
    /// The keys carried in the message itself.
    pub keys: Vec<Site>,
    pub recent_blockhash: Site,
    pub instructions: Vec<Instruction>,
    pub lookups: Vec<Lookup>,
}

/// A signature-verified wire transaction with the fee and lookup results
/// reported by getBlock. These metadata fields are supplied by the RPC node.
pub struct ObservedTransaction {
    pub tx: Transaction,
    pub fee: u64,
    /// Count of outer instructions reached, as evidenced by RPC status.
    pub attempted_instructions: usize,
    pub loaded_writable: Vec<Site>,
    pub loaded_readonly: Vec<Site>,
}

impl ObservedTransaction {
    /// Signature fee under the published mainnet schedule. Both outer message
    /// signatures and signatures declared by precompiles enter the base before
    /// execution, including instructions after an eventual program error.
    pub fn reference_fee_basis(&self) -> Result<u64, String> {
        self.reference_fee_basis_at(5_000)
    }

    pub fn reference_fee_basis_at(&self, lamports_per_signature: u64) -> Result<u64, String> {
        static PRECOMPILES: std::sync::LazyLock<[Site; 3]> = std::sync::LazyLock::new(|| {
            [
                "Ed25519SigVerify111111111111111111111111111",
                "KeccakSecp256k11111111111111111111111111111",
                "Secp256r1SigVerify1111111111111111111111111",
            ]
            .map(|id| id.parse().expect("known precompile"))
        });
        let mut signatures = u64::from(self.tx.required_signatures);
        for ix in &self.tx.instructions {
            if PRECOMPILES.contains(&self.tx.keys[usize::from(ix.program)]) {
                signatures += u64::from(ix.data.first().copied().unwrap_or(0));
            }
        }
        let base = signatures
            .checked_mul(lamports_per_signature)
            .ok_or("signature fee overflow")?;
        if base > self.fee {
            return Err(format!("signature fee {base} exceeds the RPC total {} under the configured signature schedule", self.fee));
        }
        Ok(base)
    }

    pub fn from_rpc(entry: &Value) -> Result<Self, String> {
        let encoded = &entry["transaction"];
        if encoded[1].as_str() != Some("base64") {
            return Err("expected a base64 wire transaction".into());
        }
        let wire = base64::engine::general_purpose::STANDARD
            .decode(encoded[0].as_str().ok_or("missing wire transaction")?)
            .map_err(|err| format!("invalid base64 transaction: {err}"))?;
        let tx =
            Transaction::parse(&wire).map_err(|err| format!("invalid transaction: {err:?}"))?;
        if !tx.verify() {
            return Err("transaction signature verification failed".into());
        }
        let meta = &entry["meta"];
        let fee = meta["fee"].as_u64().ok_or("missing transaction fee")?;
        let attempted_instructions = attempted_instructions(meta, &tx.instructions)?;
        let resolved = &meta["loadedAddresses"];
        let load = |field: &str, count: usize| -> Result<Vec<Site>, String> {
            // Older RPC records may omit loadedAddresses for a static message.
            if resolved.is_null() && count == 0 {
                return Ok(Vec::new());
            }
            let keys = resolved[field]
                .as_array()
                .ok_or_else(|| format!("missing {field} lookup addresses"))?;
            if keys.len() != count {
                return Err(format!(
                    "expected {count} {field} lookup addresses, got {}",
                    keys.len()
                ));
            }
            keys.iter()
                .map(|key| key.as_str().ok_or("address must be base58")?.parse())
                .collect()
        };
        let loaded_writable = load(
            "writable",
            tx.lookups.iter().map(|lookup| lookup.writable.len()).sum(),
        )?;
        let loaded_readonly = load(
            "readonly",
            tx.lookups.iter().map(|lookup| lookup.readonly.len()).sum(),
        )?;
        Ok(Self {
            tx,
            fee,
            loaded_writable,
            loaded_readonly,
            attempted_instructions,
        })
    }
}

/// RPC may omit logs. An indexed failure identifies the attempted instruction.
/// A fee-only or ambiguous transaction-level error supplies no such evidence.
fn attempted_instructions(meta: &Value, instructions: &[Instruction]) -> Result<usize, String> {
    let count = instructions.len();
    let error = meta.get("err").ok_or("missing transaction status")?;
    if error.is_null() || error.as_str() == Some("UnbalancedTransaction") {
        return Ok(count);
    }
    if let Some(failure) = error.get("InstructionError") {
        let fields = failure
            .as_array()
            .filter(|fields| fields.len() == 2)
            .ok_or("invalid instruction error")?;
        let index = fields[0]
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .filter(|i| *i < count)
            .ok_or("invalid failing instruction index")?;
        // The SVM prepares every outer frame before invoking the first one.
        if fields[1].as_str() == Some("MaxAccountsExceeded")
            && instructions[index].accounts.len() > 255
        {
            return Ok(0);
        }
        return Ok(index + 1);
    }
    Ok(0)
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    Truncated,
    /// Only legacy, version 0 and version 1 exist.
    Version(u8),
    Trailing(usize),
    /// Signature count and header disagree, or an index is out of range.
    Malformed,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ParseError> {
        if self.0.len() < n {
            return Err(ParseError::Truncated);
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }

    fn byte(&mut self) -> Result<u8, ParseError> {
        Ok(self.take(1)?[0])
    }

    /// compact-u16: seven bits per byte, low bits first, at most three bytes.
    fn len(&mut self) -> Result<usize, ParseError> {
        let mut value = 0usize;
        for shift in [0, 7, 14] {
            let byte = self.byte()?;
            // Reject redundant continuation groups and lengths above u16.
            if (shift != 0 && byte == 0) || (shift == 14 && byte > 3) {
                return Err(ParseError::Malformed);
            }
            value |= ((byte & 0x7f) as usize) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(ParseError::Malformed)
    }

    fn site(&mut self) -> Result<Site, ParseError> {
        Ok(Site(self.take(32)?.try_into().expect("32 bytes")))
    }

    fn bytes(&mut self) -> Result<Vec<u8>, ParseError> {
        let len = self.len()?;
        Ok(self.take(len)?.to_vec())
    }
}

impl Transaction {
    pub fn parse(wire: &[u8]) -> Result<Self, ParseError> {
        // A v1 transaction leads with its version byte and ends with its
        // signatures. No older transaction can start with this byte: as a
        // signature count it would mean at least 129 signatures.
        if wire.first() == Some(&V1) {
            return Self::parse_v1(wire);
        }
        let mut reader = Reader(wire);
        let signatures = (0..reader.len()?)
            .map(|_| Ok(reader.take(64)?.try_into().expect("64 bytes")))
            .collect::<Result<Vec<[u8; 64]>, _>>()?;
        let message = reader.0.to_vec();

        let versioned = reader.0.first().ok_or(ParseError::Truncated)? & 0x80 != 0;
        if versioned {
            match reader.byte()? & 0x7f {
                0 => {}
                version => return Err(ParseError::Version(version)),
            }
        }
        let [required_signatures, readonly_signed, readonly_unsigned] =
            reader.take(3)?.try_into().expect("3 bytes");
        let keys = (0..reader.len()?)
            .map(|_| reader.site())
            .collect::<Result<Vec<_>, _>>()?;
        let recent_blockhash = reader.site()?;
        let instructions = (0..reader.len()?)
            .map(|_| {
                Ok(Instruction {
                    program: reader.byte()?,
                    accounts: reader.bytes()?,
                    data: reader.bytes()?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let lookups = match versioned {
            true => (0..reader.len()?)
                .map(|_| {
                    Ok(Lookup {
                        table: reader.site()?,
                        writable: reader.bytes()?,
                        readonly: reader.bytes()?,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
            false => Vec::new(),
        };
        if !reader.0.is_empty() {
            return Err(ParseError::Trailing(reader.0.len()));
        }

        let signed = required_signatures as usize;
        let total_keys = keys.len()
            + lookups
                .iter()
                .map(|lookup| lookup.writable.len() + lookup.readonly.len())
                .sum::<usize>();
        if signatures.len() != signed
            || signed == 0
            || signed > keys.len()
            || readonly_signed as usize >= signed
            || readonly_unsigned as usize > keys.len() - signed
            || total_keys > 256
            || lookups
                .iter()
                .any(|lookup| lookup.writable.is_empty() && lookup.readonly.is_empty())
            || instructions.iter().any(|instruction| {
                instruction.program == 0
                    || usize::from(instruction.program) >= keys.len()
                    || instruction
                        .accounts
                        .iter()
                        .any(|index| usize::from(*index) >= total_keys)
            })
        {
            return Err(ParseError::Malformed);
        }
        Ok(Self {
            signatures,
            message,
            version: versioned.then_some(0),
            required_signatures,
            readonly_signed,
            readonly_unsigned,
            keys,
            recent_blockhash,
            instructions,
            lookups,
        })
    }

    fn parse_v1(wire: &[u8]) -> Result<Self, ParseError> {
        let mut reader = Reader(&wire[1..]);
        let [required_signatures, readonly_signed, readonly_unsigned] =
            reader.take(3)?.try_into().expect("3 bytes");
        let config_mask = u32::from_le_bytes(reader.take(4)?.try_into().expect("4 bytes"));
        // The u64 priority fee consumes bits 0 and 1 together. The other
        // fields in SIMD-0385 occupy one u32 each at bits 2 through 4.
        if config_mask & !0b1_1111 != 0 || matches!(config_mask & 3, 1 | 2) {
            return Err(ParseError::Malformed);
        }
        let recent_blockhash = reader.site()?;
        let instruction_count = reader.byte()? as usize;
        let keys = (0..reader.byte()?)
            .map(|_| reader.site())
            .collect::<Result<Vec<_>, _>>()?;
        reader.take(4 * config_mask.count_ones() as usize)?;
        let headers = (0..instruction_count)
            .map(|_| reader.take(4))
            .collect::<Result<Vec<_>, _>>()?;
        let instructions = headers
            .into_iter()
            .map(|header| {
                Ok(Instruction {
                    program: header[0],
                    accounts: reader.take(header[1] as usize)?.to_vec(),
                    data: reader
                        .take(u16::from_le_bytes([header[2], header[3]]) as usize)?
                        .to_vec(),
                })
            })
            .collect::<Result<Vec<_>, ParseError>>()?;
        let message = wire[..wire.len() - reader.0.len()].to_vec();
        let signatures = (0..required_signatures)
            .map(|_| Ok(reader.take(64)?.try_into().expect("64 bytes")))
            .collect::<Result<Vec<[u8; 64]>, ParseError>>()?;
        if !reader.0.is_empty() {
            return Err(ParseError::Trailing(reader.0.len()));
        }

        let signed = required_signatures as usize;
        if signed == 0
            || signed > keys.len()
            || readonly_signed as usize >= signed
            || readonly_unsigned as usize > keys.len() - signed
            || instructions.iter().any(|instruction| {
                instruction.program == 0
                    || instruction.program as usize >= keys.len()
                    || instruction
                        .accounts
                        .iter()
                        .any(|index| *index as usize >= keys.len())
            })
        {
            return Err(ParseError::Malformed);
        }
        Ok(Self {
            signatures,
            message,
            version: Some(1),
            required_signatures,
            readonly_signed,
            readonly_unsigned,
            keys,
            recent_blockhash,
            instructions,
            lookups: Vec::new(),
        })
    }

    /// The transaction's site: its first signature.
    pub fn id(&self) -> Site {
        Site::of(&self.signatures[0])
    }

    pub fn fee_payer(&self) -> Site {
        self.keys[0]
    }

    pub fn signers(&self) -> &[Site] {
        &self.keys[..self.required_signatures as usize]
    }

    /// Whether the message key at `index` may be written.
    pub fn is_writable(&self, index: usize) -> bool {
        let signed = self.required_signatures as usize;
        if index < signed {
            index < signed - self.readonly_signed as usize
        } else {
            index < self.keys.len() - self.readonly_unsigned as usize
        }
    }

    /// Every signature against its key, with no malleable or small-order
    /// shortcuts accepted.
    pub fn verify(&self) -> bool {
        self.signatures
            .iter()
            .zip(self.signers())
            .all(|(signature, key)| {
                VerifyingKey::from_bytes(&key.0).is_ok_and(|key| {
                    key.verify_strict(&self.message, &Signature::from_bytes(signature))
                        .is_ok()
                })
            })
    }

    /// Top-level invoked programs always occupy static message keys.
    pub fn programs<'a>(&'a self, _loaded: &[Site]) -> impl Iterator<Item = Site> + 'a {
        self.instructions
            .iter()
            .filter_map(|ix| self.keys.get(usize::from(ix.program)).copied())
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        ed25519_dalek::{Signer, SigningKey},
    };

    fn compact(len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = len;
        loop {
            let byte = (rest & 0x7f) as u8;
            rest >>= 7;
            if rest == 0 {
                out.push(byte);
                return out;
            }
            out.push(byte | 0x80);
        }
    }

    /// A signed transfer-shaped transaction: payer, one writable, one program.
    fn build(versioned: bool) -> (Vec<u8>, SigningKey) {
        let payer = SigningKey::from_bytes(&[7; 32]);
        let mut message = Vec::new();
        if versioned {
            message.push(0x80);
        }
        message.extend([1, 0, 1]);
        message.extend(compact(3));
        message.extend(payer.verifying_key().to_bytes());
        message.extend([2; 32]);
        message.extend([0; 32]);
        message.extend([9; 32]); // blockhash
        message.extend(compact(1));
        message.push(2); // program index
        message.extend(compact(2));
        message.extend([0, 1]);
        let data: Vec<u8> = (0..200).map(|i| i as u8).collect();
        message.extend(compact(data.len()));
        message.extend(&data);
        if versioned {
            message.extend(compact(1));
            message.extend([5; 32]);
            message.extend(compact(2));
            message.extend([3, 4]);
            message.extend(compact(0));
        }
        let mut wire = compact(1);
        wire.extend(payer.sign(&message).to_bytes());
        wire.extend(&message);
        (wire, payer)
    }

    #[test]
    fn a_rejected_outer_frame_prevents_earlier_dispatch() {
        let instruction = |accounts| Instruction { program: 0, accounts, data: vec![] };
        let error = serde_json::json!({"err":{"InstructionError":[1,"MaxAccountsExceeded"]}});
        let mut instructions = vec![instruction(vec![]), instruction(vec![0; 256])];
        assert_eq!(attempted_instructions(&error, &instructions), Ok(0));
        instructions[1].accounts.clear();
        assert_eq!(attempted_instructions(&error, &instructions), Ok(2));
    }

    #[test]
    fn parses_and_verifies_both_formats() {
        for versioned in [false, true] {
            let (wire, payer) = build(versioned);
            let tx = Transaction::parse(&wire).unwrap();
            assert_eq!(tx.version, versioned.then_some(0));
            assert_eq!(tx.fee_payer().0, payer.verifying_key().to_bytes());
            assert_eq!(tx.keys.len(), 3);
            assert_eq!(tx.instructions[0].data.len(), 200);
            assert_eq!(tx.lookups.len(), usize::from(versioned));
            assert!(tx.is_writable(0) && tx.is_writable(1) && !tx.is_writable(2));
            assert_eq!(tx.programs(&[]).collect::<Vec<_>>(), vec![Site([0; 32])]);
            assert!(tx.verify());

            // One flipped bit anywhere in the message breaks the signature.
            let mut forged = wire.clone();
            *forged.last_mut().unwrap() ^= 1;
            let forged = Transaction::parse(&forged);
            assert!(forged.map_or(true, |tx| !tx.verify()));
        }
    }

    #[test]
    fn rpc_observations_check_signatures_and_resolve_all_write_subjects() {
        let (wire, _) = build(true);
        let key = Site([5; 32]);
        let mut entry = serde_json::json!({
            "transaction": [base64::engine::general_purpose::STANDARD.encode(&wire), "base64"],
            "meta": {"err": null, "fee": 5000, "loadedAddresses": {
                "writable": [key.to_string(), Site([6; 32]).to_string()], "readonly": []
            }}
        });
        let observed = ObservedTransaction::from_rpc(&entry).unwrap();
        assert_eq!(observed.fee, 5000);
        assert_eq!(observed.loaded_writable, [key, Site([6; 32])]);
        entry["meta"]["loadedAddresses"]["writable"] = serde_json::json!([key.to_string()]);
        assert!(ObservedTransaction::from_rpc(&entry).is_err());
        let mut damaged = wire;
        damaged[1] ^= 1;
        entry["transaction"][0] = base64::engine::general_purpose::STANDARD
            .encode(&damaged)
            .into();
        assert!(
            matches!(ObservedTransaction::from_rpc(&entry), Err(err) if err.contains("signature"))
        );
    }

    #[test]
    fn parses_and_verifies_v1() {
        let payer = SigningKey::from_bytes(&[7; 32]);
        let mut message = vec![V1, 1, 0, 1];
        message.extend(0b1100u32.to_le_bytes()); // compute unit and loaded-data limits
        message.extend([9; 32]);
        message.extend([2, 3]); // instructions, addresses
        message.extend(payer.verifying_key().to_bytes());
        message.extend([2; 32]);
        message.extend([0; 32]);
        message.extend([0xaa; 8]); // config values
        message.extend([2, 2, 0x2c, 0x01]); // program 2, two accounts, 300 bytes
        message.extend([2, 0, 0, 0]); // program 2, no accounts, no data
        message.extend([0, 1]);
        message.extend((0..300).map(|i| i as u8));
        let mut wire = message.clone();
        wire.extend(payer.sign(&message).to_bytes());

        let tx = Transaction::parse(&wire).unwrap();
        assert_eq!(tx.version, Some(1));
        assert_eq!(tx.message, message);
        assert_eq!(tx.keys.len(), 3);
        assert_eq!(tx.instructions.len(), 2);
        assert_eq!(tx.instructions[0].accounts, [0, 1]);
        assert_eq!(tx.instructions[0].data.len(), 300);
        assert!(tx.is_writable(1) && !tx.is_writable(2));
        assert!(tx.verify());

        let mut forged = wire.clone();
        forged[50] ^= 1;
        assert!(!Transaction::parse(&forged).unwrap().verify());
        assert_eq!(
            Transaction::parse(&wire[..wire.len() - 1]),
            Err(ParseError::Truncated)
        );
        wire.push(0);
        assert_eq!(Transaction::parse(&wire), Err(ParseError::Trailing(1)));
    }

    #[test]
    fn rejects_malformed_input() {
        let (wire, _) = build(true);
        assert_eq!(
            Transaction::parse(&wire[..wire.len() - 1]),
            Err(ParseError::Truncated)
        );
        let mut trailing = wire.clone();
        trailing.push(0);
        assert_eq!(Transaction::parse(&trailing), Err(ParseError::Trailing(1)));
        let mut version = wire.clone();
        version[65] = 0x82;
        assert_eq!(Transaction::parse(&version), Err(ParseError::Version(2)));
        let mut header = wire;
        header[66] = 2; // two required signatures, one present
        assert_eq!(Transaction::parse(&header), Err(ParseError::Malformed));
        assert_eq!(Transaction::parse(&[]), Err(ParseError::Truncated));
    }
}
