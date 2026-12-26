//! PEM codec for the identity surface (private keys, public keys, certs).
//! Encoding matches rcgen's `pem` output; decoding is ours. Typed errors, no
//! panic — a PEM that is not exactly one well-formed section is an error,
//! never a partial accept.

use base64::Engine as _;

use super::IdentityError;

/// `-----BEGIN <label>-----` … base64 … `-----END <label>-----` (RFC 7468).
const BEGIN: &str = "-----BEGIN ";
const END: &str = "-----END ";
const END_MARK: &str = "-----";

/// Encode `der` into a PEM section. Folding is the canonical 64-character
/// form; the base64 engine's output is ASCII by construction.
pub fn encode(label: &str, der: &[u8]) -> String {
    let engine = base64::engine::general_purpose::STANDARD;
    let b64 = engine.encode(der);
    let mut out = String::with_capacity(BEGIN.len() + label.len() + 5 + b64.len() + 80);
    out.push_str(BEGIN);
    out.push_str(label);
    out.push_str(END_MARK);
    out.push('\n');
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    out.push_str(END);
    out.push_str(label);
    out.push_str(END_MARK);
    out.push('\n');
    debug_assert!(
        out.starts_with(&format!("{BEGIN}{label}{END_MARK}\n"))
            && out.ends_with(&format!("{END}{label}{END_MARK}\n")),
        "the encoded section opens and closes with its RFC 7468 markers"
    );
    out
}

/// A decoded section plus the byte offset just past its END marker.
struct DecodedSection {
    der: Vec<u8>,
    consumed_end: usize,
}

/// Locate and decode the first section with exactly `label`; no trailer rule
/// (bundle iteration re-uses this).
fn decode_section(label: &str, input: &str) -> Result<DecodedSection, IdentityError> {
    let bad = |why: &'static str| IdentityError::Pem(why);
    let begin = format!("{BEGIN}{label}{END_MARK}");
    let end = format!("{END}{label}{END_MARK}");
    let start = input
        .find(&begin)
        .ok_or_else(|| bad("no section for label"))?;
    let after_header = start + begin.len();
    let rest = input
        .get(after_header..)
        .ok_or_else(|| bad("truncated header"))?;
    let stop = rest.find(&end).ok_or_else(|| bad("no END marker"))?;
    let payload = rest.get(..stop).ok_or_else(|| bad("truncated section"))?;
    let consumed_end = after_header + stop + end.len();
    let compact: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Err(bad("empty section"));
    }
    let engine = base64::engine::general_purpose::STANDARD;
    let der = engine
        .decode(compact.as_bytes())
        .map_err(|_| bad("invalid base64 payload"))?;
    Ok(DecodedSection { der, consumed_end })
}

/// Decode a single-document PEM: the named section must be the only content.
pub fn decode(label: &str, input: &str) -> Result<Vec<u8>, IdentityError> {
    let bad = |why: &'static str| IdentityError::Pem(why);
    let wanted = format!("{BEGIN}{label}{END_MARK}");
    // A different section appearing first means the caller handed us a bundle.
    if let Some(first) = input.find(BEGIN)
        && !input[first..].starts_with(&wanted)
    {
        return Err(bad("bundle starts with a different section"));
    }
    // Leading non-whitespace before the section is refused too: a
    // document that merely CONTAINS a PEM section is not that section.
    if let Some(first) = input.find(BEGIN)
        && !input[..first].trim().is_empty()
    {
        return Err(bad("leading bytes before PEM section"));
    }
    let section = decode_section(label, input)?;
    let trailer = input.get(section.consumed_end..).unwrap_or_default();
    if !trailer.trim().is_empty() {
        return Err(bad("trailing bytes after PEM section"));
    }
    Ok(section.der)
}

/// Decode every section with `label`, in order, skipping other labels. Free
/// text between sections is rejected — identity bundles carry only sections.
pub fn decode_bundle(sections: &str, label: &str) -> Result<Vec<Vec<u8>>, IdentityError> {
    let mut out = Vec::new();
    let mut rest = sections;
    while !rest.trim().is_empty() {
        let wanted = format!("{BEGIN}{label}{END_MARK}");
        let at = rest.find(&wanted);
        let skipped = match at {
            Some(a) => rest.get(..a).unwrap_or_default(),
            None => rest,
        };
        if !skipped_is_sections_or_base64(skipped.trim()) {
            return Err(IdentityError::Pem("bundle carries unlabelled text"));
        }
        let consumed_end = match at {
            Some(_) => {
                let section = decode_section(label, rest)?;
                out.push(section.der);
                section.consumed_end
            }
            None => break, // nothing more for this label
        };
        rest = rest.get(consumed_end..).unwrap_or_default();
    }
    if out.is_empty() {
        return Err(IdentityError::Pem("no section for label"));
    }
    Ok(out)
}

/// Is every line either blank, a known-label PEM marker, or base64?
/// Unknown section labels are refused: a bundle carrying a section this
/// codec does not own (e.g. TRUSTED CERTIFICATE) must not be silently
/// skipped past.
fn skipped_is_sections_or_base64(skipped: &str) -> bool {
    const KNOWN: [&str; 3] = ["CERTIFICATE", "PRIVATE KEY", "PUBLIC KEY"];
    let verdict = skipped.lines().all(|line| {
        let line = line.trim();
        line.is_empty()
            || KNOWN.iter().any(|label| {
                line == format!("-----BEGIN {label}-----")
                    || line == format!("-----END {label}-----")
            })
            || is_base64_line(line)
    });
    debug_assert!(
        verdict || !skipped.is_empty(),
        "an empty skipped tail is vacuously section-or-base64"
    );
    verdict
}

fn is_base64_line(line: &str) -> bool {
    let verdict = line.is_empty()
        || line
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=');
    debug_assert!(
        verdict
            || line
                .bytes()
                .any(|b| !b.is_ascii_alphanumeric() && b != b'+' && b != b'/' && b != b'='),
        "a rejected base64 line carries a character outside the corpus"
    );
    verdict
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pem_round_trip_matches_rcgen_form() {
        let der = b"0123456789abcdef0123456789abcdef".to_vec();
        let pem = encode("CERTIFICATE", &der);
        assert!(pem.starts_with("-----BEGIN CERTIFICATE-----\n"));
        assert!(pem.ends_with("-----END CERTIFICATE-----\n"));
        match decode("CERTIFICATE", &pem) {
            Ok(parsed) => assert_eq!(parsed, der),
            Err(e) => panic!("decode re-parses its own encoding: {e:?}"),
        }
        match decode_bundle(&pem, "CERTIFICATE") {
            Ok(bundle) => assert_eq!(bundle, vec![der]),
            Err(e) => panic!("decode_bundle re-parses its own encoding: {e:?}"),
        }
    }

    #[test]
    fn bundles_decode_in_order_and_skip_other_labels() {
        let a = encode("CERTIFICATE", &[1, 2, 3]);
        let b = encode("PRIVATE KEY", &[9, 8]);
        let c = encode("CERTIFICATE", &[4]);
        let bundle = format!("{a}{b}{c}");
        let certs = match decode_bundle(&bundle, "CERTIFICATE") {
            Ok(certs) => certs,
            Err(e) => panic!("bundle decode in label order: {e:?}"),
        };
        assert_eq!(certs, vec![vec![1, 2, 3], vec![4]]);
        match decode_bundle(&bundle, "PRIVATE KEY") {
            Ok(keys) => assert_eq!(keys, vec![vec![9, 8]]),
            Err(e) => panic!("private-key section decodes: {e:?}"),
        }
    }

    #[test]
    fn decode_rejects_wrong_label_trailing_and_garbage() {
        let pem = encode("PRIVATE KEY", &[0u8; 4]);
        // A different section's PEM is not a CERTIFICATE.
        assert!(matches!(
            decode("CERTIFICATE", &pem),
            Err(IdentityError::Pem("bundle starts with a different section"))
        ));
        assert!(matches!(
            decode("PRIVATE KEY", &format!("{pem}trailing")),
            Err(IdentityError::Pem(_))
        ));
        assert!(matches!(
            decode("PRIVATE KEY", "not a pem at all\n"),
            Err(IdentityError::Pem(_))
        ));
    }
}
