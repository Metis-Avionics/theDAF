//! Minimal DER/SPKI walking for the identity codecs. Hand-rolled on purpose:
//! the general-purpose X.509 parsing lives in the pinned upstream (rcgen for
//! assembly, rustls+webpki for transport validation); this module owns only
//! the shapes `daf-crypto` itself emits and must re-verify. Typed errors, no
//! panic, `#![forbid(unsafe_code)]`.
//!
//! The signature-message contract (pinned by the identity + TLS suites): an
//! ML-DSA certificate signature covers the **full TBS element** — tag byte,
//! length field and body — exactly as it sits in the certificate.

use super::IdentityError;

/// id-ml-dsa-65 (draft-ietf-lamps-dilithium-certificates-12): the only public
/// algorithm an internal-fabric certificate may carry, as DER OID content.
pub(crate) const ML_DSA_65_OID: [u8; 9] = [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x12];

/// One DER element: tag, raw element bytes, and content body.
pub(crate) struct DerElem<'a> {
    pub tag: u8,
    /// The element bytes (tag + length header + body) as they sit in the source.
    pub encoded: &'a [u8],
    /// The content bytes (no tag/length).
    pub body: &'a [u8],
}

/// A byte cursor over DER elements.
pub(crate) struct DerCursor<'a> {
    rest: &'a [u8],
}

impl<'a> DerCursor<'a> {
    pub fn new(src: &'a [u8]) -> Self {
        Self { rest: src }
    }

    /// Parsed size of a DER length field: `(header_len, payload_len)`.
    fn der_len(rest: &[u8]) -> Option<(usize, usize)> {
        let first = *rest.first()?;
        if first & 0x80 == 0 {
            return Some((1, first as usize));
        }
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 {
            return None;
        }
        let mut v = 0usize;
        for byte in rest.iter().take(1 + n).skip(1) {
            v = (v << 8) | *byte as usize;
        }
        Some((1 + n, v))
    }

    /// Take the next element, advancing the cursor.
    pub fn next(&mut self) -> Option<DerElem<'a>> {
        let src = self.rest;
        let tag = *src.first()?;
        let (len_hdr, payload) = Self::der_len(src.get(1..)?)?;
        let hdr_total = 1 + len_hdr;
        let end = hdr_total.checked_add(payload)?;
        if src.len() < end {
            return None;
        }
        let elem = DerElem {
            tag,
            encoded: &src[..end],
            body: &src[hdr_total..end],
        };
        assert_eq!(
            elem.encoded.len(),
            hdr_total + payload,
            "a parsed element is exactly header plus payload"
        );
        self.rest = &src[end..];
        Some(elem)
    }

    /// Elements over `elem`'s content (children of a constructed element).
    pub fn children<'b>(&self, elem: &'b DerElem<'a>) -> DerCursor<'b> {
        debug_assert!(
            elem.body.len() <= elem.encoded.len(),
            "a child cursor scans only inside the element's encoding"
        );
        DerCursor::new(elem.body)
    }
}

/// SEQUENCE (constructed, universal tag 0x30).
const TAG_SEQUENCE: u8 = 0x30;
/// BIT STRING (universal tag 0x03, leading unused-bits octet).
const TAG_BIT_STRING: u8 = 0x03;
/// INTEGER (universal tag 0x02).
const TAG_INTEGER: u8 = 0x02;
/// UTCTime (0x17) — validity notBefore/notAfter until 2049.
const TAG_UTCTIME: u8 = 0x17;
/// GeneralizedTime (0x18) — validity years from 2050.
const TAG_GENERALIZEDTIME: u8 = 0x18;
/// Context-specific constructed [0] — the EXPLICIT version element.
const TAG_VERSION_EXPLICIT: u8 = 0xA0;

/// A certificate cut into the three elements `SEQUENCE { TBS, sigAlg, sig }`.
pub(crate) struct CertLayout<'a> {
    /// TBS element encoding (tag+length+body) — the message the issuer signed.
    pub tbs: DerElem<'a>,
    /// SignatureAlgorithm OID content bytes (suite pin).
    pub sig_alg_oid: &'a [u8],
    /// Signature, raw FIPS-204 bytes (BIT STRING, unused-bits octet stripped).
    pub signature: &'a [u8],
}

/// Split the outer certificate into its three elements, with suite checks.
pub(crate) fn split_cert<'a>(cert: &'a [u8]) -> Result<CertLayout<'a>, IdentityError> {
    let mut top = DerCursor::new(cert);
    let outer = top
        .next()
        .ok_or(IdentityError::MalformedDer("empty certificate"))?;
    if outer.tag != TAG_SEQUENCE {
        return Err(IdentityError::MalformedDer("certificate not a SEQUENCE"));
    }
    if !top.rest.is_empty() {
        return Err(IdentityError::MalformedDer(
            "trailing bytes after certificate",
        ));
    }
    let mut inner = DerCursor::new(outer.body);
    let tbs = inner
        .next()
        .ok_or(IdentityError::MalformedDer("missing tbsCertificate"))?;
    if tbs.tag != TAG_SEQUENCE {
        return Err(IdentityError::MalformedDer("tbsCertificate not a SEQUENCE"));
    }
    let alg = inner
        .next()
        .ok_or(IdentityError::MalformedDer("missing signatureAlgorithm"))?;
    let sig = inner
        .next()
        .ok_or(IdentityError::MalformedDer("missing signatureValue"))?;
    if sig.tag != TAG_BIT_STRING || sig.body.is_empty() || sig.body[0] != 0 {
        return Err(IdentityError::MalformedDer(
            "signatureValue not a BIT STRING",
        ));
    }
    if !inner.rest.is_empty() {
        return Err(IdentityError::MalformedDer(
            "extra element in certificate SEQUENCE",
        ));
    }
    if alg.tag != TAG_SEQUENCE {
        return Err(IdentityError::MalformedDer(
            "signatureAlgorithm not a SEQUENCE",
        ));
    }
    let mut alg_children = DerCursor::new(alg.body);
    let oid_elem = alg_children
        .next()
        .ok_or(IdentityError::MalformedDer("missing signature OID"))?;
    if oid_elem.tag != 0x06 {
        return Err(IdentityError::MalformedDer("signature algId is not an OID"));
    }
    let oid = oid_elem.body;
    Ok(CertLayout {
        tbs,
        sig_alg_oid: oid,
        signature: &sig.body[1..], // drop the unused-bits octet
    })
}

/// The raw subject public key (BIT STRING content) of `SEQUENCE { algId, BIT STRING }`.
fn spki_raw<'b>(spki: &DerElem<'b>) -> Result<&'b [u8], IdentityError> {
    if spki.tag != TAG_SEQUENCE {
        return Err(IdentityError::MalformedDer("SPKI not a SEQUENCE"));
    }
    let mut children = DerCursor::new(spki.body);
    let algid = children
        .next()
        .ok_or(IdentityError::MalformedDer("missing SPKI algId"))?;
    let bits = children
        .next()
        .ok_or(IdentityError::MalformedDer("missing SPKI BIT STRING"))?;
    if bits.tag != TAG_BIT_STRING || bits.body.is_empty() || bits.body[0] != 0 {
        return Err(IdentityError::MalformedDer("SPKI not a BIT STRING"));
    }
    if !children.rest.is_empty() {
        return Err(IdentityError::MalformedDer("extra element in SPKI"));
    }
    let _ = algid;
    Ok(&bits.body[1..])
}

/// The SPKI algId OID content bytes.
fn spki_alg_oid<'b>(spki: &DerElem<'b>) -> Result<&'b [u8], IdentityError> {
    debug_assert!(
        !spki.body.is_empty(),
        "an SPKI element that reached the algId walk carries content"
    );
    let mut children = DerCursor::new(spki.body);
    let algid = children
        .next()
        .ok_or(IdentityError::MalformedDer("missing SPKI algId"))?;
    let mut alg_children = DerCursor::new(algid.body);
    Ok(alg_children
        .next()
        .ok_or(IdentityError::MalformedDer("missing SPKI OID"))?
        .body)
}

/// The RFC 5280 fields daf-crypto re-verifies, taken from the TBS.
pub(crate) struct TbsRfc5280<'a> {
    /// Issuer Name element encoding (byte-compared against the CA subject).
    pub issuer_encoded: &'a [u8],
    /// Subject Name element encoding.
    pub subject_encoded: &'a [u8],
    /// Raw subject public key (BIT STRING content bits).
    pub spki_raw: &'a [u8],
    /// SPKI algorithm OID content (suite pin).
    pub spki_alg_oid: &'a [u8],
    /// `(not_before, not_after)` in unix seconds.
    pub validity: (u64, u64),
    /// basicConstraints cA flag (`None` when the extension is absent).
    pub is_ca: Option<bool>,
    /// keyUsage keyCertSign bit (`None` when the extension is absent).
    pub key_cert_sign: Option<bool>,
}

/// The RFC 5280 fields daf-crypto re-verifies, taken from the TBS.
pub(crate) fn tbs_rfc5280<'b>(tbs: &DerElem<'b>) -> Result<TbsRfc5280<'b>, IdentityError> {
    let mut tbs_cursor = DerCursor::new(tbs.body);
    // TBSCertificate ::= [0] version EXPLICIT, serialNumber, signature, issuer,
    //                     validity, subject, subjectPublicKeyInfo, ...
    // rcgen always emits the v3 [0] element; tolerate its absence for v1.
    let first = tbs_cursor
        .next()
        .ok_or(IdentityError::MalformedDer("empty TBSCertificate"))?;
    let serial = if first.tag == TAG_VERSION_EXPLICIT {
        tbs_cursor
            .next()
            .ok_or(IdentityError::MalformedDer("missing serial"))?
    } else {
        first
    };
    let sig = tbs_cursor
        .next()
        .ok_or(IdentityError::MalformedDer("missing TBS signature"))?;
    let issuer = tbs_cursor
        .next()
        .ok_or(IdentityError::MalformedDer("missing issuer"))?;
    let validity = tbs_cursor
        .next()
        .ok_or(IdentityError::MalformedDer("missing validity"))?;
    let subject = tbs_cursor
        .next()
        .ok_or(IdentityError::MalformedDer("missing subject"))?;
    let spki = tbs_cursor
        .next()
        .ok_or(IdentityError::MalformedDer("missing SPKI"))?;
    if serial.tag != TAG_INTEGER {
        return Err(IdentityError::MalformedDer("serial not an INTEGER"));
    }
    if !(sig.tag == TAG_SEQUENCE
        && issuer.tag == TAG_SEQUENCE
        && validity.tag == TAG_SEQUENCE
        && subject.tag == TAG_SEQUENCE
        && spki.tag == TAG_SEQUENCE)
    {
        return Err(IdentityError::MalformedDer(
            "unexpected TBSCertificate shape",
        ));
    }
    let mut times = DerCursor::new(validity.body);
    let not_before = parse_time(
        &times
            .next()
            .ok_or(IdentityError::MalformedDer("missing notBefore"))?,
    )?;
    let not_after = parse_time(
        &times
            .next()
            .ok_or(IdentityError::MalformedDer("missing notAfter"))?,
    )?;
    // Optional [1]/[2] unique identifiers, then [3] extensions. Unknown
    // trailing elements are refused; extension values for
    // basicConstraints (2.5.29.19) and keyUsage (2.5.29.15) are read so
    // chain verification can require a real CA, not any leaf that can sign.
    let mut is_ca = None;
    let mut key_cert_sign = None;
    while let Some(elem) = tbs_cursor.next() {
        match elem.tag {
            0x81 | 0x82 => {}
            0xA3 => {
                let mut ext_cursor = DerCursor::new(elem.body);
                let extensions = ext_cursor
                    .next()
                    .ok_or(IdentityError::MalformedDer("missing extensions SEQUENCE"))?;
                if extensions.tag != TAG_SEQUENCE || !ext_cursor.rest.is_empty() {
                    return Err(IdentityError::MalformedDer("bad extensions shape"));
                }
                let mut rows = DerCursor::new(extensions.body);
                while let Some(row) = rows.next() {
                    if row.tag != TAG_SEQUENCE {
                        return Err(IdentityError::MalformedDer("bad extension shape"));
                    }
                    let mut parts = DerCursor::new(row.body);
                    let oid = parts
                        .next()
                        .ok_or(IdentityError::MalformedDer("extension missing OID"))?;
                    if oid.tag != 0x06 {
                        return Err(IdentityError::MalformedDer("extension id not an OID"));
                    }
                    let mut value = parts
                        .next()
                        .ok_or(IdentityError::MalformedDer("extension missing value"))?;
                    if value.tag == 0x01 {
                        // critical BOOLEAN, then the OCTET STRING value
                        value = parts
                            .next()
                            .ok_or(IdentityError::MalformedDer("extension missing value"))?;
                    }
                    if value.tag != 0x04 || !parts.rest.is_empty() {
                        return Err(IdentityError::MalformedDer("bad extension value shape"));
                    }
                    match oid.body {
                        // 2.5.29.19 basicConstraints: SEQUENCE { BOOLEAN cA DEFAULT FALSE, ... }
                        [0x55, 0x1D, 0x13] => {
                            let mut inner = DerCursor::new(value.body);
                            let seq = inner
                                .next()
                                .ok_or(IdentityError::MalformedDer("bad basicConstraints"))?;
                            if seq.tag != TAG_SEQUENCE || !inner.rest.is_empty() {
                                return Err(IdentityError::MalformedDer("bad basicConstraints"));
                            }
                            let mut fields = DerCursor::new(seq.body);
                            is_ca = Some(match fields.next() {
                                Some(flag) if flag.tag == 0x01 => {
                                    flag.body.first().is_some_and(|b| *b != 0)
                                }
                                _ => false,
                            });
                        }
                        // 2.5.29.15 keyUsage: BIT STRING; keyCertSign is bit 5.
                        [0x55, 0x1D, 0x0F] => {
                            let mut inner = DerCursor::new(value.body);
                            let bits = inner
                                .next()
                                .ok_or(IdentityError::MalformedDer("bad keyUsage"))?;
                            if bits.tag != TAG_BIT_STRING
                                || bits.body.len() < 2
                                || !inner.rest.is_empty()
                            {
                                return Err(IdentityError::MalformedDer("bad keyUsage"));
                            }
                            key_cert_sign = Some(bits.body[1] & 0b0000_0100 != 0);
                        }
                        _ => {}
                    }
                }
            }
            _ => {
                return Err(IdentityError::MalformedDer(
                    "unexpected trailing TBSCertificate element",
                ));
            }
        }
    }
    Ok(TbsRfc5280 {
        issuer_encoded: issuer.encoded,
        subject_encoded: subject.encoded,
        spki_raw: spki_raw(&spki)?,
        spki_alg_oid: spki_alg_oid(&spki)?,
        validity: (not_before, not_after),
        is_ca,
        key_cert_sign,
    })
}

/// validity window of a certificate: `(not_before, not_after)` in unix seconds.
pub(crate) fn validity_window(cert: &[u8]) -> Result<(u64, u64), IdentityError> {
    let layout = split_cert(cert)?;
    Ok(tbs_rfc5280(&layout.tbs)?.validity)
}

/// Parse one `Time` element (UTCTime or GeneralizedTime, seconds + `Z`) to
/// unix seconds. Only zero-offset `Z` stamps are produced by rcgen here.
fn parse_time(elem: &DerElem<'_>) -> Result<u64, IdentityError> {
    let ascii = match elem.tag {
        TAG_UTCTIME => elem.body,
        TAG_GENERALIZEDTIME => elem.body,
        _ => {
            return Err(IdentityError::MalformedDer(
                "validity not UTCTime/GeneralizedTime",
            ));
        }
    };
    let text =
        std::str::from_utf8(ascii).map_err(|_| IdentityError::MalformedDer("time not ASCII"))?;
    let digits: Vec<char> = text.chars().collect();
    let is_utc = elem.tag == TAG_UTCTIME;
    let (year, mut idx) = if is_utc {
        if digits.len() < 10 {
            return Err(IdentityError::MalformedDer("UTCTime too short"));
        }
        let yy = two(&digits, 0)?;
        (if yy < 50 { 2000 + yy } else { 1900 + yy }, 2)
    } else {
        if digits.len() < 13 {
            return Err(IdentityError::MalformedDer("GeneralizedTime too short"));
        }
        (four(&digits, 0)?, 4)
    };
    idx += 2; // month
    let month = two(&digits, idx - 2)?;
    idx += 2; // day
    let day = two(&digits, idx - 2)?;
    idx += 2; // hour
    let hour = two(&digits, idx - 2)?;
    idx += 2; // minute
    let minute = two(&digits, idx - 2)?;
    idx += 2; // second
    let second = two(&digits, idx - 2)?;
    // Exact shape only: `YYMMDDHHMMSSZ` / `YYYYMMDDHHMMSSZ`. A numeric
    // offset or any trailing garbage is refused, never silently read as
    // UTC.
    let want_len = if is_utc { 13 } else { 15 };
    if digits.len() != want_len || digits.last() != Some(&'Z') {
        return Err(IdentityError::MalformedDer("validity not exact Z form"));
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    if month == 0
        || month > 12
        || day == 0
        || day > days_in_month
        || hour > 23
        || minute > 59
        || second > 60
    {
        return Err(IdentityError::MalformedDer("validity out of range"));
    }
    let (year_i, month_i, day_i) = (year as i64, month as i64, day as i64);
    // days since civil epoch (Howard Hinnant's days_from_civil)
    let shifted = if month_i <= 2 { year_i - 1 } else { year_i };
    let era = if shifted >= 0 { shifted } else { shifted - 399 } / 400;
    let yoe = shifted - era * 400;
    let mp = (month_i + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day_i - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let secs = days * 86400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64;
    u64::try_from(secs).map_err(|_| IdentityError::MalformedDer("validity before 1970"))
}

fn two(d: &[char], at: usize) -> Result<u32, IdentityError> {
    let hi = d.get(at).and_then(|c| c.to_digit(10));
    let lo = d.get(at + 1).and_then(|c| c.to_digit(10));
    match (hi, lo) {
        (Some(a), Some(b)) => Ok(a * 10 + b),
        _ => Err(IdentityError::MalformedDer("non-numeric time digits")),
    }
}

fn four(d: &[char], at: usize) -> Result<u32, IdentityError> {
    let m = two(d, at)?;
    let l = two(d, at + 2)?;
    let year = m * 100 + l;
    debug_assert!(year < 10_000, "a four-digit year stays inside four digits");
    Ok(year)
}
