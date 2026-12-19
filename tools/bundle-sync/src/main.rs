//! bundle-sync — download the latest `StudioBundle.clap` from GitHub Releases
//! and swap it into the system CLAP folder atomically.
//!
//! ```text
//! bundle-sync [--repo bxtrxyxl/studio-bundle] [--asset StudioBundle.clap]
//!             [--dest "C:\Program Files\Common Files\CLAP"] [--tag latest]
//!             [--from <local .clap file>]
//! ```
//!
//! - Download goes through `curl.exe` (ships with Windows 10/11) so the tool
//!   needs no TLS dependency and stays a small static-ish binary.
//! - The file is written to `<dest>\.StudioBundle.clap.tmp-<pid>`, sanity
//!   checked (non-empty, PE `MZ` header, CLAP exports present), then renamed
//!   over the target. If the direct rename fails because the host has the file
//!   open, the old file is moved aside and the new one renamed in, then the old
//!   file is removed.
//! - Default destination: `%CommonProgramFiles%\CLAP` (the only folder FL
//!   Studio scans). If it does not exist or is not writable, falls back to
//!   `%LOCALAPPDATA%\Programs\Common\CLAP`.

use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

struct Args {
    repo: String,
    asset: String,
    tag: String,
    dest: Option<PathBuf>,
    from: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        repo: "bxtrxyxl/studio-bundle".to_string(),
        asset: "StudioBundle.clap".to_string(),
        tag: "latest".to_string(),
        dest: None,
        from: None,
    };
    let mut it = env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("missing value for {flag}"));
        match flag.as_str() {
            "--repo" => args.repo = value()?,
            "--asset" => args.asset = value()?,
            "--tag" => args.tag = value()?,
            "--dest" => args.dest = Some(PathBuf::from(value()?)),
            "--from" => args.from = Some(PathBuf::from(value()?)),
            "-h" | "--help" => {
                println!(
                    "bundle-sync [--repo owner/name] [--asset StudioBundle.clap] [--tag latest]\n\
                     \x20           [--dest <CLAP dir>] [--from <local .clap>]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}

fn default_dest() -> PathBuf {
    let system = env::var_os("CommonProgramFiles")
        .map(PathBuf::from)
        .map(|p| p.join("CLAP"));
    if let Some(dir) = system {
        if dir.is_dir() && can_write(&dir) {
            return dir;
        }
    }
    let local = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    local.join("Programs").join("Common").join("CLAP")
}

fn can_write(dir: &Path) -> bool {
    let probe = dir.join(format!(".bundle-sync-probe-{}", std::process::id()));
    match fs::write(&probe, b"") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn download(url: &str, out: &Path) -> Result<(), String> {
    let status = Command::new("curl.exe")
        .args(["-fL", "--retry", "3", "--connect-timeout", "15", "-o"])
        .arg(out)
        .arg(url)
        .status()
        .map_err(|e| format!("failed to launch curl.exe: {e}"))?;
    if !status.success() {
        return Err(format!("curl failed ({status}) for {url}"));
    }
    Ok(())
}

fn looks_like_clap(path: &Path) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| format!("stat {}: {e}", path.display()))?;
    if meta.len() < 64 * 1024 {
        return Err(format!(
            "downloaded file is suspiciously small ({} bytes)",
            meta.len()
        ));
    }
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut head = [0_u8; 2];
    f.read_exact(&mut head).map_err(|e| e.to_string())?;
    if &head != b"MZ" {
        return Err("downloaded file is not a Windows PE library (missing MZ header)".to_string());
    }
    // The bundle must export the CLAP entry point; check the export name is
    // present somewhere in the binary as a cheap sanity check.
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let has_entry = bytes
        .windows(b"clap_entry".len())
        .any(|w| w == b"clap_entry");
    if !has_entry {
        return Err("downloaded file does not mention clap_entry".to_string());
    }
    Ok(())
}

fn atomic_replace(tmp: &Path, dest: &Path) -> Result<(), String> {
    match fs::rename(tmp, dest) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            // Windows refuses to replace a file that a host has open (or a
            // reader without delete sharing). Move the old file aside first.
            let backup = dest.with_extension("clap.old");
            if dest.exists() {
                let _ = fs::remove_file(&backup);
                fs::rename(dest, &backup)
                    .map_err(|e| format!("cannot move old bundle aside: {e} (first: {first_err})"))?;
            }
            fs::rename(tmp, dest).map_err(|e| {
                // Try to restore the old file so the host is not left empty.
                if backup.exists() {
                    let _ = fs::rename(&backup, dest);
                }
                format!("cannot install new bundle: {e}")
            })?;
            let _ = fs::remove_file(&backup);
            Ok(())
        }
    }
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let dest_dir = args.dest.clone().unwrap_or_else(default_dest);
    fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("cannot create {}: {e}", dest_dir.display()))?;

    let target = dest_dir.join(&args.asset);
    let tmp = dest_dir.join(format!(".{}.tmp-{}", args.asset, std::process::id()));

    let result = (|| -> Result<(), String> {
        match &args.from {
            Some(src) => {
                fs::copy(src, &tmp).map_err(|e| format!("copy {}: {e}", src.display()))?;
            }
            None => {
                let url = format!(
                    "https://github.com/{}/releases/download/{}/{}",
                    args.repo, args.tag, args.asset
                );
                println!("downloading {url}");
                download(&url, &tmp)?;
            }
        }
        looks_like_clap(&tmp)?;
        atomic_replace(&tmp, &target)?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    let len = fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
    println!("installed {} ({len} bytes)", target.display());
    if !dest_dir.to_string_lossy().to_lowercase().contains("common files\\clap") {
        println!(
            "note: FL Studio scans %CommonProgramFiles%\\CLAP; pass --dest to install there \
             (run scripts/setup-clap-dir.ps1 once as administrator to grant write access)."
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bundle-sync: {e}");
            ExitCode::FAILURE
        }
    }
}
