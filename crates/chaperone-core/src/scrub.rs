//! Secret and PII redaction, then a hard output ceiling.
//!
//! Redaction runs before truncation so that a cut can never leave half of a
//! secret that no longer matches. Detection is heuristic: it lowers the chance
//! of a leak and cannot prove there is none.

pub const TRUNCATION_MARKER: &str = "\n[chaperone: output truncated]";

type Span = (usize, usize, &'static str);

const PREFIXES: &[&str] = &[
    "sk-",
    "sk_live_",
    "sk_test_",
    "rk_live_",
    "rk_test_",
    "whsec_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xapp-",
    "AKIA",
    "ASIA",
    "AIza",
    "ya29.",
    "npm_",
    "pypi-",
    "hf_",
];

const SENSITIVE: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "authorization",
    "private_key",
    "access_key",
    "cookie",
];

/// Whether a field name says that its value is a secret.
pub fn is_sensitive_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    SENSITIVE.iter().any(|w| key.contains(w))
}

fn is_token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"+/=_-.".contains(&b)
}

fn run_end(b: &[u8], from: usize, keep: impl Fn(u8) -> bool) -> usize {
    from + b[from..].iter().take_while(|&&c| keep(c)).count()
}

/// Maximal runs of bytes satisfying `keep`.
fn runs<'a>(
    b: &'a [u8],
    keep: impl Fn(u8) -> bool + Copy + 'a,
) -> impl Iterator<Item = (usize, usize)> + 'a {
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < b.len() && !keep(b[i]) {
            i += 1;
        }
        if i >= b.len() {
            return None;
        }
        let start = i;
        i = run_end(b, i, keep);
        Some((start, i))
    })
}

fn pem_blocks(s: &str, out: &mut Vec<Span>) {
    let mut from = 0;
    while let Some(p) = s[from..].find("-----BEGIN ") {
        let start = from + p;
        let header = &s.as_bytes()[start..s.len().min(start + 80)];
        let header = header.split(|&c| c == b'\n').next().unwrap_or_default();
        if !header.windows(11).any(|w| w == b"PRIVATE KEY") {
            from = start + 11;
            continue;
        }
        // An unterminated block is redacted to the end.
        let end = s[start..]
            .find("-----END ")
            .and_then(|e| {
                let tail = start + e + 9;
                s[tail..].find("-----").map(|d| tail + d + 5)
            })
            .unwrap_or(s.len());
        out.push((start, end, "private-key"));
        from = end;
    }
}

fn entropy(t: &[u8]) -> f64 {
    let mut counts = [0u32; 256];
    for &c in t {
        counts[c as usize] += 1;
    }
    let len = t.len() as f64;
    counts
        .iter()
        .filter(|&&n| n > 0)
        .map(|&n| {
            let p = f64::from(n) / len;
            -p * p.log2()
        })
        .sum()
}

fn tokens(s: &str, out: &mut Vec<Span>) {
    let b = s.as_bytes();
    for (start, end) in runs(b, is_token) {
        let t = &s[start..end];
        // A prefix counts at the start of a token or after a separator.
        let prefixed = PREFIXES.iter().find_map(|p| {
            t.match_indices(p)
                .find(|&(i, _)| {
                    (i == 0 || !t.as_bytes()[i - 1].is_ascii_alphanumeric())
                        && t.len() - i >= p.len() + 8
                })
                .map(|(i, _)| i)
        });
        // A JWT after a separator, as in `?k=eyJ...`. Added to what follows,
        // which may cover more of the token, never in place of it.
        if let Some((i, _)) = t
            .match_indices("eyJ")
            .find(|&(i, _)| i > 0 && !t.as_bytes()[i - 1].is_ascii_alphanumeric())
        {
            if t[i..].matches('.').count() >= 2 {
                out.push((start + i, end, "jwt"));
            }
        }
        if let Some(i) = prefixed {
            out.push((start + i, end, "token"));
        } else if t.starts_with("eyJ") && t.matches('.').count() >= 2 {
            out.push((start, end, "jwt"));
        } else if t.len() >= 32
            && t.bytes().any(|c| c.is_ascii_lowercase())
            && t.bytes().any(|c| c.is_ascii_uppercase())
            && t.bytes().any(|c| c.is_ascii_digit())
            && entropy(t.as_bytes()) >= 4.2
        {
            out.push((start, end, "high-entropy"));
        }
    }
}

/// End of the `[...]` or `{...}` opening at `from`; the end of input if it never
/// closes.
fn bracket_end(b: &[u8], from: usize) -> usize {
    let (mut depth, mut quoted, mut i) = (0usize, false, from);
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'"' => quoted = !quoted,
            b'[' | b'{' if !quoted => depth += 1,
            b']' | b'}' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// `key=value`, `"key": "value"`, `Header: value` and `--flag value`, also when
/// the quotes are escaped because the JSON sits inside a string.
fn assignments(s: &str, out: &mut Vec<Span>) {
    let b = s.as_bytes();
    let lower = s.to_ascii_lowercase();
    let space = |c: u8| c == b' ' || c == b'\t';
    let backslash = |c: u8| c == b'\\';
    let mut covered = 0;
    for (start, end) in runs(b, |c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-') {
        let key = &lower[start..end];
        // Skipping keys inside a redacted value also keeps this linear.
        if start < covered || !SENSITIVE.iter().any(|w| key.contains(w)) {
            continue;
        }
        let mut i = run_end(b, end, backslash);
        if i < b.len() && b"\"'".contains(&b[i]) {
            i += 1;
        }
        let gap = i;
        i = run_end(b, i, space);
        if i < b.len() && b":=".contains(&b[i]) {
            i = run_end(b, i + 1, space);
        } else if !(key.starts_with("--") && i > gap) {
            continue;
        }
        let value = i;
        i = run_end(b, i, backslash);
        if i >= b.len() {
            continue;
        }
        let escaped = i > value;
        let (from, to) = if b"\"'".contains(&b[i]) {
            let quote = b[i];
            let mut j = i + 1;
            while j < b.len() && b[j] != quote && b[j] != b'\n' && !(escaped && b[j] == b'\\') {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            (i + 1, j.min(b.len()))
        } else if b"[{".contains(&b[i]) {
            (i, bracket_end(b, i))
        } else if key.contains("authorization") || key.contains("cookie") {
            (i, run_end(b, i, |c| c != b'\n' && c != b'\r'))
        } else {
            (i, run_end(b, i, |c| !b" \t\r\n,;&\"'}".contains(&c)))
        };
        // An escape can step past a multi-byte character; round up.
        let to = (to..=s.len())
            .find(|&k| s.is_char_boundary(k))
            .unwrap_or(s.len());
        if to > from {
            out.push((from, to, "secret"));
            covered = to;
        }
    }
    for (p, _) in lower.match_indices("bearer") {
        let from = run_end(b, p + 6, space);
        if from == p + 6 {
            continue;
        }
        let to = run_end(b, from, |c| is_token(c) || c == b'~');
        if to - from >= 8 {
            out.push((from, to, "token"));
        }
    }
}

fn url_passwords(s: &str, out: &mut Vec<Span>) {
    for (p, _) in s.match_indices("://") {
        let from = p + 3;
        let end = run_end(s.as_bytes(), from, |c| !b"/?# \t\r\n\"'".contains(&c));
        let authority = &s[from..end];
        if let Some(at) = authority.rfind('@') {
            out.push((from, from + at, "url-credential"));
        }
    }
}

fn emails(s: &str, out: &mut Vec<Span>) {
    let part = |c: u8| c.is_ascii_alphanumeric() || b"._%+-@".contains(&c);
    for (start, end) in runs(s.as_bytes(), part) {
        let t = s[start..end].trim_end_matches('.');
        if let Some((local, domain)) = t.split_once('@') {
            let tld = domain.rsplit_once('.').map(|(_, tld)| tld).unwrap_or("");
            if !local.is_empty()
                && !domain.contains('@')
                && tld.len() >= 2
                && tld.bytes().all(|c| c.is_ascii_alphabetic())
            {
                out.push((start, start + t.len(), "email"));
            }
        }
    }
}

/// 13 to 19 digits, optionally grouped by spaces or dashes, passing Luhn.
fn cards(s: &str, out: &mut Vec<Span>) {
    let b = s.as_bytes();
    for (start, end) in runs(b, |c| c.is_ascii_digit() || c == b' ' || c == b'-') {
        let digits: Vec<(usize, u32)> = (start..end)
            .filter(|&i| b[i].is_ascii_digit())
            .map(|i| (i, u32::from(b[i] - b'0')))
            .collect();
        if !(13..=19).contains(&digits.len()) {
            continue;
        }
        let sum: u32 = digits
            .iter()
            .rev()
            .enumerate()
            .map(|(i, &(_, d))| match i % 2 {
                0 => d,
                _ if d > 4 => d * 2 - 9,
                _ => d * 2,
            })
            .sum();
        if sum.is_multiple_of(10) {
            out.push((digits[0].0, digits[digits.len() - 1].0 + 1, "card-number"));
        }
    }
}

/// Hosts whose `https` URLs are spared the random-looking-text rule, in part.
/// Every name is matched exactly.
#[derive(Debug, Clone, Default)]
pub struct UrlHosts {
    /// The query strings of these hosts' URLs, so that signed links work.
    pub signed_query: Vec<String>,
    /// The paths of these hosts' URLs, so that permalinks work.
    pub path: Vec<String>,
}

/// The paths and the query strings of the `https` URLs in `s` whose host is
/// listed for that part. A path starts at the `//` before the host, which is
/// where the text it is part of starts.
/// A URL counts only when it stands alone, so that one quoted inside another
/// URL does not, and only when nothing but the host is in its authority: no
/// user, no port.
fn url_parts(s: &str, hosts: &UrlHosts) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    // Only what a signed link is made of. Anything else, such as the bracket
    // that closes a Markdown link, ends the URL.
    let url = |c: u8| c.is_ascii_alphanumeric() || b"-._~%&=+/:?".contains(&c);
    let mut out = Vec::new();
    for (at, scheme) in s.match_indices("https://") {
        if at > 0 && !b" \t\r\n\"'(<[{".contains(&b[at - 1]) {
            continue;
        }
        let from = at + scheme.len();
        let host_end = run_end(b, from, |c| c.is_ascii_alphanumeric() || b".-".contains(&c));
        let host = &s[from..host_end];
        let listed = |list: &[String]| list.iter().any(|h| h == host);
        let (path, query) = (listed(&hosts.path), listed(&hosts.signed_query));
        if !(path || query) || !matches!(b.get(host_end), Some(b'/' | b'?')) {
            continue;
        }
        let mark = run_end(b, host_end, |c| c != b'?' && url(c));
        if path && b.get(host_end) == Some(&b'/') {
            out.push((from - 2, path_end(s, host_end, url)));
        }
        if query && b.get(mark) == Some(&b'?') {
            out.push((mark + 1, run_end(b, mark + 1, url)));
        }
    }
    out
}

/// Where the path starting at `from` ends. A path may also hold `;`, `,` and a
/// few marks that a signed query is not read through. A second URL joined on by
/// `;` or `,` is not part of it.
fn path_end(s: &str, from: usize, url: impl Fn(u8) -> bool) -> usize {
    let b = s.as_bytes();
    let end = run_end(b, from, |c| c != b'?' && (url(c) || b";,@!$*".contains(&c)));
    s[from..end]
        .match_indices([';', ','])
        .find(|&(i, _)| {
            let next = &s[from + i + 1..end];
            next.starts_with("http://") || next.starts_with("https://")
        })
        .map_or(end, |(i, _)| from + i)
}

/// Replaces every detected secret with `[REDACTED:<kind>]`.
pub fn redact(s: &str) -> String {
    redact_allowing(s, &UrlHosts::default())
}

/// [`redact`], except that the parts of `https` URLs that `hosts` names are not
/// redacted merely for looking random. Every other detector applies to them. A
/// random-looking secret in such a part is shown.
pub fn redact_allowing(s: &str, hosts: &UrlHosts) -> String {
    let mut spans = Vec::new();
    pem_blocks(s, &mut spans);
    tokens(s, &mut spans);
    if !(hosts.signed_query.is_empty() && hosts.path.is_empty()) {
        let spared = url_parts(s, hosts);
        spans.retain(|&(start, end, kind)| {
            kind != "high-entropy" || !spared.iter().any(|&(a, z)| a <= start && end <= z)
        });
    }
    assignments(s, &mut spans);
    url_passwords(s, &mut spans);
    emails(s, &mut spans);
    cards(s, &mut spans);
    spans.sort_by_key(|&(start, end, _)| (start, std::cmp::Reverse(end)));

    let mut merged: Vec<Span> = Vec::new();
    for (start, end, kind) in spans {
        match merged.last_mut() {
            Some(last) if start < last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end, kind)),
        }
    }
    let mut out = String::with_capacity(s.len());
    let mut done = 0;
    for (start, end, kind) in merged {
        out.push_str(&s[done..start]);
        out.push_str(&format!("[REDACTED:{kind}]"));
        done = end;
    }
    out.push_str(&s[done..]);
    out
}

fn floor_boundary(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Redacts, then limits the result to `max_bytes`, marker included.
pub fn scrub(s: &str, max_bytes: usize) -> String {
    scrub_allowing(s, max_bytes, &UrlHosts::default())
}

/// [`scrub`] with the exception of [`redact_allowing`].
pub fn scrub_allowing(s: &str, max_bytes: usize, hosts: &UrlHosts) -> String {
    let mut out = redact_allowing(s, hosts);
    if out.len() <= max_bytes {
        return out;
    }
    let marker = &TRUNCATION_MARKER[..max_bytes.min(TRUNCATION_MARKER.len())];
    out.truncate(floor_boundary(&out, max_bytes - marker.len()));
    out.push_str(marker);
    out
}
