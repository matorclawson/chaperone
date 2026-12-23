//! The small JSON subset receipts use: one flat object of strings,
//! unsigned integers and nulls, written with sorted keys and no spaces.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Null,
    Int(u64),
    Str(String),
}

pub type Object = BTreeMap<String, Value>;

fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Canonical encoding: one object has exactly one byte representation.
pub fn encode(obj: &Object) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in obj.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_str(&mut out, k);
        out.push(':');
        match v {
            Value::Null => out.push_str("null"),
            Value::Int(n) => out.push_str(&n.to_string()),
            Value::Str(s) => write_str(&mut out, s),
        }
    }
    out.push('}');
    out
}

fn read_str(chars: &mut std::str::Chars<'_>) -> Option<String> {
    let mut s = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(s),
            '\\' => match chars.next()? {
                '"' => s.push('"'),
                '\\' => s.push('\\'),
                'u' => {
                    let code: String = chars.by_ref().take(4).collect();
                    s.push(char::from_u32(u32::from_str_radix(&code, 16).ok()?)?);
                }
                _ => return None,
            },
            c => s.push(c),
        }
    }
}

/// Decodes only canonical input; anything else (spaces, duplicate or unsorted
/// keys, other escapes, nesting) is `None`.
pub fn decode_canonical(text: &str) -> Option<Object> {
    let mut chars = text.strip_prefix('{')?.chars();
    let mut obj = Object::new();
    loop {
        if chars.next()? != '"' {
            return None;
        }
        let key = read_str(&mut chars)?;
        if chars.next()? != ':' {
            return None;
        }
        let (value, sep) = match chars.next()? {
            '"' => (Value::Str(read_str(&mut chars)?), chars.next()?),
            'n' => {
                if chars.by_ref().take(3).collect::<String>() != "ull" {
                    return None;
                }
                (Value::Null, chars.next()?)
            }
            first if first.is_ascii_digit() => {
                let mut digits = first.to_string();
                let sep = loop {
                    match chars.next()? {
                        d if d.is_ascii_digit() => digits.push(d),
                        other => break other,
                    }
                };
                (Value::Int(digits.parse().ok()?), sep)
            }
            _ => return None,
        };
        obj.insert(key, value);
        match sep {
            ',' => continue,
            '}' => break,
            _ => return None,
        }
    }
    (chars.next().is_none() && encode(&obj) == text).then_some(obj)
}
