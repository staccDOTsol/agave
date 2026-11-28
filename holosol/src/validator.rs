//! Start the actual Agave fork with its lossless relational archive enabled.
use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::Command,
};

fn binary(env_name: &str, name: &str, checkout: &Path) -> Result<PathBuf, String> {
    let candidate = if let Some(path) = env::var_os(env_name) {
        PathBuf::from(path)
    } else {
        let sibling = env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name(name);
        if sibling.is_file() {
            sibling
        } else {
            checkout.join(name)
        }
    };
    candidate
        .canonicalize()
        .map_err(|e| format!("{}: {e} (override with {env_name})", candidate.display()))
}

pub fn launch(args: &[String]) -> Result<(), String> {
    const USAGE: &str =
        "usage: holosol validator --archive DIR [--archive-codec e8|e8-lz4] -- AGAVE_ARGUMENTS";
    let [archive_flag, archive, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    if archive_flag != "--archive" {
        return Err(USAGE.into());
    }
    let (codec, native_args) = match rest {
        [flag, value, separator, native_args @ ..]
            if flag == "--archive-codec" && separator == "--" =>
        {
            value.parse::<holosol::file::pack::PackCodec>()?;
            (Some(value), native_args)
        }
        [separator, native_args @ ..] if separator == "--" => (None, native_args),
        _ => return Err(USAGE.into()),
    };
    let project = Path::new(env!("CARGO_MANIFEST_DIR"));
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let validator = binary(
        "HOLOSOL_VALIDATOR_BIN",
        "agave-validator",
        &project.join("../target").join(profile),
    )?;
    let lib_name = format!(
        "{}holosol_geyser{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    );
    let plugin = binary(
        "HOLOSOL_GEYSER_LIB",
        &lib_name,
        &project.join("geyser/target/release"),
    )?;
    fs::create_dir_all(archive).map_err(|e| e.to_string())?;
    let directory = Path::new(archive)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let mut config = serde_json::json!({"libpath":plugin,"output_dir":directory});
    if let Some(codec) = codec {
        config["archive_codec"] = codec.as_str().into();
    }
    let config = serde_json::to_vec(&config).map_err(|e| e.to_string())?;
    let path = directory.join(format!("plugin-{}.json", blake3::hash(&config).to_hex()));
    if !path.exists() {
        let mut temp = tempfile::NamedTempFile::new_in(&directory).map_err(|e| e.to_string())?;
        temp.write_all(&config)
            .and_then(|()| temp.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        if let Err(err) = temp.persist_noclobber(&path) {
            if err.error.kind() != ErrorKind::AlreadyExists {
                return Err(err.to_string());
            }
        }
    }
    if fs::read(&path).map_err(|e| e.to_string())? != config {
        return Err(format!(
            "modified Geyser configuration in {}",
            path.display()
        ));
    }
    let mut command = Command::new(validator);
    command
        .args(native_args)
        .arg("--geyser-plugin-config")
        .arg(path);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec().to_string())
    }
    #[cfg(not(unix))]
    {
        let status = command.status().map_err(|err| err.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(status.to_string())
        }
    }
}
