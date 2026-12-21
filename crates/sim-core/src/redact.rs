//! Masks a scenario's secrets in everything a run writes: journal events,
//! the report, UI dumps, device logs and receipts. Screenshots are kept as
//! they are; secure fields are masked on screen by the OS.
use serde_json::Value;

/// Secret values, longest first, so a secret inside another is masked as
/// part of the longer one. Each has its own mask, `[secret:N]`, so masked
/// values compare equal exactly when the secrets did: the journal stores
/// events masked, and waits and journal assertions mask what they match.
#[derive(Default)]
pub(crate) struct Secrets(Vec<String>);

fn mask(i: usize) -> String {
    format!("[secret:{}]", i + 1)
}

impl Secrets {
    pub fn new(mut values: Vec<String>) -> Self {
        values.retain(|s| !s.is_empty());
        values.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Self(values)
    }

    pub fn text(&self, s: &str) -> String {
        (self.0.iter().enumerate()).fold(s.to_owned(), |s, (i, secret)| s.replace(secret, &mask(i)))
    }

    /// Every string in `v`, object keys included.
    pub fn value(&self, v: &mut Value) {
        if self.0.is_empty() {
            return;
        }
        match v {
            Value::String(s) => *s = self.text(s),
            Value::Array(items) => items.iter_mut().for_each(|i| self.value(i)),
            Value::Object(map) => {
                *map = std::mem::take(map)
                    .into_iter()
                    .map(|(k, mut v)| {
                        self.value(&mut v);
                        (self.text(&k), v)
                    })
                    .collect();
            }
            _ => {}
        }
    }

    /// `value`, and numbers that show a secret, such as a PIN a backend
    /// returns as one. Not for journal events, whose sequence is a number.
    pub fn data(&self, v: &mut Value) {
        match v {
            Value::Number(n) => {
                let shown = n.to_string();
                let masked = self.text(&shown);
                if masked != shown {
                    *v = Value::String(masked);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|i| self.data(i)),
            Value::Object(map) => {
                map.values_mut().for_each(|i| self.data(i));
                self.value(v);
            }
            _ => self.value(v),
        }
    }

    /// A filter's keys and values, to match events stored masked.
    pub fn filter(&self, f: &sim_spec::Filter) -> sim_spec::Filter {
        (f.iter())
            .map(|(k, v)| {
                let mut v = v.clone();
                self.value(&mut v);
                (self.text(k), v)
            })
            .collect()
    }

    /// Raw text, and JSON, where `"` and `\` in a secret are escaped.
    pub fn bytes(&self, b: &[u8]) -> Vec<u8> {
        let mut out = b.to_vec();
        let json = |s: &String| {
            serde_json::to_string(s).expect("string")[1..]
                .trim_end_matches('"')
                .to_owned()
        };
        let needles = (self.0.iter().enumerate())
            .flat_map(|(i, s)| [(s.clone(), i), (json(s), i)])
            .collect::<Vec<_>>();
        for (secret, i) in &needles {
            let (needle, mask) = (secret.as_bytes(), mask(*i));
            let mut masked = Vec::with_capacity(out.len());
            let mut rest = &out[..];
            while let Some(i) = rest.windows(needle.len()).position(|w| w == needle) {
                masked.extend_from_slice(&rest[..i]);
                masked.extend_from_slice(mask.as_bytes());
                rest = &rest[i + needle.len()..];
            }
            masked.extend_from_slice(rest);
            out = masked;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn masks_strings_keys_and_bytes_longest_first() {
        let s = Secrets::new(vec!["pass".into(), "password1".into(), String::new()]);
        assert_eq!(
            s.text("my password1 and pass"),
            "my [secret:1] and [secret:2]"
        );
        let mut v = json!({"a": ["x password1 y", 3, {"pass": "ok"}], "b": true});
        s.value(&mut v);
        assert_eq!(
            v,
            json!({"a": ["x [secret:1] y", 3, {"[secret:2]": "ok"}], "b": true})
        );
        assert_eq!(
            s.bytes(b"\x00pass\xffpassword1"),
            b"\x00[secret:2]\xff[secret:1]"
        );
        // A JSON file holds `"` and `\\` escaped.
        let s = Secrets::new(vec![r#"pa"ss\w"#.into()]);
        let json = serde_json::to_vec(&json!({"text": r#"pa"ss\w"#})).unwrap();
        assert_eq!(s.bytes(&json), br#"{"text":"[secret:1]"}"#);
        let mut f = sim_spec::Filter::new();
        f.insert(r#"pa"ss\w"#.into(), json!(r#"x pa"ss\w"#));
        assert_eq!(s.filter(&f)["[secret:1]"], json!("x [secret:1]"));
    }

    #[test]
    fn no_secrets_leaves_everything_unchanged() {
        let s = Secrets::default();
        let mut v = json!({"pass": "pass"});
        s.value(&mut v);
        assert_eq!(v, json!({"pass": "pass"}));
        assert_eq!(s.bytes(b"pass"), b"pass");
    }
}
