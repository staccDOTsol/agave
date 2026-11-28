//! Exercise the actual follower, JSON-RPC transport and checkpoint files together.
use {
    holosol::{
        diamond::{Kind, Relation},
        follow::{follow, Options, Totals},
        screen::relations_term,
        site::Site,
        store::{Loaded, Store},
    },
    serde_json::{json, Value},
    std::{
        fs,
        io::{BufRead, BufReader, Read, Write},
        net::{TcpListener, TcpStream},
        path::{Path, PathBuf},
        thread,
    },
};

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("holosol-follow-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn loaded(&self) -> Loaded {
        Store::open(&self.0).unwrap().load().unwrap().unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type Step = (&'static str, Value, Value);
fn slot() -> Step {
    ("getSlot", json!([{"commitment":"finalized"}]), json!(10))
}
fn next(start: u64, commitment: &str, answer: &[u64]) -> Step {
    (
        "getBlocksWithLimit",
        json!([start,1,{"commitment":commitment}]),
        json!(answer),
    )
}
fn site(byte: u8) -> Site {
    Site([byte; 32])
}
fn block(slot: u64, hash: u8, parent: u64, previous: u8, commitment: &str, details: &str) -> Step {
    let mut answer = json!({"parentSlot":parent, "blockhash":site(hash).to_string(),
        "previousBlockhash":site(previous).to_string()});
    if details == "full" {
        answer["transactions"] = json!([]);
    }
    (
        "getBlock",
        json!([slot,{"commitment":commitment,"transactionDetails":details,
        "encoding":"base64","maxSupportedTransactionVersion":1,"rewards":false}]),
        answer,
    )
}

// Each step checks both the method and commitment as received on the wire.
// Closing an empty connection ends the server even when follow returns early.
fn run(dir: &Path, blocks: u64, steps: Vec<Step>) -> Result<Totals, String> {
    run_with_registry(dir, blocks, steps, None)
}

fn run_with_registry(
    dir: &Path,
    blocks: u64,
    steps: Vec<Step>,
    registry: Option<Site>,
) -> Result<Totals, String> {
    with_rpc(steps, |rpc| {
        follow(Options {
            rpc,
            blocks,
            lamports_per_signature: 5_000,
            state: Some(dir.to_owned()),
            blocklist: None,
            ratchet: Default::default(),
            programs: Default::default(),
            registry,
        })
    })
}

fn with_rpc<T>(steps: Vec<Step>, action: impl FnOnce(String) -> T) -> T {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    thread::scope(|scope| {
        let server = scope.spawn(move || {
            let mut steps = steps.into_iter();
            let mut mismatches = Vec::new();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let mut size = 0;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" { break; }
                    if let Some((key, value)) = line.split_once(':') {
                        if key.eq_ignore_ascii_case("Content-Length") {
                            size = value.trim().parse::<usize>().unwrap();
                        }
                    }
                }
                let mut bytes = vec![0; size];
                reader.read_exact(&mut bytes).unwrap();
                let request: Value = serde_json::from_slice(&bytes).unwrap();
                let reply = match steps.next() {
                    Some((method, params, result)) if request["method"] == method && request["params"] == params => {
                       if let Some(error) = result.get("rpc_error") {
                           json!({"jsonrpc":"2.0","id":1,"error":error})
                       } else {
                           json!({"jsonrpc":"2.0","id":1,"result":result})
                       }
                    },
                    expected => {
                        mismatches.push(format!("expected {expected:?}, received {request}"));
                        json!({"jsonrpc":"2.0","id":1,"error":{"code":-32602, "message":"unexpected request"}})
                    }
                }.to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            }
            assert!(mismatches.is_empty(), "{mismatches:?}");
            assert!(steps.next().is_none(), "unrequested RPC response");
        });
        let result = action(format!("http://{address}"));
        drop(TcpStream::connect(address).unwrap());
        server.join().unwrap();
        result
    })
}

#[test]
fn resumes_confirmed_fork_then_commits_only_the_finalized_blockhash() {
    let dir = Temp::new("fork");
    let observed = run(
        &dir.0,
        2,
        vec![
            slot(),
            block(10, 10, 9, 9, "finalized", "none"),
            next(11, "finalized", &[]),
            next(11, "confirmed", &[12]),
            block(12, 112, 10, 10, "confirmed", "full"),
            next(11, "finalized", &[]),
            next(13, "confirmed", &[13]),
            block(13, 113, 12, 112, "confirmed", "full"),
        ],
    )
    .unwrap();
    assert_eq!((observed.blocks, observed.precipitated_blocks), (2, 0));
    let checkpoint = dir.loaded();
    assert_eq!(
        (
            checkpoint.diamond.root(),
            checkpoint.diamond.pending_blocks()
        ),
        (10, 2)
    );

    let resumed = run(
        &dir.0,
        1,
        vec![
            block(10, 10, 9, 9, "finalized", "none"),
            next(11, "finalized", &[12]),
            block(12, 12, 10, 10, "finalized", "none"),
            block(12, 12, 10, 10, "finalized", "full"),
        ],
    )
    .unwrap();
    assert_eq!(
        (resumed.precipitated_blocks, resumed.evicted_blocks),
        (1, 2)
    );
    let checkpoint = dir.loaded();
    assert_eq!(
        (
            checkpoint.origin,
            checkpoint.diamond.root(),
            checkpoint.diamond.pending_blocks()
        ),
        (10, 12, 0)
    );
    assert_eq!(checkpoint.root_hash, Some(site(12)));
    assert_eq!(
        checkpoint.diamond.screen().nonlocal,
        relations_term(&[Relation {
            kind: Kind::Parent,
            from: site(12),
            to: site(10),
            weight: 12,
        }])
    );
}

#[test]
fn confirms_cached_bytes_once_and_stops_before_a_partial_or_unlinked_checkpoint() {
    let dir = Temp::new("resume");
    run(
        &dir.0,
        1,
        vec![
            slot(),
            block(10, 10, 9, 9, "finalized", "none"),
            next(11, "finalized", &[]),
            next(11, "confirmed", &[11]),
            block(11, 11, 10, 10, "confirmed", "full"),
        ],
    )
    .unwrap();
    let totals = run(
        &dir.0,
        1,
        vec![
            block(10, 10, 9, 9, "finalized", "none"),
            next(11, "finalized", &[11]),
            block(11, 11, 10, 10, "finalized", "none"),
            next(12, "finalized", &[14]),
            block(14, 14, 11, 11, "finalized", "full"),
        ],
    )
    .unwrap();
    assert_eq!(
        (totals.blocks, totals.precipitated_blocks, totals.relations),
        (1, 2, 1)
    );
    let before = dir.loaded();
    assert!(
        run(&dir.0, 1, vec![block(14, 114, 11, 11, "finalized", "none")])
            .unwrap_err()
            .contains("differs")
    );
    assert!(run(
        &dir.0,
        1,
        vec![
            block(14, 14, 11, 11, "finalized", "none"),
            next(15, "finalized", &[16]),
            block(16, 16, 14, 114, "finalized", "full")
        ]
    )
    .unwrap_err()
    .contains("does not extend"));
    let mut bad = block(16, 16, 14, 14, "finalized", "full");
    bad.2["transactions"] = json!([{"transaction":["!", "base64"]}]);
    assert!(run(
        &dir.0,
        1,
        vec![
            block(14, 14, 11, 11, "finalized", "none"),
            next(15, "finalized", &[16]),
            bad
        ]
    )
    .unwrap_err()
    .contains("transaction 0"));
    let after = dir.loaded();
    assert_eq!(after.diamond.screen(), before.diamond.screen());
    assert_eq!(after.diamond.root(), 14);
}

#[test]
fn follower_releases_state_directory_lock_on_exit() {
    let dir = Temp::new("lock");
    let first = Store::open_writer(&dir.0).unwrap();
    assert!(Store::open_writer(&dir.0).is_err());
    drop(first);
    assert!(Store::open_writer(&dir.0).is_ok());
}

fn registry_pda(registry: Site, target: Site, serial: Option<u64>) -> String {
    use {
        holosol_registry_interface::{interval_seeds, HEAD_SEED},
        solana_address::Address,
    };
    let generation = serial.unwrap_or_default().to_le_bytes();
    let head = [HEAD_SEED, target.0.as_slice()];
    let interval = interval_seeds(&target.0, &generation);
    let (address, _) = Address::find_program_address(
        if serial.is_some() { &interval } else { &head },
        &Address::from(registry.0),
    );
    Site(address.to_bytes()).to_string()
}

fn registry_account(owner: Site, data: &[u8]) -> Value {
    use base64::Engine;
    json!({"owner":owner.to_string(), "executable":false, "data":[base64::engine::general_purpose::STANDARD.encode(data),"base64"]})
}

fn head_account(registry: Site, target: Site, serial: u64) -> Value {
    let mut data = b"HOLHED01".to_vec();
    data.extend(target.0);
    data.extend(serial.to_le_bytes());
    data.extend(0u64.to_le_bytes());
    registry_account(registry, &data)
}

fn period_account(
    registry: Site,
    target: Site,
    serial: u64,
    start: u64,
    exit: u64,
    dest: Site,
) -> Value {
    let record = holosol_registry_interface::Interval {
        target: target.0,
        serial,
        start,
        exit,
        destination: dest.0,
        withdrawer: [40; 32],
        min_lockup_epoch: 1,
    };
    registry_account(registry, &record.encode())
}

fn deployed(registry: Site, minimum: u64, slot: u64) -> Step {
    (
        "getAccountInfo",
        json!([registry.to_string(),{"commitment":"finalized","encoding":"base64","minContextSlot":minimum,"dataSlice":{"offset":0,"length":0}}]),
        json!({"context":{"slot":slot},"value":{"executable":true}}),
    )
}

fn read_step(keys: Vec<String>, minimum: u64, slot: u64, mut values: Vec<Value>) -> Step {
    let config = json!({"commitment":"finalized","encoding":"base64","minContextSlot":minimum});
    if keys.len() == 1 {
        (
            "getAccountInfo",
            json!([keys[0], config]),
            json!({"context":{"slot":slot},"value":values.remove(0)}),
        )
    } else {
        (
            "getMultipleAccounts",
            json!([keys, config]),
            json!({"context":{"slot":slot},"value":values}),
        )
    }
}

#[test]
fn restricted_rpc_preserves_history_and_prefunded_unregistered_heads() {
    use {
        holosol::policy::registry_rpc::RegistryHistory, holosol_registry_interface::WINDOW_SLOTS,
    };
    let (registry, a, missing, prefunded) = (site(20), site(21), site(22), site(23));
    let end = WINDOW_SLOTS * 2;
    let reenroll = end + WINDOW_SLOTS + 1;
    let now = reenroll + 3;
    let targets = [a, missing, prefunded];
    let heads = targets.map(|program| registry_pda(registry, program, None));
    let first = registry_pda(registry, a, Some(0));
    let second = registry_pda(registry, a, Some(1));
    let mut unsupported = read_step(heads.to_vec(), 12, now, vec![]);
    unsupported.2 = json!({"rpc_error":{"code":-32601,"message":"method unavailable"}});
    with_rpc(
        vec![
            deployed(registry, 9, 12),
            unsupported,
            read_step(
                vec![heads[0].clone()],
                12,
                now,
                vec![head_account(registry, a, 1)],
            ),
            read_step(vec![heads[1].clone()], 12, now + 2, vec![Value::Null]),
            read_step(
                vec![heads[2].clone()],
                12,
                now + 3,
                vec![registry_account(Site::default(), &[])],
            ),
            read_step(
                vec![first],
                now,
                now + 4,
                vec![period_account(registry, a, 0, 10, end, site(31))],
            ),
            read_step(
                vec![second],
                now,
                now + 5,
                vec![period_account(registry, a, 1, reenroll, 0, site(32))],
            ),
        ],
        |rpc| {
            let history = RegistryHistory::fetch_for(&rpc, registry, 9, &targets.into()).unwrap();
            assert_eq!(history.through(), now);
            for (slot, want) in [
                (9, None),
                (10, Some(site(31))),
                (end - 1, Some(site(31))),
                (end, None),
                (reenroll - 1, None),
                (reenroll, Some(site(32))),
            ] {
                let registry = history.at_slot(slot).unwrap();
                assert_eq!(registry.destination(&a), want);
                assert_eq!(registry.destination(&missing), None);
                assert_eq!(registry.destination(&prefunded), None);
            }
            assert!(!history.covers(now + 1, &targets.into()));
            assert!(!history.covers(10, &[site(77)].into()));
        },
    );
}

#[test]
fn splits_large_blocks_at_the_rpc_account_limit() {
    use holosol::policy::registry_rpc::RegistryHistory;
    let registry = site(140);
    let programs: Vec<_> = (1..=101).map(site).collect();
    let keys: Vec<_> = programs
        .iter()
        .map(|target| registry_pda(registry, *target, None))
        .collect();
    let steps = vec![
        deployed(registry, 10, 11),
        read_step(keys[..100].to_vec(), 11, 18, vec![Value::Null; 100]),
        read_step(keys[100..].to_vec(), 11, 16, vec![Value::Null]),
    ];
    with_rpc(steps, |rpc| {
        let programs = programs.into_iter().collect();
        let history = RegistryHistory::fetch_for(&rpc, registry, 10, &programs).unwrap();
        assert!(history.covers(16, &programs));
        assert!(!history.covers(17, &programs));
    });
}

#[test]
fn rejects_missing_or_stale_promised_interval_and_wrong_generation() {
    use holosol::policy::registry_rpc::RegistryHistory;
    let (registry, a) = (site(20), site(21));
    for (slot, value) in [
        (11, Value::Null),
        (10, period_account(registry, a, 0, 10, 0, site(31))),
        (12, period_account(registry, a, 1, 10, 0, site(31))),
    ] {
        let steps = vec![
            deployed(registry, 10, 10),
            read_step(
                vec![registry_pda(registry, a, None)],
                10,
                11,
                vec![head_account(registry, a, 0)],
            ),
            read_step(
                vec![registry_pda(registry, a, Some(0))],
                11,
                slot,
                vec![value],
            ),
        ];
        with_rpc(steps, |rpc| {
            assert!(RegistryHistory::fetch_for(&rpc, registry, 10, &[a].into()).is_err())
        });
    }
}

#[test]
fn signed_repeated_instructions_accrue_to_their_registered_destinations() {
    use {
        base64::Engine,
        ed25519_dalek::{Signer, SigningKey},
    };
    let dir = Temp::new("programs");
    let registry = site(20);
    let (a, b, other) = (site(21), site(22), site(23));
    let (stake_a, stake_b) = (site(31), site(32));
    let targets = [a, b, other];
    let heads = read_step(
        targets
            .map(|target| registry_pda(registry, target, None))
            .to_vec(),
        14,
        14,
        targets
            .map(|target| head_account(registry, target, 0))
            .to_vec(),
    );
    let registrations = read_step(
        targets
            .map(|target| registry_pda(registry, target, Some(0)))
            .to_vec(),
        14,
        14,
        vec![
            period_account(registry, a, 0, 10, 0, stake_a),
            period_account(registry, b, 0, 11, 0, stake_b),
            period_account(registry, other, 0, 12, 0, site(33)),
        ],
    );
    let signer = SigningKey::from_bytes(&[10; 32]);
    let mut message = vec![1, 0, 3, 4];
    message.extend(signer.verifying_key().to_bytes());
    for key in [a, b, other] {
        message.extend(key.0);
    }
    message.extend(site(10).0);
    let instructions = [1, 2, 3, 1, 3, 2, 1, 2, 3, 2, 1];
    message.push(instructions.len() as u8);
    for program in instructions {
        message.extend([program, 0, 0]);
    }
    let mut wire = vec![1];
    wire.extend(signer.sign(&message).to_bytes());
    wire.extend(message);
    let mut answer = block(11, 11, 10, 10, "finalized", "full");
    // Index 9 failed. The final instruction for A is unreachable.
    answer.2["transactions"] = json!([{
        "transaction":[base64::engine::general_purpose::STANDARD.encode(wire),"base64"],
        "meta":{"fee":5000,"err":{"InstructionError":[9, {"Custom":1}]}}
    }]);
    let totals = run_with_registry(
        &dir.0,
        1,
        vec![
            slot(),
            block(10, 10, 9, 9, "finalized", "none"),
            next(11, "finalized", &[11]),
            answer,
            deployed(registry, 11, 14),
            heads,
            registrations,
        ],
        Some(registry),
    )
    .unwrap();
    assert_eq!(
        (totals.transactions, totals.signatures, totals.rated),
        (1, 1, 1)
    );
    // A accrues 45, B accrues 45 + 80, and the unregistered program accrues
    // 45. It has no beneficiary. Its share and rounding both go to the chain.
    assert_eq!((totals.surcharge, totals.chain_lamports), (215, 131));
    assert_eq!(totals.rated_programs, [(a, 1), (b, 2), (other, 1)].into());
    assert_eq!(totals.app_lamports, [(stake_a, 22), (stake_b, 62)].into());
}
