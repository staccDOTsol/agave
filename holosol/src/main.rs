mod validator;
use {
    holosol::{
        e8,
        follow::{follow, Options},
    },
    std::process::ExitCode,
};

const USAGE: &str = "\
holosol validator --archive DIR [--archive-codec e8|e8-lz4] -- ARGS
                                          run the validator with its relational archive
holosol follow [--rpc URL] [--blocks N] [--state DIR]
                                          follow a cluster and optionally save the screen
holosol encode HEX                        bytes -> points of E8 x E8
holosol decode HEX                        points -> bytes, repairing damage
";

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
                state: None,
            };
            let mut rest = args[1..].iter();
            while let Some(flag) = rest.next() {
                let value = rest.next().ok_or(format!("{flag} needs a value"))?;
                match flag.as_str() {
                    "--rpc" => options.rpc = value.clone(),
                    "--state" => options.state = Some(value.into()),
                    "--blocks" => options.blocks = value.parse().map_err(|_| "bad --blocks")?,
                    _ => return Err(format!("unknown flag {flag}")),
                }
            }
            let totals = follow(options)?;
            println!("{totals:#?}");
            Ok(())
        }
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
