mod validator;
use {
    holosol::{
        e8,
        follow::{follow, Options},
        policy::{blocklist::Blocklist, programs::RegisteredPrograms, ratchet},
    },
    std::process::ExitCode,
};

const USAGE: &str = "\
holosol validator --archive DIR [--archive-codec e8|e8-lz4] -- ARGS
                                          run the validator with its relational archive
holosol follow [--rpc URL] [--blocks N] [--state DIR] [--lamports-per-signature N] [--programs FILE | --registry PROGRAM_ID]
                                          follow a cluster and optionally save the screen
holosol feature-status [--rpc URL]        read the finalized Holosol feature account
holosol fit ...                           fit the ratchet to a replay (holosol fit help)
holosol encode HEX                        bytes -> points of E8 x E8
holosol decode HEX                        points -> bytes, repairing damage

follow reads AGAVE_BLOCKED_PROGRAM_IDS_FILE, the same file as anza-xyz/agave#16377.";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Result<Vec<u8>, String> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return Err("hex needs an even number of digits".into());
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(|err| err.to_string()))
        .collect()
}

fn run(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            Ok(())
        }
        Some("validator") => validator::launch(&args[1..]),
        Some("follow") => {
            let mut options = Options {
                rpc: "https://api.mainnet-beta.solana.com".into(),
                blocks: 5,
                lamports_per_signature: 5_000,
                state: None,
                registry: None,
                programs: RegisteredPrograms::default(),
                blocklist: Blocklist::from_env(),
                ratchet: ratchet::Config::default(),
            };
            let mut programs_file = None;
            let mut rest = args[1..].iter();
            while let Some(flag) = rest.next() {
                let value = rest.next().ok_or(format!("{flag} needs a value"))?;
                match flag.as_str() {
                    "--rpc" => options.rpc = value.clone(),
                    "--programs" => programs_file = Some(value),
                    "--registry" => options.registry = Some(value.parse()?),
                    "--state" => options.state = Some(value.into()),
                    "--lamports-per-signature" => {
                        options.lamports_per_signature =
                            value.parse().map_err(|_| "bad --lamports-per-signature")?
                    }
                    "--blocks" => options.blocks = value.parse().map_err(|_| "bad --blocks")?,
                    _ => return Err(format!("unknown flag {flag}")),
                }
            }
            if let Some(path) = programs_file {
                if options.registry.is_some() {
                    return Err("choose either --registry or --programs".into());
                }
                options.programs = RegisteredPrograms::load(path.as_ref())?;
            }
            if let Some(blocklist) = &options.blocklist {
                println!("blocklist: {} programs", blocklist.len());
            }
            let mut totals = follow(options)?;
            let mut programs: Vec<_> = totals.rated_programs.drain().collect();
            programs.sort_unstable_by_key(|(program, count)| (std::cmp::Reverse(*count), *program));
            println!("{totals:#?}");
            for (program, count) in programs.iter().take(8) {
                println!("rated {count:>6}  instructions for {program}");
            }
            Ok(())
        }
        Some("feature-status") => {
            let rpc = match &args[1..] {
                [] => "https://api.mainnet-beta.solana.com",
                [flag, url] if flag == "--rpc" => url,
                _ => return Err(USAGE.into()),
            };
            let gate = holosol::activation::GATE.parse()?;
            let (slot, status) = holosol::activation::query(rpc, gate)?;
            println!("feature {gate}, finalized slot {slot}, {status:?}");
            Ok(())
        }
        Some("fit") => holosol::fit::run(&args[1..]),
        Some("encode") => {
            let bytes = unhex(args.get(1).ok_or(USAGE)?)?;
            println!("{}", hex(&e8::encode(&bytes)));
            Ok(())
        }
        Some("decode") => {
            let points = unhex(args.get(1).ok_or(USAGE)?)?;
            let (bytes, repairs) = e8::decode(&points).map_err(|err| err.to_string())?;
            println!("{}", hex(&bytes));
            eprintln!(
                "{} corrected, {} rebuilt",
                repairs.corrected, repairs.rebuilt
            );
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
