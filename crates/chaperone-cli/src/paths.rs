//! Where chaperone keeps its files under `HOME`, and the move from where it kept
//! them up to v0.0.3. An old place is still used while the new one is empty.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chaperone_core::{receipt, sha256};

/// A place under `HOME`: the one in use now, and the one before it.
struct Place {
    now: &'static str,
    before: &'static str,
}

const MACOS: bool = cfg!(target_os = "macos");
const CONFIG: Place = Place {
    now: ".config/ac.zeo/chaperone",
    before: if MACOS {
        "Library/Application Support/ac.zeo/chaperone"
    } else {
        ".config/chaperone"
    },
};
const STATE: Place = Place {
    now: if MACOS {
        "Library/Application Support/ac.zeo.chaperone"
    } else {
        ".local/share/ac.zeo/chaperone"
    },
    before: if MACOS {
        "Library/Logs/ac.zeo/chaperone"
    } else {
        ".local/state/chaperone"
    },
};
const LOGS: Place = Place {
    now: if MACOS {
        "Library/Logs/ac.zeo/chaperone"
    } else {
        ".local/state/ac.zeo/chaperone/logs"
    },
    before: STATE.before,
};
const POLICY: &str = "chaperone.yaml";

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| "HOME is not set".into())
}

/// Whether anything is at `path`. Not being able to tell is an error, so that
/// an unreadable new place never sends a caller to the old one.
fn present(path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn create(dir: &Path) -> Result<(), String> {
    receipt::create_dir_durably(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

pub(crate) fn default_policy() -> Result<PathBuf, String> {
    let home = home()?;
    let now = home.join(CONFIG.now).join(POLICY);
    let before = home.join(CONFIG.before).join(POLICY);
    if !present(&now)? && present(&before)? {
        eprintln!(
            "chaperone: {} is deprecated; run `chaperone migrate-paths`",
            before.display()
        );
        return Ok(before);
    }
    Ok(now)
}

pub(crate) fn logs_dir() -> Result<PathBuf, String> {
    let dir = home()?.join(LOGS.now);
    create(&dir)?;
    Ok(dir)
}

fn caps_name(policy: &Path) -> Result<String, String> {
    let policy = policy
        .canonicalize()
        .map_err(|e| format!("{}: {e}", policy.display()))?;
    Ok(format!(
        "caps-{}",
        sha256::hex(policy.as_os_str().as_encoded_bytes())
    ))
}

/// Where the caps of one policy are counted across processes. Counts that are
/// already in the old place stay there until they are migrated, so that they
/// are not started again from nothing.
pub(crate) fn shared_caps(policy: &Path) -> Result<PathBuf, String> {
    let name = caps_name(policy)?;
    let home = home()?;
    let dir = home.join(STATE.now);
    let now = dir.join(&name);
    let before = home.join(STATE.before).join(&name);
    if !present(&now)? && present(&before)? {
        return Ok(before);
    }
    create(&dir)?;
    Ok(now)
}

/// Copies `from` to `to` whole, never over a file that is there. Returns whether
/// it copied.
fn copy_new(from: &Path, to: &Path) -> Result<bool, String> {
    if present(to)? {
        return Ok(false);
    }
    let failed = |e: io::Error| format!("cannot copy {} to {}: {e}", from.display(), to.display());
    if let Some(dir) = to.parent() {
        create(dir)?;
    }
    let bytes = std::fs::read(from).map_err(failed)?;
    let permissions = std::fs::metadata(from).map_err(failed)?.permissions();
    let mut part = to.as_os_str().to_owned();
    part.push(format!(".{}.part", std::process::id()));
    let part = PathBuf::from(part);
    let written = std::fs::File::create_new(&part).and_then(|mut file| {
        file.set_permissions(permissions)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        // Unlike a rename, a link does not replace a file that appeared since.
        std::fs::hard_link(&part, to)
    });
    let _ = std::fs::remove_file(&part);
    written.map_err(failed)?;
    if std::fs::read(to).map_err(failed)? != bytes {
        return Err(format!(
            "{} does not match {}",
            to.display(),
            from.display()
        ));
    }
    println!("copied {} to {}", from.display(), to.display());
    Ok(true)
}

/// The files directly in `dir` whose names `wanted` accepts.
fn files(dir: &Path, wanted: fn(&str) -> bool) -> Result<Vec<String>, String> {
    let failed = |e: io::Error| format!("{}: {e}", dir.display());
    if !present(dir)? {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        if let Some(name) = entry.file_name().to_str() {
            if wanted(name) && entry.file_type().map_err(failed)?.is_file() {
                names.push(name.to_string());
            }
        }
    }
    names.sort();
    Ok(names)
}

fn is_counts(name: &str) -> bool {
    name.strip_prefix("caps-")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_receipts(name: &str) -> bool {
    name.starts_with("receipts-")
}

/// `chaperone migrate-paths`: copies the default policy, the shared counts and
/// the receipts to where they belong now. The old files are left as they are.
pub(crate) fn migrate() -> Result<(), String> {
    let home = home()?;
    let (old_state, state) = (home.join(STATE.before), home.join(STATE.now));
    let before = home.join(CONFIG.before).join(POLICY);
    let now = home.join(CONFIG.now).join(POLICY);
    let move_policy = present(&before)? && !present(&now)?;
    // Refused before anything is copied: a copy would stop following the link.
    if move_policy && before.is_symlink() {
        return Err(format!(
            "{} is a link; link {} to your policy yourself",
            before.display(),
            now.display()
        ));
    }

    let mut copied = 0;
    for name in files(&old_state, is_counts)? {
        copied += usize::from(copy_new(&old_state.join(&name), &state.join(&name))?);
    }
    if move_policy {
        // Counts are named after the policy's path, so they move with it. They
        // are copied first: until the policy is there, nothing looks for them.
        // Any that were in the old place have been copied into this one.
        let counted = state.join(caps_name(&before)?);
        if present(&counted)? {
            let dir = now.parent().ok_or("the policy has no folder")?;
            create(dir)?;
            let target = dir
                .canonicalize()
                .map_err(|e| format!("{}: {e}", dir.display()))?
                .join(POLICY);
            let name = format!(
                "caps-{}",
                sha256::hex(target.as_os_str().as_encoded_bytes())
            );
            copied += usize::from(copy_new(&counted, &state.join(name))?);
        }
        copied += usize::from(copy_new(&before, &now)?);
    }
    let (old_logs, logs) = (home.join(LOGS.before), home.join(LOGS.now));
    if old_logs != logs {
        for name in files(&old_logs, is_receipts)? {
            copied += usize::from(copy_new(&old_logs.join(&name), &logs.join(&name))?);
        }
    }
    if copied == 0 {
        println!("nothing to migrate");
    } else {
        println!("The old files are still there; remove them once you have checked the copies.");
    }
    Ok(())
}
