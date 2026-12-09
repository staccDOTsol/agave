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
    _registry: Option<Site>,
) -> Result<Totals, String> {
    with_rpc(steps, |rpc| {
        follow(Options {
            rpc,
            blocks,
            state: Some(dir.to_owned()),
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

