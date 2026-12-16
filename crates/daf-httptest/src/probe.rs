//! The scanner surface: ONE parameterized route (`GET /scan-probe?name=…`)
//! whose grammar is a typed refusal boundary and whose rendered body is a
//! pure function of its input — the mitred-serve two-run determinism posture.
//!
//! There is NO database behind the parameter: probes that break the grammar
//! earn a typed, deterministic 400 (the posture the mitred-serve wave
//! recorded — the probes and their refusals ARE the honest sqlmap evidence).
//! The render band is `fnv1a-32 mod 101`, a deliberately small deterministic
//! number so the two-run byte-identity gate is a real, checkable property.

/// The parameterized route's path (the scanner's of-record target).
pub const SCAN_PROBE_PATH: &str = "/scan-probe";
/// The single query parameter the probe route accepts.
pub const SCAN_PROBE_PARAM: &str = "name";
/// The grammar the probe accepts: 1..=32 bytes of `[a-z0-9-]`.
pub const SCAN_PROBE_GRAMMAR: &str = "[a-z0-9-]{1,32}";

/// A rendered probe: the accepted input and its deterministic band value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeRender {
    /// The accepted parameter value, byte-for-byte as decoded.
    pub name: String,
    /// The deterministic `fnv1a-32 mod 101` band value.
    pub band: u32,
}

impl ProbeRender {
    /// The rendered body: clock-free, input-only, byte-stable across boots.
    #[must_use]
    pub fn body(&self) -> String {
        debug_assert!(self.band < 101, "band bound held by construction");
        format!(
            "{{\"name\":\"{}\",\"probe\":\"ok\",\"render\":{}}}\n",
            self.name, self.band
        )
    }
}

/// The typed refusal shape the probe route answers with.
///
/// # Errors
/// [`GrammarError`] describes exactly which grammar edge was hit.
#[derive(Debug, thiserror::Error)]
pub enum GrammarError {
    /// The parameter was longer than the 32-byte cap.
    #[error("name exceeds the 32-byte grammar cap")]
    TooLong,
    /// The parameter carried bytes outside `[a-z0-9-]`.
    #[error("name carries bytes outside the grammar")]
    Charset,
}

/// Why a probe request was refused (the 400 body's `reason` token).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeRefusalReason {
    /// The parameter was present but out of grammar.
    Grammar,
    /// The parameter was absent altogether.
    Absent,
    /// The query string did not parse under the strict reader rules.
    Malformed,
}

impl ProbeRefusalReason {
    /// The stable, deterministic reason token rendered into the 400 body.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Grammar => "grammar",
            Self::Absent => "absent",
            Self::Malformed => "malformed-query",
        }
    }
}

/// A query string that violated the strict reader rules.
///
/// # Errors
/// Produced by [`read_query`] — never implicitly; the caller owns the wire.
#[derive(Debug, thiserror::Error)]
#[error("malformed scan-probe query string")]
pub struct MalformedQuery;

/// Read one query parameter under the strict reader rules: `key=value` pairs
/// joined by `&`; `%XX` escapes are percent-decoded when both hex digits
/// parse; `+` stays literal `+`; the FIRST occurrence of `key` wins (a later
/// occurrence never overrides it); a key without `=` carries the empty value.
///
/// # Errors
/// [`MalformedQuery`] on empty pair separators (a typed refusal, never
/// implicit). Decoded non-UTF-8 bytes ride to the grammar check as the
/// replacement character, which the grammar refuses — by construction no
/// path lets non-grammar bytes render.
///
/// # Examples
/// ```
/// use daf_httptest::probe::*;
/// assert_eq!(read_query("name=scanner-name-1", "name").unwrap_or_default(), Some("scanner-name-1".to_string()));
/// assert_eq!(read_query("other=1&name=p", "name").unwrap_or_default(), Some("p".to_string()));
/// assert_eq!(read_query("name=", "name").unwrap_or_default(), Some(String::new()));
/// assert_eq!(read_query("", "name").unwrap_or_default(), None);
/// # let _ = (check_probe_grammar("a"), render_probe("a"));
/// ```
pub fn read_query(query: &str, key: &str) -> Result<Option<String>, MalformedQuery> {
    if query.is_empty() {
        return Ok(None);
    }
    let mut value: Option<String> = None;
    let mut remaining = query;
    while !remaining.is_empty() {
        let (pair, rest) = match remaining.split_once('&') {
            Some((pair, rest)) => (pair, rest),
            None => (remaining, ""),
        };
        remaining = rest;
        if pair.is_empty() {
            return Err(MalformedQuery);
        }
        let (name_key, raw) = match pair.split_once('=') {
            Some((name_key, raw)) => (name_key, raw),
            None => (pair, ""),
        };
        if name_key != key {
            continue;
        }
        // First occurrence wins; every occurrence must still decode.
        let decoded = decode_value(raw);
        if value.is_none() {
            value = Some(decoded.clone());
        }
        debug_assert!(decoded.len() <= 512, "decoded values stay bounded");
    }
    debug_assert!(
        value.as_ref().is_none_or(|v| v.len() <= 512),
        "bounded value shape"
    );
    Ok(value)
}

/// Validate a probe name against the grammar, or refuse it as a typed 400.
///
/// # Errors
/// [`GrammarError`] for the two refusal classes.
pub fn check_probe_grammar(name: &str) -> Result<(), GrammarError> {
    if name.len() > 32 {
        return Err(GrammarError::TooLong);
    }
    let bytes = name.as_bytes();
    for byte in bytes {
        let accepted = byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-';
        if !accepted {
            return Err(GrammarError::Charset);
        }
    }
    debug_assert!(name.len() <= 32, "grammar cap held");
    Ok(())
}

/// The deterministic render for an accepted name — no clock reaches it.
///
/// # Errors
/// [`GrammarError`] when the name is not in grammar (never implicit).
pub fn render_probe(name: &str) -> Result<ProbeRender, GrammarError> {
    check_probe_grammar(name)?;
    let rendered = ProbeRender {
        band: fnv1a32_mod_101(name.as_bytes()),
        name: name.to_string(),
    };
    debug_assert!(!rendered.name.is_empty(), "an in-grammar name is non-empty");
    Ok(rendered)
}

/// `fnv1a-32` over the accepted bytes, folded into the 0..=100 band.
pub fn fnv1a32_mod_101(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811C_9DC5;
    for byte in bytes {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let band = hash % 101;
    debug_assert!(band < 101, "band bound");
    band
}

/// Percent-decode a single parameter value: honest at the byte level
/// (`%XX` → the two-nibble byte when both digits parse, otherwise the `%`
/// rides through), then lossy-converted to UTF-8 (in-grammar ASCII bytes are
/// always lossless; exotic bytes become the replacement char, which the
/// grammar refuses).
fn decode_value(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && bytes.len() >= index + 3 {
            let high = ascii_hex(&bytes[index + 1]);
            let low = ascii_hex(&bytes[index + 2]);
            if let Some((h, l)) = high.zip(low) {
                out.push((h << 4) | l);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    let decoded = String::from_utf8_lossy(&out).into_owned();
    debug_assert!(
        decoded.chars().count() <= bytes.len() + 1,
        "decode cannot grow"
    );
    decoded
}

fn ascii_hex(byte: &u8) -> Option<u8> {
    let digit = match *byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    };
    debug_assert!(
        digit.is_none() || byte.is_ascii_hexdigit(),
        "a Some maps from the hex ranges only"
    );
    digit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_is_deterministic_and_clock_free() {
        let a = render_probe("scanner-name-1").unwrap_or_else(|e| panic!("render: {e}"));
        let b = render_probe("scanner-name-1").unwrap_or_else(|e| panic!("render: {e}"));
        assert_eq!(a, b, "same input, same bytes");
        let expected = format!(
            "{{\"name\":\"scanner-name-1\",\"probe\":\"ok\",\"render\":{}}}\n",
            a.band
        );
        assert_eq!(a.body(), expected, "body shape");
    }

    #[test]
    fn grammar_refuses_the_out_of_contract_shapes() {
        let long = "a".repeat(33);
        assert!(
            matches!(render_probe(&long), Err(GrammarError::TooLong)),
            "length cap refuses"
        );
        assert!(
            matches!(render_probe("name' OR 1=1"), Err(GrammarError::Charset)),
            "charset refusal"
        );
        assert!(render_probe("a").is_ok(), "smallest name");
        assert!(render_probe(&"a".repeat(32)).is_ok(), "largest name");
        assert!(render_probe("0-9").is_ok(), "mixed charset");
    }

    #[test]
    fn fnv1a_band_stays_in_the_pinned_101_band() {
        for name in ["a", "daf", "scanner-name-1", "probe-band-check"] {
            let band = fnv1a32_mod_101(name.as_bytes());
            assert!(band < 101, "band bound for {name}");
        }
    }

    #[test]
    fn read_query_first_occurrence_wins_and_escapes_decode() {
        assert_eq!(
            read_query("name=alpha", "name").ok().flatten().as_deref(),
            Some("alpha")
        );
        assert_eq!(
            read_query("a=1&name=beta&name=gamma", "name")
                .ok()
                .flatten()
                .as_deref(),
            Some("beta")
        );
        assert_eq!(
            read_query("name=", "name").ok().flatten(),
            Some(String::new())
        );
        assert_eq!(
            read_query("name", "name").ok().flatten(),
            Some(String::new())
        );
        assert_eq!(read_query("", "name").ok().flatten(), None);
        assert_eq!(read_query("other=1", "name").ok().flatten(), None);
        // A percent escape decodes; the quote becomes a charset refusal at
        // the render step — decode cannot smuggle bytes through.
        let decoded = read_query("name=payload%27--", "name").ok().flatten();
        assert_eq!(decoded.as_deref(), Some("payload'--"));
        assert!(matches!(
            decoded.as_deref().and_then(|v| render_probe(v).err()),
            Some(GrammarError::Charset)
        ));
        assert!(
            read_query("name=a&&name=b", "name").is_err(),
            "empty pair is malformed"
        );
    }
}
