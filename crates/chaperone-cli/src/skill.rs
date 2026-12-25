//! `wrap-skill`: a command beside a skill that runs each of its scripts through
//! `chaperone run`. The skill itself is only read. This routes calls to the
//! gate; it does not stop anyone running a script directly.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use chaperone_core::policy::Policy;

use crate::mcp::{create, quoted, utf8};

const MAX_NAME: usize = 128;

/// A name that can be written into the shim, `SKILL.md` and a policy as it is.
fn plain(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_NAME
        && !s.starts_with(['-', '.'])
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// Checks a name for a generated `SKILL.md` against the Agent Skills rules
/// (<https://agentskills.io/specification>), so that every harness that follows
/// them takes the skill. The rules also want the folder to carry the name;
/// some harnesses accept another, so that only warns.
pub(crate) fn skill_name(name: &str, out: &Path) -> Result<(), String> {
    let good = !name.is_empty()
        && name.len() <= 64
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if !good {
        return Err(format!(
            "{name:?} is not a skill name: give --name in lowercase letters, digits and single hyphens, up to 64"
        ));
    }
    if out.file_name().and_then(|n| n.to_str()) != Some(name) {
        eprintln!(
            "chaperone: the folder of a skill should be named `{name}`; some agents may not load {}",
            out.display()
        );
    }
    Ok(())
}

/// The executable files directly under `scripts/`, by name.
fn scripts(skill: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let dir = skill.join("scripts");
    let at = |path: &Path, why: &dyn std::fmt::Display| format!("{}: {why}", path.display());
    if !fs::symlink_metadata(&dir)
        .map_err(|e| at(&dir, &e))?
        .is_dir()
    {
        return Err(at(&dir, &"not a directory"));
    }
    let mut found = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| at(&dir, &e))? {
        let path = entry.map_err(|e| at(&dir, &e))?.path();
        // The entry itself, so that a link is seen as a link.
        let meta = fs::symlink_metadata(&path).map_err(|e| at(&path, &e))?;
        if meta.is_dir() || (meta.is_file() && meta.permissions().mode() & 0o111 == 0) {
            eprintln!(
                "chaperone: left out {}: not an executable file",
                path.display()
            );
            continue;
        }
        if !meta.is_file() {
            return Err(at(&path, &"a link or special file is not wrapped"));
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !plain(name) {
            return Err(format!(
                "{path:?}: a script name must be letters, digits, _ . -"
            ));
        }
        found.push((name.to_string(), path));
    }
    if found.is_empty() {
        return Err(at(&dir, &"no executable scripts"));
    }
    found.sort();
    Ok(found)
}

pub fn wrap(args: &[&str], usage: &str) -> Result<(), String> {
    let (mut skill, mut out, mut policy, mut name) = (None, None, None, None);
    let mut v2 = false;
    let mut rest = args;
    loop {
        match rest {
            ["--out", dir, more @ ..] if out.is_none() => {
                out = Some(PathBuf::from(dir));
                rest = more;
            }
            ["--receipts-v2", more @ ..] if !v2 => {
                v2 = true;
                rest = more;
            }
            ["--name", n, more @ ..] if name.is_none() => {
                name = Some(n.to_string());
                rest = more;
            }
            ["--policy", path, more @ ..] if policy.is_none() => {
                policy = Some(PathBuf::from(path));
                rest = more;
            }
            [dir, more @ ..] if skill.is_none() && !dir.starts_with('-') => {
                skill = Some(PathBuf::from(dir));
                rest = more;
            }
            [] => break,
            _ => return Err(usage.to_string()),
        }
    }
    let (skill, out) = (skill.ok_or(usage)?, out.ok_or(usage)?);
    let skill = skill
        .canonicalize()
        .map_err(|e| format!("{}: {e}", skill.display()))?;
    let name = name.unwrap_or_else(|| {
        let dir = skill.file_name().and_then(|n| n.to_str());
        dir.unwrap_or("").to_string()
    });
    skill_name(&name, &out)?;
    let policy = match policy {
        Some(path) => {
            Policy::load(&path).map_err(|e| e.to_string())?;
            Some(
                path.canonicalize()
                    .map_err(|e| format!("{}: {e}", path.display()))?,
            )
        }
        None => None,
    };

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cases = String::new();
    let mut listed = String::new();
    for (script, path) in scripts(&skill)? {
        let tool = format!("{name}_{script}");
        if tool.len() > MAX_NAME {
            return Err(format!("{tool}: the tool name is too long"));
        }
        cases.push_str(&format!(
            "{}) tool={}; file={} ;;\n",
            quoted(&script),
            quoted(&tool),
            quoted(utf8(&path)?)
        ));
        listed.push_str(&format!("- `{script}`, policy tool `{tool}`\n"));
    }
    let option = match &policy {
        Some(path) => format!(" --policy {}", quoted(utf8(path)?)),
        None => String::new(),
    };
    let version = if v2 { " --receipts-v2" } else { "" };
    let shim = format!(
        "#!/bin/sh\n# Written by chaperone wrap-skill.\n\
         case ${{1-}} in\n{cases}\
         *) echo \"usage: $0 SCRIPT [ARGUMENT...]\" >&2; exit 2 ;;\nesac\n\
         shift\nexec {} run --tool \"$tool\"{option}{version} -- \"$file\" \"$@\"\n",
        quoted(utf8(&exe)?)
    );
    let guide = format!(
        "---\nname: \"{name}\"\ndescription: Scripts of the {name} skill, run through chaperone.\n---\n\n\
         Run a script with `./skill SCRIPT [ARGUMENT...]` from this directory, not\n\
         directly. A policy decides whether it runs. The script gets no standard input.\n\n\
         {listed}"
    );

    // The new directory must not be, or be inside, the skill.
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent
        .canonicalize()
        .map_err(|e| format!("{}: {e}", parent.display()))?;
    if parent.starts_with(&skill) {
        return Err("--out must be outside the skill".into());
    }
    // Only a new directory: nothing that is there is replaced or followed.
    fs::create_dir(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let (command, about) = (out.join("skill"), out.join("SKILL.md"));
    let written = create(&command, &shim, 0o700).and_then(|()| create(&about, &guide, 0o600));
    if let Err(why) = written {
        let _ = fs::remove_file(&command);
        let _ = fs::remove_dir(&out);
        return Err(why);
    }
    println!("wrote skill and SKILL.md in {}", out.display());
    Ok(())
}
