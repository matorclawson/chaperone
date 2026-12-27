//! `chaperone upgrade --check`: whether a newer release is tagged. It reads and
//! reports; installing is left to whatever installed the binary.

use std::process::{Command, ExitCode, Stdio};

use chaperone_core::value::Json;

const RELEASES: &str = "https://api.github.com/repos/rodriveracom/chaperone/releases?per_page=100";
const CURL: &str = "/usr/bin/curl";

type Version = (u64, u64, u64);

/// `X.Y.Z`, digits only, so that a pre-release such as `1.0.0-rc.1` is not one.
fn version(text: &str) -> Option<Version> {
    let mut parts = text.split('.').map(|part| {
        let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| part.parse().ok()).flatten()
    });
    let found = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(found)
}

/// The highest `vX.Y.Z` among the published releases in GitHub's answer.
fn latest(answer: &str) -> Result<Version, String> {
    let Some(Json::Array(releases)) = Json::parse(answer) else {
        return Err("the answer is not a list of releases".into());
    };
    releases
        .iter()
        .filter(|release| release.get("draft") == Some(&Json::Bool(false)))
        .filter_map(|release| release.get("tag_name")?.as_str()?.strip_prefix('v'))
        .filter_map(version)
        .max()
        .ok_or_else(|| "the answer names no release".into())
}

fn fetch() -> Result<String, String> {
    let out = Command::new(CURL)
        // `-q` comes first: no curlrc may turn certificate checks off.
        .args([
            "-q",
            "--silent",
            "--show-error",
            "--fail",
            "--proto",
            "=https",
        ])
        .args(["--max-time", "20", "--max-filesize", "4194304"])
        .args(["--header", "Accept: application/vnd.github+json"])
        .args(["--user-agent", "chaperone", RELEASES])
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cannot run {CURL}: {e}"))?;
    if !out.status.success() {
        return Err("cannot read the releases".into());
    }
    String::from_utf8(out.stdout).map_err(|_| "the answer is not text".into())
}

/// The line to print, and the exit status: 0 nothing newer, 1 a newer release.
fn verdict(installed: &str, answer: &str) -> Result<(String, u8), String> {
    let here = version(installed).ok_or("this build has no release version")?;
    let (major, minor, patch) = latest(answer)?;
    let found = format!("{major}.{minor}.{patch}");
    Ok(if (major, minor, patch) > here {
        let how = format!(
            "brew upgrade chaperone, or cargo install --locked --force --git \
             https://github.com/rodriveracom/chaperone --tag v{found} chaperone-cli"
        );
        (
            format!("chaperone {found} is available; this is {installed}. To install it: {how}"),
            1,
        )
    } else {
        (
            format!("chaperone {installed}: no newer release (latest is {found})"),
            0,
        )
    })
}

pub fn check() -> Result<ExitCode, String> {
    let (line, status) = verdict(env!("CARGO_PKG_VERSION"), &fetch()?)
        .map_err(|why| format!("upgrade check failed: {why}"))?;
    println!("{line}");
    Ok(ExitCode::from(status))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn releases(tags: &[(&str, bool)]) -> String {
        let listed: Vec<String> = tags
            .iter()
            .map(|(tag, draft)| format!(r#"{{"tag_name":"{tag}","draft":{draft},"id":1}}"#))
            .collect();
        format!("[{}]", listed.join(","))
    }

    #[test]
    fn the_highest_published_release_decides() {
        let answer = releases(&[
            ("v0.0.2", false),
            ("v0.0.10", false),
            ("v0.9.0", true),
            ("v1.0.0-rc.1", false),
            ("engine/v2.0.0", false),
        ]);
        let (line, status) = verdict("0.0.9", &answer).unwrap();
        assert_eq!(status, 1);
        assert!(line.contains("0.0.10 is available"), "{line}");
        assert_eq!(verdict("0.0.10", &answer).unwrap().1, 0);
        assert_eq!(verdict("0.1.0", &answer).unwrap().1, 0);
    }

    #[test]
    fn an_answer_that_names_no_release_is_an_error_not_current() {
        for answer in [
            "",
            "[]",
            "{}",
            r#"{"message":"API rate limit exceeded"}"#,
            r#"[{"tag_name":"v9.9.9"}]"#,
            &releases(&[("v0.0.3", true)]),
            &releases(&[("v+1.0.0", false), ("v1.0", false), ("v1.0.0.0", false)]),
        ] {
            assert!(verdict("0.0.2", answer).is_err(), "{answer}");
        }
    }
}
