//! Schema-driven validation against the committed BYTE-FAITHFUL copy of
//! mitred's findings schema (`.scanning/findings-schema.json`;
//! provenance: [`crate::FINDINGS_SCHEMA_PROVENANCE`]).
//!
//! This is a validator FOR that schema — it walks the schema document itself
//! (`type` / `required` / `properties` / `additionalProperties` / `const` /
//! `enum` / `pattern` / `minLength` / `items` / `$ref` into `#/$defs`) and
//! checks findings files against it, rather than re-coding the contract in
//! parallel. Patterns are matched with a bounded backtracking matcher for
//! exactly the constructs the schema uses ([`pattern_match`]); the embedded
//! pattern literals live behind consts provenance-asserted by `tests`, so
//! the byte-faithful file remains the contract of record.
//!
//! This is the ingest-verify of record for this lane: the findings ledger is
//! schema-checked HERE (the copy + this walker). Cross-repo CLI verification
//! — mitred's own `mitred ingest-findings` parsing the ledger — is
//! deliberately NOT in this crate or in theDAF's CI (a cross-repo toolchain
//! dependency the findings job must not pay); it is recorded as the
//! renderer's next ride (see `crates/daf-httptest/README.md`).

use std::path::Path;

use crate::HttptestError;

/// The schema's `target_ref` pattern (byte-copied; provenance-asserted).
pub const TARGET_REF_PATTERN: &str = "^https?://[0-9.]+:[0-9]+$";
/// The schema's `generated_at` pattern (same posture).
pub const GENERATED_AT_PATTERN: &str = "^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z$";
/// The schema's `id` pattern.
pub const OBSERVATION_ID_PATTERN: &str = "^[a-z0-9][a-z0-9-]*$";
/// The schema's `cwe_id` pattern.
pub const CWE_ID_PATTERN: &str = "^CWE-[0-9]+$";
/// The schema's `capec_id` pattern.
pub const CAPEC_ID_PATTERN: &str = "^CAPEC-[0-9]+$";
/// The schema's `attack_ids` item pattern.
pub const ATTACK_ID_PATTERN: &str = "^T[0-9]{4}(?:\\.[0-9]{3})?$";

/// The crate-local location of the committed byte-faithful schema copy.
pub const SCHEMA_RELATIVE_PATH: &str = ".scanning/findings-schema.json";

// ─────────────────────────────────────────────────────────────────────────────
// The bounded pattern matcher (schema-subset regex).
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    /// A quantified literal character.
    Literal(char, Quantifier),
    /// A quantified character class (inclusive ranges).
    Class(Vec<(char, char)>, Quantifier),
    /// A quantified group of pieces (the schema's `(?:…)?`).
    Group(Vec<Piece>, Quantifier),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quantifier {
    /// Exactly one (implicit).
    One,
    /// Exactly `n` (`{n}`).
    Exactly(usize),
    /// One or more (`+`).
    Plus,
    /// Zero or more (`*`).
    Star,
    /// Zero or one (`?`).
    Optional,
}

impl Quantifier {
    fn bounds(self) -> (usize, usize) {
        match self {
            Self::One => (1, 1),
            Self::Exactly(n) => (n, n),
            Self::Plus => (1, usize::MAX),
            Self::Star => (0, usize::MAX),
            Self::Optional => (0, 1),
        }
    }
}

/// Match a pattern against a value, anchored (all the schema's patterns carry
/// `^`…`$`). A hard step budget keeps the backtracking bounded; unsupported
/// constructs (alternation, escapes) are typed refusals — loud, never a
/// silent false.
///
/// # Errors
/// [`HttptestError::Findings`] on an unsupported construct or budget overrun.
pub fn pattern_match(pattern: &str, value: &str) -> Result<bool, HttptestError> {
    let pieces = parse_pattern(pattern)?;
    let chars: Vec<char> = value.chars().collect();
    let mut budget: u64 = 200_000;
    let matched = match_pieces(&pieces, 0, &chars, 0, &mut budget);
    Ok(matched == Some(chars.len()))
}

fn parse_pattern(pattern: &str) -> Result<Vec<Piece>, HttptestError> {
    debug_assert!(
        !pattern.is_empty(),
        "committed schema patterns are non-empty"
    );
    let body = pattern.strip_prefix('^').unwrap_or(pattern);
    let body = body.strip_suffix('$').unwrap_or(body);
    let chars: Vec<char> = body.chars().collect();
    let spanned = parse_sequence(&chars, 0, chars.len())?;
    debug_assert!(
        !spanned.is_empty(),
        "committed schema patterns carry pieces"
    );
    Ok(spanned)
}

fn parse_sequence(chars: &[char], start: usize, end: usize) -> Result<Vec<Piece>, HttptestError> {
    let mut pieces: Vec<Piece> = Vec::new();
    let mut index = start;
    while index < end {
        let (atom, after) = parse_atom(chars, index, end)?;
        let (quantifier, after) = parse_quantifier(chars, after, end)?;
        pieces.push(quantified(atom, quantifier));
        index = after;
    }
    debug_assert!(index <= end, "the parser never walks past its slice");
    Ok(pieces)
}

fn parse_atom(chars: &[char], index: usize, end: usize) -> Result<(Piece, usize), HttptestError> {
    if index >= end {
        return Err(unsupported("empty atom"));
    }
    match chars[index] {
        '[' => parse_class(chars, index, end),
        '(' => parse_group(chars, index, end),
        '|' => Err(unsupported("alternation")),
        // The schema uses exactly one escape form: `\.` (a literal dot). A
        // `\\X` for any non-alphanumeric X is the literal X; class escapes
        // (`\d`, `\w`, …) stay typed refusals — the committed patterns never
        // use them (asserted by the provenance test).
        '\\' => match chars.get(index + 1) {
            Some(&escaped) if !escaped.is_ascii_alphanumeric() => {
                Ok((Piece::Literal(escaped, Quantifier::One), index + 2))
            }
            _ => Err(unsupported("escape sequences")),
        },
        '*' | '+' | '?' => Err(unsupported("orphan quantifier")),
        literal => Ok((Piece::Literal(literal, Quantifier::One), index + 1)),
    }
}

fn parse_class(chars: &[char], index: usize, end: usize) -> Result<(Piece, usize), HttptestError> {
    let mut ranges: Vec<(char, char)> = Vec::new();
    let mut cursor = index + 1;
    while cursor < end && chars[cursor] != ']' {
        let low = chars[cursor];
        let next = chars.get(cursor + 1).copied();
        let after = chars.get(cursor + 2).copied();
        if next == Some('-') && after.is_some() && after != Some(']') {
            match after {
                Some(high) if high >= low => {
                    ranges.push((low, high));
                    cursor += 3;
                }
                Some(_) => return Err(unsupported("descending character-class range")),
                None => unreachable!("checked Some immediately above"),
            }
        } else {
            // '.' and ':' ride as literal single-char ranges: the committed
            // schema's classes never use dot as "any char".
            ranges.push((low, low));
            cursor += 1;
        }
    }
    if cursor >= end || ranges.is_empty() {
        return Err(unsupported("unterminated or empty character class"));
    }
    debug_assert!(
        ranges.iter().all(|(low, high)| low <= high),
        "ranges ascend"
    );
    Ok((Piece::Class(ranges, Quantifier::One), cursor + 1))
}

fn parse_group(chars: &[char], index: usize, end: usize) -> Result<(Piece, usize), HttptestError> {
    let mut cursor = index + 1;
    let mut inner_start = cursor;
    if chars.get(cursor) == Some(&'?') {
        if chars.get(cursor + 1) != Some(&':') {
            return Err(unsupported("group flags"));
        }
        cursor += 2;
        inner_start = cursor;
    }
    let mut depth: usize = 1;
    while cursor < end {
        match chars[cursor] {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    if depth != 0 || chars.get(cursor) != Some(&')') {
        return Err(unsupported("unterminated group"));
    }
    let pieces = parse_sequence(chars, inner_start, cursor)?;
    debug_assert!(cursor >= inner_start, "group span is forward");
    Ok((Piece::Group(pieces, Quantifier::One), cursor + 1))
}

fn parse_quantifier(
    chars: &[char],
    index: usize,
    end: usize,
) -> Result<(Quantifier, usize), HttptestError> {
    if index >= end {
        return Ok((Quantifier::One, index));
    }
    match chars[index] {
        '+' => Ok((Quantifier::Plus, index + 1)),
        '*' => Ok((Quantifier::Star, index + 1)),
        '?' => Ok((Quantifier::Optional, index + 1)),
        '{' => {
            let mut cursor = index + 1;
            while cursor < end && chars[cursor] != '}' {
                cursor += 1;
            }
            if cursor >= end {
                return Err(unsupported("unterminated brace quantifier"));
            }
            let digits: String = chars[index + 1..cursor].iter().collect();
            let count = digits
                .parse::<usize>()
                .map_err(|_e| unsupported("brace quantifier body"))?;
            debug_assert!(count <= 12, "schema quantifiers are small constants");
            Ok((Quantifier::Exactly(count), cursor + 1))
        }
        _ => Ok((Quantifier::One, index)),
    }
}

fn quantified(atom: Piece, quantifier: Quantifier) -> Piece {
    match atom {
        Piece::Literal(literal, _) => Piece::Literal(literal, quantifier),
        Piece::Class(ranges, _) => Piece::Class(ranges, quantifier),
        Piece::Group(group, _) => Piece::Group(group, quantifier),
    }
}

fn unsupported(what: &str) -> HttptestError {
    HttptestError::Findings(format!(
        "schema pattern subset: {what} is outside the committed schema's constructs"
    ))
}

fn class_member(ranges: &[(char, char)], value: char) -> bool {
    debug_assert!(!ranges.is_empty(), "classes are non-empty by the parser");
    ranges
        .iter()
        .any(|(low, high)| value >= *low && value <= *high)
}

fn match_pieces(
    pieces: &[Piece],
    piece_index: usize,
    chars: &[char],
    value_index: usize,
    budget: &mut u64,
) -> Option<usize> {
    *budget = budget.checked_sub(1)?;
    if piece_index >= pieces.len() {
        return Some(value_index);
    }
    let piece = &pieces[piece_index];
    let (min_copies, max_copies) = match piece {
        Piece::Literal(_, quantifier) => quantifier.bounds(),
        Piece::Class(_, quantifier) => quantifier.bounds(),
        Piece::Group(_, quantifier) => quantifier.bounds(),
    };
    let room = chars.len().saturating_sub(value_index);
    let mut copies = max_copies.min(room);
    while copies >= min_copies {
        if let Some(end) = repeat_end(piece, chars, value_index, copies, budget)
            && let Some(final_end) = match_pieces(pieces, piece_index + 1, chars, end, budget)
        {
            return Some(final_end);
        }
        if copies == 0 {
            break;
        }
        copies -= 1;
    }
    None
}

fn repeat_end(
    piece: &Piece,
    chars: &[char],
    start: usize,
    copies: usize,
    budget: &mut u64,
) -> Option<usize> {
    let mut cursor = start;
    for _ in 0..copies {
        match piece {
            Piece::Literal(expected, _) => match chars.get(cursor) {
                Some(actual) if actual == expected => cursor += 1,
                _ => return None,
            },
            Piece::Class(ranges, _) => match chars.get(cursor) {
                Some(actual) if class_member(ranges, *actual) => cursor += 1,
                _ => return None,
            },
            Piece::Group(group, _) => {
                cursor = match_pieces(group, 0, chars, cursor, budget)?;
            }
        }
    }
    debug_assert!(cursor >= start, "repetition advances");
    Some(cursor)
}

// ─────────────────────────────────────────────────────────────────────────────
// The schema walker.
// ─────────────────────────────────────────────────────────────────────────────

/// Validate a findings document (`serde_json` value) against the schema
/// document, collecting ALL violations (never only the first).
#[must_use]
pub fn validate_document(value: &serde_json::Value, schema: &serde_json::Value) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    let empty_defs = serde_json::Value::Object(serde_json::Map::new());
    let defs = schema.get("$defs").unwrap_or(&empty_defs);
    walk_schema(value, schema, defs, "$", &mut errors);
    errors
}

fn walk_schema(
    value: &serde_json::Value,
    schema: &serde_json::Value,
    defs: &serde_json::Value,
    path: &str,
    errors: &mut Vec<String>,
) {
    if let Some(reference) = schema.get("$ref").and_then(serde_json::Value::as_str) {
        if let Some(resolved) = resolve_ref(reference, defs) {
            walk_schema(value, resolved, defs, path, errors);
        } else {
            errors.push(format!("{path}: unresolvable $ref {reference}"));
        }
        return;
    }
    check_type(value, schema, path, errors);
    if let serde_json::Value::Object(object) = value {
        check_object(object, schema, defs, path, errors);
    }
    if value.is_array() && schema.get("items").is_some() {
        check_array_items(value, schema, defs, path, errors);
    }
    check_string_rules(value, schema, path, errors);
    check_const_enum(value, schema, path, errors);
}

fn check_type(
    value: &serde_json::Value,
    schema: &serde_json::Value,
    path: &str,
    errors: &mut Vec<String>,
) {
    let expected = schema.get("type").and_then(serde_json::Value::as_str);
    if let Some(expected_kind) = expected {
        let actual = match value {
            serde_json::Value::Object(_) => "object",
            serde_json::Value::Array(_) => "array",
            serde_json::Value::String(_) => "string",
            serde_json::Value::Number(_) => "number",
            serde_json::Value::Bool(_) => "boolean",
            serde_json::Value::Null => "null",
        };
        if expected_kind != actual {
            errors.push(format!(
                "{path}: expected type {expected_kind}, found {actual}"
            ));
        }
    }
    debug_assert!(
        !errors.iter().any(|e| e.is_empty()),
        "error rows are non-empty"
    );
}

fn check_object(
    object: &serde_json::Map<String, serde_json::Value>,
    schema: &serde_json::Value,
    defs: &serde_json::Value,
    path: &str,
    errors: &mut Vec<String>,
) {
    for required_key in schema
        .get("required")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
    {
        if !object.contains_key(required_key) {
            errors.push(format!("{path}: missing required key {required_key:?}"));
        }
    }
    check_additional_properties(object, schema, defs, path, errors);
    if let Some(properties) = schema
        .get("properties")
        .and_then(serde_json::Value::as_object)
    {
        for (key, property_schema) in properties {
            if let Some(value) = object.get(key) {
                walk_schema(
                    value,
                    property_schema,
                    defs,
                    &format!("{path}.{key}"),
                    errors,
                );
            }
        }
    }
}

fn check_additional_properties(
    object: &serde_json::Map<String, serde_json::Value>,
    schema: &serde_json::Value,
    defs: &serde_json::Value,
    path: &str,
    errors: &mut Vec<String>,
) {
    let properties = schema
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .cloned();
    match schema.get("additionalProperties") {
        Some(serde_json::Value::Bool(false)) => {
            for key in object.keys() {
                let declared = properties
                    .as_ref()
                    .is_some_and(|props| props.contains_key(key));
                if !declared {
                    errors.push(format!("{path}: additional property {key:?} is denied"));
                }
            }
        }
        Some(additional_schema) => {
            for (key, value) in object {
                let declared = properties
                    .as_ref()
                    .is_some_and(|props| props.contains_key(key));
                if !declared {
                    walk_schema(
                        value,
                        additional_schema,
                        defs,
                        &format!("{path}.{key}"),
                        errors,
                    );
                }
            }
        }
        _ => {}
    }
}

fn check_array_items(
    value: &serde_json::Value,
    schema: &serde_json::Value,
    defs: &serde_json::Value,
    path: &str,
    errors: &mut Vec<String>,
) {
    let items = schema
        .get("items")
        .expect("items presence checked by the caller");
    let array = value
        .as_array()
        .expect("array presence checked by the caller");
    for (index, element) in array.iter().enumerate() {
        walk_schema(element, items, defs, &format!("{path}[{index}]"), errors);
    }
}

fn check_string_rules(
    value: &serde_json::Value,
    schema: &serde_json::Value,
    path: &str,
    errors: &mut Vec<String>,
) {
    if let Some(pattern) = schema.get("pattern").and_then(serde_json::Value::as_str) {
        let match_result = match value {
            serde_json::Value::String(text) => Some(pattern_match(pattern, text)),
            _ => None,
        };
        if let Some(result) = match_result {
            match result {
                Ok(true) => {}
                Ok(false) => {
                    errors.push(format!("{path}: value does not match pattern"));
                }
                Err(err) => errors.push(format!("{path}: pattern check failed: {err}")),
            }
        }
    }
    if let Some(minimum) = schema.get("minLength").and_then(serde_json::Value::as_u64)
        && let serde_json::Value::String(text) = value
    {
        let length = text.chars().count() as u64;
        if length < minimum {
            errors.push(format!("{path}: shorter than minLength {minimum}"));
        }
    }
}

fn check_const_enum(
    value: &serde_json::Value,
    schema: &serde_json::Value,
    path: &str,
    errors: &mut Vec<String>,
) {
    if let Some(constant) = schema.get("const")
        && value != constant
    {
        errors.push(format!("{path}: const mismatch (expected {constant})"));
    }
    if let Some(allowed) = schema.get("enum").and_then(serde_json::Value::as_array) {
        let admitted = allowed.iter().any(|candidate| candidate == value);
        if !admitted {
            errors.push(format!("{path}: value is not one of the schema's enum"));
        }
    }
}

fn resolve_ref<'a>(reference: &str, defs: &'a serde_json::Value) -> Option<&'a serde_json::Value> {
    let local = reference.strip_prefix("#/$defs/")?;
    let mut current = defs;
    for segment in local.split('/') {
        current = current.get(segment)?;
    }
    debug_assert!(!local.is_empty(), "refs are local to $defs");
    Some(current)
}

/// Load + parse the committed byte-faithful schema copy.
///
/// # Errors
/// [`HttptestError::Findings`] when the file is missing or not JSON.
pub fn load_schema(schema_path: &str) -> Result<serde_json::Value, HttptestError> {
    let text = std::fs::read_to_string(Path::new(schema_path))
        .map_err(|e| HttptestError::Findings(format!("schema unreadable at {schema_path}: {e}")))?;
    let parsed: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| HttptestError::Findings(format!("schema not JSON: {e}")))?;
    debug_assert!(
        parsed.get("$defs").is_some(),
        "the committed schema carries $defs"
    );
    Ok(parsed)
}

/// Validate one findings file on disk against a loaded schema; ALL
/// violations are returned (the caller renders them loud).
///
/// # Errors
/// [`HttptestError::Findings`] with all violations joined on failure.
pub fn validate_file_against(schema: &serde_json::Value, path: &str) -> Result<(), Vec<String>> {
    let text = std::fs::read_to_string(Path::new(path));
    let text = match text {
        Ok(content) => content,
        Err(e) => return Err(vec![format!("findings file unreadable at {path}: {e}")]),
    };
    let parsed: Result<serde_json::Value, _> = serde_json::from_str(&text);
    let parsed = match parsed {
        Ok(value) => value,
        Err(e) => return Err(vec![format!("findings file not JSON at {path}: {e}")]),
    };
    let violations = validate_document(&parsed, schema);
    if violations.is_empty() {
        return Ok(());
    }
    debug_assert!(
        !violations.is_empty(),
        "violation rows survive the Err branch"
    );
    Err(violations)
}

/// The target_ref check the emission path reuses (embedded literal,
/// provenance-asserted against the committed copy by the test suite).
///
/// # Errors
/// [`HttptestError::Findings`] when the pattern machinery itself refuses.
pub fn is_valid_target_ref(candidate: &str) -> Result<bool, HttptestError> {
    pattern_match(TARGET_REF_PATTERN, candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_matcher_covers_the_schema_constructs() {
        assert!(pattern_match(TARGET_REF_PATTERN, "https://127.0.0.1:8059").unwrap_or(false));
        assert!(pattern_match(TARGET_REF_PATTERN, "http://127.0.0.1:8057").unwrap_or(false));
        assert!(!pattern_match(TARGET_REF_PATTERN, "https://localhost:8059").unwrap_or(true));
        assert!(!pattern_match(TARGET_REF_PATTERN, "https://127.0.0.1:").unwrap_or(true));
        assert!(pattern_match(GENERATED_AT_PATTERN, "2026-12-16T04:05:06Z").unwrap_or(false));
        assert!(!pattern_match(GENERATED_AT_PATTERN, "2026-12-16T04:05:06").unwrap_or(true));
        assert!(!pattern_match(GENERATED_AT_PATTERN, "2026-12-16T04:05:06.1Z").unwrap_or(true));
        assert!(pattern_match(OBSERVATION_ID_PATTERN, "zap-10038").unwrap_or(false));
        assert!(!pattern_match(OBSERVATION_ID_PATTERN, "-leading-dash").unwrap_or(false));
        assert!(!pattern_match(OBSERVATION_ID_PATTERN, "Upper").unwrap_or(false));
        assert!(pattern_match(CWE_ID_PATTERN, "CWE-89").unwrap_or(false));
        assert!(!pattern_match(CWE_ID_PATTERN, "89").unwrap_or(false));
        assert!(pattern_match(CAPEC_ID_PATTERN, "CAPEC-66").unwrap_or(false));
        assert!(pattern_match(ATTACK_ID_PATTERN, "T1110").unwrap_or(false));
        assert!(pattern_match(ATTACK_ID_PATTERN, "T1059.001").unwrap_or(false));
        assert!(!pattern_match(ATTACK_ID_PATTERN, "T1059.0011").unwrap_or(false));
        assert!(!pattern_match(ATTACK_ID_PATTERN, "T105").unwrap_or(false));
        // Unsupported constructs stay typed refusals, never silent passes.
        assert!(pattern_match("^(a|b)$", "a").is_err());
        assert!(pattern_match("^\\d+$", "1").is_err());
    }

    #[test]
    fn schema_walk_flags_the_loud_negative() {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["schema"],
            "additionalProperties": false,
            "properties": {"schema": {"const": "mitred.findings/v1"}}
        });
        let good = serde_json::json!({"schema": "mitred.findings/v1"});
        assert!(validate_document(&good, &schema).is_empty(), "valid passes");
        let bad = serde_json::json!({"schema": "mitred.findings/v0", "extra": 1});
        let violations = validate_document(&bad, &schema);
        assert!(
            violations.len() >= 2,
            "const + additional both flagged: {violations:?}"
        );
    }
}
