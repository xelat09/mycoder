//! text_tools — pure implementations of the ⌘. quick tools (Base64 / URL / JSON / JWT /
//! Regex / Timestamp).
//!
//! No GPUI, no state: every operation is a function of the input text (and tool options), so
//! [`tool_modal::ToolModal`] only renders the [`Result`] and all unit tests run without a
//! window. Error strings are user-facing technical messages (they quote positions and byte
//! values, so they stay raw English like `serde_json`'s own errors); labels go through i18n.

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use std::ops::Range;

// ── Base64 ──

/// Base64 encode (standard alphabet, padded).
pub(crate) fn base64_encode(text: &str) -> String {
    STANDARD.encode(text.as_bytes())
}

/// Base64 decode: accepts the standard and URL-safe alphabets, ignores ASCII whitespace and
/// tolerates missing padding. Decoded bytes must be valid UTF-8 (this is a text tool).
pub(crate) fn base64_decode(text: &str) -> Result<String, String> {
    // Normalize to the standard alphabet, then pad to a multiple of 4 so `=` can be omitted.
    let mut input: String = text
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .map(|character| match character {
            '-' => '+',
            '_' => '/',
            character => character,
        })
        .collect();
    match input.len() % 4 {
        0 => {}
        2 => input.push_str("=="),
        3 => input.push('='),
        length => {
            return Err(format!(
                "Invalid Base64 length ({length} characters after removing whitespace — not a multiple of 4)"
            ));
        }
    }
    let bytes = STANDARD
        .decode(input.as_bytes())
        .map_err(|error| format!("Invalid Base64: {error}"))?;
    String::from_utf8(bytes)
        .map_err(|_| "Decoded bytes are not valid UTF-8 (only text can be displayed)".to_string())
}

// ── URL (RFC 3986 component encoding) ──

/// Percent-encode everything outside the RFC 3986 unreserved set `A-Z a-z 0-9 - . _ ~`
/// (space → `%20`; `+` is escaped on encode, and on decode a literal `+` stays `+` — turning
/// `+` into space is form encoding, not URL encoding).
const COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// URL encode (strict RFC 3986 component encoding).
pub(crate) fn url_encode(text: &str) -> String {
    percent_encoding::utf8_percent_encode(text, COMPONENT).to_string()
}

/// URL decode: validates every `%` escape (malformed ones are an error, not pass-through), then
/// requires the result to be valid UTF-8.
pub(crate) fn url_decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut position = 0;
    while position < bytes.len() {
        if bytes[position] == b'%' {
            let escape = text.get(position + 1..position + 3).unwrap_or_default();
            if escape.len() != 2 || !escape.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(format!(
                    "Invalid percent escape at position {position} (expected %XX with two hex digits)"
                ));
            }
            position += 3;
        } else {
            position += 1;
        }
    }
    percent_encoding::percent_decode_str(text)
        .decode_utf8()
        .map_err(|_| "Decoded bytes are not valid UTF-8".to_string())
        .map(|decoded| decoded.into_owned())
}

// ── JSON ──

/// Validate and pretty-print JSON (2-space indent). Key order is preserved (`preserve_order`
/// is enabled in this build by gpui/ACP, so `serde_json` maps keep insertion order).
pub(crate) fn json_format(text: &str) -> Result<String, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    serde_json::to_string_pretty(&value).map_err(|error| error.to_string())
}

/// Validate and minify JSON.
pub(crate) fn json_minify(text: &str) -> Result<String, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    serde_json::to_string(&value).map_err(|error| error.to_string())
}

// ── JWT ──

/// The twelve JOSE algorithms the JWT tool understands (the jwt.io-debugger set). HS* are
/// HMAC; RS*/PS* are RSA; ES* are ECDSA; EdDSA is Ed25519.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JwtAlg {
    Hs256,
    Hs384,
    Hs512,
    Rs256,
    Rs384,
    Rs512,
    Es256,
    Es384,
    Ps256,
    Ps384,
    Ps512,
    EdDsa,
}

impl JwtAlg {
    /// All algorithm chips, in display order.
    pub(crate) const ALL: [Self; 12] = [
        Self::Hs256,
        Self::Hs384,
        Self::Hs512,
        Self::Rs256,
        Self::Rs384,
        Self::Rs512,
        Self::Es256,
        Self::Es384,
        Self::Ps256,
        Self::Ps384,
        Self::Ps512,
        Self::EdDsa,
    ];

    /// The `alg` name as it appears in the JWT header.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Hs256 => "HS256",
            Self::Hs384 => "HS384",
            Self::Hs512 => "HS512",
            Self::Rs256 => "RS256",
            Self::Rs384 => "RS384",
            Self::Rs512 => "RS512",
            Self::Es256 => "ES256",
            Self::Es384 => "ES384",
            Self::Ps256 => "PS256",
            Self::Ps384 => "PS384",
            Self::Ps512 => "PS512",
            Self::EdDsa => "EdDSA",
        }
    }

    /// Parse an `alg` header value (`None` for unknown names).
    pub(crate) fn parse(alg: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|candidate| candidate.as_str() == alg)
    }

    /// HMAC family: signed with a shared secret (the secret field).
    pub(crate) fn is_hmac(self) -> bool {
        matches!(self, Self::Hs256 | Self::Hs384 | Self::Hs512)
    }

    /// The [`jsonwebtoken`] counterpart.
    fn algorithm(self) -> jsonwebtoken::Algorithm {
        match self {
            Self::Hs256 => jsonwebtoken::Algorithm::HS256,
            Self::Hs384 => jsonwebtoken::Algorithm::HS384,
            Self::Hs512 => jsonwebtoken::Algorithm::HS512,
            Self::Rs256 => jsonwebtoken::Algorithm::RS256,
            Self::Rs384 => jsonwebtoken::Algorithm::RS384,
            Self::Rs512 => jsonwebtoken::Algorithm::RS512,
            Self::Es256 => jsonwebtoken::Algorithm::ES256,
            Self::Es384 => jsonwebtoken::Algorithm::ES384,
            Self::Ps256 => jsonwebtoken::Algorithm::PS256,
            Self::Ps384 => jsonwebtoken::Algorithm::PS384,
            Self::Ps512 => jsonwebtoken::Algorithm::PS512,
            Self::EdDsa => jsonwebtoken::Algorithm::EdDSA,
        }
    }
}

/// Decode Base64URL (unpadded, the JWT segment encoding); tolerates padding and whitespace.
fn base64url_decode(segment: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = segment
        .chars()
        .filter(|character| !character.is_ascii_whitespace() && *character != '=')
        .collect();
    URL_SAFE_NO_PAD
        .decode(cleaned.as_bytes())
        .map_err(|error| format!("Invalid Base64URL: {error}"))
}

/// Both key inputs, mirroring jwt.io's debugger panel (the one matching the algorithm is
/// used; the other is ignored). Keys are never persisted — the modal only keeps them in
/// memory.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct JwtKeys<'a> {
    /// HS*: the shared-secret field text ("" = none given).
    pub(crate) secret: &'a str,
    /// jwt.io's "secret is base64 encoded" checkbox: the secret is Base64-decoded into key
    /// bytes before use.
    pub(crate) secret_base64: bool,
    /// RS*/PS*/ES*/EdDSA: the PEM field text ("" = none given). A public key verifies, a
    /// private key also signs.
    pub(crate) pem: &'a str,
}

/// One picked key for a known algorithm (see [`jwt_pick_key`]).
#[derive(Clone, Copy, Debug)]
enum JwtKey<'a> {
    /// HS*: the secret as typed, plus whether it is Base64-encoded.
    Secret { text: &'a str, base64_encoded: bool },
    /// RS*/PS*/ES*/EdDSA: a PEM key.
    Pem(&'a str),
}

/// The key matching the algorithm (HS* → secret, asymmetric → PEM); `None` = nothing given.
fn jwt_pick_key<'a>(alg: JwtAlg, keys: &JwtKeys<'a>) -> Option<JwtKey<'a>> {
    if alg.is_hmac() {
        (!keys.secret.is_empty()).then_some(JwtKey::Secret {
            text: keys.secret,
            base64_encoded: keys.secret_base64,
        })
    } else {
        (!keys.pem.is_empty()).then_some(JwtKey::Pem(keys.pem))
    }
}

/// The shared-secret key bytes: raw text, or Base64-decoded when the chip is on.
fn jwt_secret_bytes(text: &str, base64_encoded: bool) -> Result<Vec<u8>, String> {
    if !base64_encoded {
        return Ok(text.as_bytes().to_vec());
    }
    let cleaned: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    STANDARD
        .decode(cleaned.as_bytes())
        .map_err(|error| format!("The secret is not valid Base64 ({error}) — turn the b64 chip off to use it as raw text"))
}

/// Signature verdict for a decoded token (drives the banner chip).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum JwtSignature {
    /// Verified against the given key.
    Valid,
    /// A key was given and the signature does not match it.
    Invalid,
    /// No key given — the token decodes fine, the signature is simply unchecked.
    NotVerified,
    /// Unsigned token: `alg: none`, or no signature segment at all.
    Unsigned,
    /// The check could not run (unusable PEM, unknown alg, …): why.
    Unverifiable(String),
}

/// exp/nbf time verdict (the second banner chip).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JwtValidity {
    /// No expired / not-yet-valid claim.
    Ok,
    /// `exp` is in the past — seconds ago.
    Expired(i64),
    /// `nbf` is in the future — seconds until it becomes valid.
    NotYetValid(i64),
}

/// Structured result of decoding a token, jwt.io-debugger style: decode as far as
/// possible and report each segment's problem in place instead of hiding the rest (a
/// broken payload still renders the header).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct JwtDecoded {
    /// Pretty header JSON, or that segment's error.
    pub(crate) header: Result<String, String>,
    /// Pretty payload JSON, or that segment's error.
    pub(crate) payload: Result<String, String>,
    /// The header's `alg`, when it is one of the twelve (drives the algorithm chips).
    pub(crate) alg: Option<JwtAlg>,
    /// Signature verdict (the banner).
    pub(crate) signature: JwtSignature,
    /// exp/iat/nbf rendered as dates ("" when the payload has none).
    pub(crate) dates: String,
    /// exp/nbf verdict (the banner).
    pub(crate) validity: JwtValidity,
}

impl JwtDecoded {
    /// Whether either segment failed to decode (the footer shows the first error).
    pub(crate) fn segment_error(&self) -> Option<&str> {
        self.header
            .as_ref()
            .err()
            .or(self.payload.as_ref().err())
            .map(String::as_str)
    }
}

/// Decode a compact JWS token with jwt.io-debugger semantics — as lenient as possible: a
/// `Bearer ` prefix and quoting are stripped, an unsecured 2-segment token is accepted,
/// and a broken segment only breaks its own section. `Err` means the input is not a JWS
/// shape at all. The signature is checked when the matching key is given in `keys`
/// (HS* with a secret, RS*/PS*/ES*/EdDSA with a PEM key); without one it is reported
/// unchecked — decoding itself never depends on the key.
pub(crate) fn jwt_decode(token: &str, keys: &JwtKeys) -> Result<JwtDecoded, String> {
    let token = jwt_clean(token);
    let segments: Vec<&str> = token.split('.').collect();
    match segments.len() {
        2 | 3 => {}
        1 => {
            return Err(
                "Not a JWT: no '.' separator (expected header.payload[.signature])".to_string(),
            )
        }
        5 => {
            return Err(
                "This looks like an encrypted JWE token (5 parts) — only signed JWS tokens can be inspected here"
                    .to_string(),
            )
        }
        count => {
            return Err(format!(
                "Invalid JWT shape: {count} dot-separated segments (expected 2 or 3)"
            ))
        }
    }

    let header_value = jwt_segment_json(segments[0], "Header");
    let payload_value = jwt_segment_json(segments[1], "Payload");
    let pretty = |value: &Result<serde_json::Value, String>| match value {
        Ok(value) => Ok(serde_json::to_string_pretty(value).unwrap_or_default()),
        Err(error) => Err(error.clone()),
    };
    let header = pretty(&header_value);
    let payload = pretty(&payload_value);
    let raw_alg = header_value
        .as_ref()
        .ok()
        .and_then(|header| header.get("alg"))
        .and_then(|value| value.as_str());
    let alg = raw_alg.and_then(JwtAlg::parse);
    let (dates, validity) = payload_value
        .as_ref()
        .map(jwt_date_claims)
        .unwrap_or((String::new(), JwtValidity::Ok));

    let signature = (|| {
        if segments.len() == 2 {
            return JwtSignature::Unsigned;
        }
        let Some(alg) = alg else {
            return match raw_alg {
                // RFC 7515: `alg: none` requires an empty signature.
                Some("none") => match jwt_segment_is_empty(segments[2]) {
                    true => JwtSignature::Unsigned,
                    false => JwtSignature::Invalid,
                },
                Some(other) => JwtSignature::Unverifiable(format!("unknown algorithm {other:?}")),
                None => JwtSignature::Unverifiable(
                    if header.is_err() {
                        "the header is not valid JSON, so the signature cannot be checked"
                    } else {
                        "the header has no alg claim, so the signature cannot be checked"
                    }
                    .to_string(),
                ),
            };
        };
        if payload.is_err() {
            // `jsonwebtoken` deserializes the payload before verifying, so a payload that
            // is not JSON cannot be signature-checked.
            return match jwt_pick_key(alg, keys) {
                Some(_) => JwtSignature::Unverifiable(
                    "the payload is not valid JSON, so the signature cannot be checked".to_string(),
                ),
                None => JwtSignature::NotVerified,
            };
        }
        let Some(key) = jwt_pick_key(alg, keys) else {
            return JwtSignature::NotVerified;
        };
        // A signature that is not even Base64URL cannot match any key.
        if base64url_decode(segments[2]).is_err() {
            return JwtSignature::Invalid;
        }
        // The signature is verified over the canonical `header.payload` form (padding and
        // whitespace inside segments removed).
        let canonical = format!(
            "{}.{}.{}",
            jwt_canonical_segment(segments[0]),
            jwt_canonical_segment(segments[1]),
            jwt_canonical_segment(segments[2])
        );
        jwt_verify(alg, key, &canonical)
    })();

    Ok(JwtDecoded {
        header,
        payload,
        alg,
        signature,
        dates,
        validity,
    })
}

/// Tolerant token cleanup: trim, drop a `Bearer ` scheme prefix, drop surrounding quotes.
fn jwt_clean(token: &str) -> &str {
    let mut text = token.trim();
    // RFC 7235 scheme names are case-insensitive; the 7 bytes are ASCII when they match.
    if text
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer "))
    {
        text = text[7..].trim();
    }
    if let Some(unquoted) = text
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .or_else(|| {
            text.strip_prefix('\'')
                .and_then(|inner| inner.strip_suffix('\''))
        })
    {
        text = unquoted.trim();
    }
    text
}

/// Decode one Base64URL segment to a JSON value.
fn jwt_segment_json(segment: &str, name: &str) -> Result<serde_json::Value, String> {
    let bytes = base64url_decode(segment).map_err(|error| format!("{name} segment: {error}"))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("{name} is not valid JSON: {error}"))
}

/// Whether a segment decodes to zero bytes (only `=`/whitespace). An undecodable segment
/// is not "empty" (it is a malformed signature).
fn jwt_segment_is_empty(segment: &str) -> bool {
    matches!(base64url_decode(segment), Ok(bytes) if bytes.is_empty())
}

/// A segment with `=` padding and whitespace removed (the canonical JWS form).
fn jwt_canonical_segment(segment: &str) -> String {
    segment
        .chars()
        .filter(|character| !character.is_ascii_whitespace() && *character != '=')
        .collect()
}

/// Verify the canonical token with [`jsonwebtoken`], every claim validation off (claims
/// are judged separately in [`jwt_date_claims`], jwt.io style).
fn jwt_verify(alg: JwtAlg, key: JwtKey, token: &str) -> JwtSignature {
    let mut validation = jsonwebtoken::Validation::new(alg.algorithm());
    validation.validate_exp = false;
    validation.validate_nbf = false;
    validation.validate_aud = false;
    validation.leeway = 0;
    validation.required_spec_claims.clear();
    let decoding_key = match key {
        JwtKey::Secret {
            text,
            base64_encoded,
        } => {
            let secret = match jwt_secret_bytes(text, base64_encoded) {
                Ok(secret) => secret,
                Err(error) => return JwtSignature::Unverifiable(error),
            };
            match jsonwebtoken::DecodingKey::from_secret(&secret) {
                Ok(key) => key,
                Err(error) => return JwtSignature::Unverifiable(error.to_string()),
            }
        }
        JwtKey::Pem(pem) => match jwt_decoding_key(alg, pem) {
            Ok(key) => key,
            Err(error) => {
                return JwtSignature::Unverifiable(format!("cannot read the PEM: {error}"))
            }
        },
    };
    match jsonwebtoken::decode::<serde_json::Value>(token, &decoding_key, &validation) {
        Ok(_) => JwtSignature::Valid,
        Err(error) => match error.kind() {
            jsonwebtoken::errors::ErrorKind::InvalidSignature => JwtSignature::Invalid,
            _ => JwtSignature::Unverifiable(format!("{error}")),
        },
    }
}

/// A `DecodingKey` from a PEM for the asymmetric families (public keys verify).
fn jwt_decoding_key(
    alg: JwtAlg,
    pem: &str,
) -> Result<jsonwebtoken::DecodingKey, jsonwebtoken::errors::Error> {
    match alg {
        JwtAlg::Rs256
        | JwtAlg::Rs384
        | JwtAlg::Rs512
        | JwtAlg::Ps256
        | JwtAlg::Ps384
        | JwtAlg::Ps512 => jsonwebtoken::DecodingKey::from_rsa_pem(pem.as_bytes()),
        JwtAlg::Es256 | JwtAlg::Es384 => jsonwebtoken::DecodingKey::from_ec_pem(pem.as_bytes()),
        JwtAlg::EdDsa => jsonwebtoken::DecodingKey::from_ed_pem(pem.as_bytes()),
        _ => unreachable!("HS* tokens verify through the shared-secret key path"),
    }
}

/// Render exp/iat/nbf as ISO dates with relative time, and judge exp/nbf (the verdict
/// next to the signature). Returns ("", `Ok`) when the payload has no readable date claims.
fn jwt_date_claims(payload: &serde_json::Value) -> (String, JwtValidity) {
    const CLAIMS: [&str; 3] = ["exp", "iat", "nbf"];
    let now = chrono::Utc::now().timestamp();
    let mut lines = Vec::new();
    let mut exp = None;
    let mut nbf = None;
    for claim in CLAIMS {
        let Some(value) = payload.get(claim) else {
            continue;
        };
        // Some servers emit these claims as strings.
        let seconds = value
            .as_i64()
            .or_else(|| value.as_str().and_then(|text| text.parse().ok()));
        let Some(seconds) = seconds else { continue };
        match claim {
            "exp" => exp = Some(seconds),
            "nbf" => nbf = Some(seconds),
            _ => {}
        }
        let Some(date) = chrono::DateTime::from_timestamp(seconds, 0) else {
            lines.push(format!("{claim}: {seconds} (out of range)"));
            continue;
        };
        lines.push(format!(
            "{claim}: {} ({})",
            date.format("%Y-%m-%dT%H:%M:%SZ"),
            relative_time(seconds - now)
        ));
    }
    let validity = if let Some(exp) = exp.filter(|exp| *exp < now) {
        JwtValidity::Expired(now - exp)
    } else if let Some(nbf) = nbf.filter(|nbf| *nbf > now) {
        JwtValidity::NotYetValid(nbf - now)
    } else {
        JwtValidity::Ok
    };
    (lines.join("\n"), validity)
}

/// An `EncodingKey` for the picked key: HS* secret bytes (optionally Base64) or a
/// private-key PEM (a public key parses but cannot sign).
fn jwt_encoding_key(alg: JwtAlg, key: JwtKey) -> Result<jsonwebtoken::EncodingKey, String> {
    match key {
        JwtKey::Secret {
            text,
            base64_encoded,
        } => {
            let secret = jwt_secret_bytes(text, base64_encoded)?;
            jsonwebtoken::EncodingKey::from_secret(&secret).map_err(|error| error.to_string())
        }
        JwtKey::Pem(pem) => {
            let key = match alg {
                JwtAlg::Rs256
                | JwtAlg::Rs384
                | JwtAlg::Rs512
                | JwtAlg::Ps256
                | JwtAlg::Ps384
                | JwtAlg::Ps512 => jsonwebtoken::EncodingKey::from_rsa_pem(pem.as_bytes()),
                JwtAlg::Es256 | JwtAlg::Es384 => {
                    jsonwebtoken::EncodingKey::from_ec_pem(pem.as_bytes())
                }
                JwtAlg::EdDsa => jsonwebtoken::EncodingKey::from_ed_pem(pem.as_bytes()),
                _ => {
                    return Err(
                        "HS* tokens are signed with a shared secret, not a PEM key".to_string()
                    )
                }
            };
            key.map_err(|error| {
                format!("Cannot read the private key PEM (a public key cannot sign): {error}")
            })
        }
    }
}

/// Test helper: build a signed token from a payload JSON with the key matching the
/// algorithm in `keys` (HS* secret, or the asymmetric private-key PEM). The header is
/// `{"alg": …, "typ": "JWT"}`. The modal re-encodes through [`jwt_resign`] instead.
#[cfg(test)]
pub(crate) fn jwt_encode(
    payload: &str,
    keys: &JwtKeys,
    algorithm: JwtAlg,
) -> Result<String, String> {
    let payload: serde_json::Value = serde_json::from_str(payload)
        .map_err(|error| format!("Payload is not valid JSON: {error}"))?;
    let Some(key) = jwt_pick_key(algorithm, keys) else {
        return Err(if algorithm.is_hmac() {
            "A secret is required to sign HS* tokens".to_string()
        } else {
            format!(
                "A private key PEM is required to sign {} tokens",
                algorithm.as_str()
            )
        });
    };
    let encoding_key = jwt_encoding_key(algorithm, key)?;
    let header = jsonwebtoken::Header::new(algorithm.algorithm());
    jsonwebtoken::encode(&header, &payload, &encoding_key).map_err(|error| {
        if algorithm.is_hmac() {
            error.to_string()
        } else {
            format!("{error} (the PEM must be a private key to sign)")
        }
    })
}

/// Result of re-encoding an edited header/payload pair (see [`jwt_resign`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JwtSigned {
    /// The compact token (the signature segment is empty when it could not be signed).
    pub(crate) token: String,
    /// Why the token is unsigned (`None` when it was signed, or `alg: none` on purpose).
    pub(crate) error: Option<String>,
}

/// Re-encode an edited header/payload pair: Base64URL the exact text (the token matches
/// what the panes show, formatting and extra header fields included) and sign it when the
/// header names a known algorithm and the matching key is given. Never fails: an invalid
/// header or a missing/unusable key yields an unsigned token plus the reason.
pub(crate) fn jwt_resign(header: &str, payload: &str, keys: &JwtKeys) -> JwtSigned {
    let header = header.trim();
    let payload = payload.trim();
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header),
        URL_SAFE_NO_PAD.encode(payload)
    );
    let unsigned = |error: Option<String>| JwtSigned {
        token: format!("{signing_input}."),
        error,
    };
    let header_value: Result<serde_json::Value, _> = serde_json::from_str(header);
    let raw_alg = header_value
        .as_ref()
        .ok()
        .and_then(|header| header.get("alg"))
        .and_then(|value| value.as_str());
    if raw_alg == Some("none") {
        return unsigned(None);
    }
    let Some(alg) = raw_alg.and_then(JwtAlg::parse) else {
        // Mid-typing JSON or an unknown alg: the token is still re-encoded, just unsigned
        // (the verdict says the signature is not verified).
        return unsigned(None);
    };
    let Some(key) = jwt_pick_key(alg, keys) else {
        return unsigned(None);
    };
    let encoding_key = match jwt_encoding_key(alg, key) {
        Ok(encoding_key) => encoding_key,
        Err(error) => return unsigned(Some(error)),
    };
    match jsonwebtoken::crypto::sign(signing_input.as_bytes(), &encoding_key, alg.algorithm()) {
        Ok(signature) => JwtSigned {
            token: format!("{signing_input}.{signature}"),
            error: None,
        },
        Err(error) => unsigned(Some(if alg.is_hmac() {
            format!("Signing failed: {error}")
        } else {
            format!("Signing failed: {error} (the PEM must be a private key)")
        })),
    }
}

// ── Regex ──

/// Regex tool flags (the chips in the toolbar). Same meaning as the `imsx` flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RegexFlags {
    /// `i`
    pub(crate) case_insensitive: bool,
    /// `m`
    pub(crate) multi_line: bool,
    /// `s`
    pub(crate) dot_all: bool,
    /// `x`
    pub(crate) ignore_whitespace: bool,
}

/// Result of running the pattern over the test text.
#[derive(Debug)]
pub(crate) struct RegexReport {
    /// Match ranges (byte offsets into the test text) for in-pane highlighting.
    pub(crate) ranges: Vec<Range<usize>>,
    /// One line per shown match: number, line:col, text and capture groups.
    pub(crate) lines: Vec<String>,
    /// Total match count (may exceed `lines`, which is capped).
    pub(crate) total: usize,
}

/// How many matches are listed in the output pane (all matches are still highlighted).
const REGEX_MAX_SHOWN: usize = 200;

/// Compile `pattern` (Rust `regex` syntax — no lookarounds or backreferences) and run it over
/// `text`. An empty pattern matches nothing (the modal shows a "type a pattern" hint instead).
pub(crate) fn regex_run(
    pattern: &str,
    text: &str,
    flags: RegexFlags,
) -> Result<RegexReport, String> {
    if pattern.is_empty() {
        return Ok(RegexReport {
            ranges: Vec::new(),
            lines: Vec::new(),
            total: 0,
        });
    }
    let regex = regex::RegexBuilder::new(pattern)
        .case_insensitive(flags.case_insensitive)
        .multi_line(flags.multi_line)
        .dot_matches_new_line(flags.dot_all)
        .ignore_whitespace(flags.ignore_whitespace)
        .build()
        .map_err(|error| error.to_string())?;
    let mut report = RegexReport {
        ranges: Vec::new(),
        lines: Vec::new(),
        total: 0,
    };
    for captures in regex.captures_iter(text) {
        let Some(whole) = captures.get(0) else {
            continue;
        };
        report.total += 1;
        report.ranges.push(whole.range());
        if report.lines.len() < REGEX_MAX_SHOWN {
            let before = &text[..whole.start()];
            let line = before.matches('\n').count() + 1;
            let line_start = before.rfind('\n').map(|found| found + 1).unwrap_or(0);
            let column = before[line_start..].chars().count() + 1;
            report.lines.push(format!(
                "{}. line {line}, column {column}: {:?}",
                report.total,
                whole.as_str()
            ));
            for (index, group) in captures.iter().enumerate().skip(1) {
                if let Some(group) = group {
                    report
                        .lines
                        .push(format!("    group {index}: {:?}", group.as_str()));
                }
            }
        }
    }
    Ok(report)
}

// ── Timestamp ──

/// Convert a timestamp or a human date. The direction is auto-detected: a number is an epoch
/// (10 digits = seconds, 13 = milliseconds, 16 = microseconds, 19 = nanoseconds, 8 = YYYYMMDD,
/// a leading `-` is allowed); anything else is parsed as a date (RFC 3339, `YYYY-MM-DD
/// HH:MM[:SS]`, `YYYY-MM-DD` — naive times are interpreted as local time). Empty input means
/// "now".
pub(crate) fn timestamp_convert(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(timestamp_block(chrono::Utc::now(), None));
    }
    let (negative, digits) = match input.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, input),
    };
    if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return timestamp_from_digits(negative, digits);
    }
    timestamp_from_date(input)
}

fn timestamp_from_digits(negative: bool, digits: &str) -> Result<String, String> {
    if digits.len() == 8 && !negative {
        // YYYYMMDD
        let date = chrono::NaiveDate::parse_from_str(digits, "%Y%m%d")
            .map_err(|_| format!("\"{digits}\" is not a valid YYYYMMDD date"))?;
        let Some(midnight) = date.and_hms_opt(0, 0, 0) else {
            return Err("Invalid date".to_string());
        };
        let local = local_from_naive(midnight)
            .ok_or_else(|| "Ambiguous local time (DST transition)".to_string())?;
        return Ok(timestamp_block(local.with_timezone(&chrono::Utc), None));
    }
    let (divisor, unit): (i128, &str) = match digits.len() {
        10 => (1, "Unix seconds"),
        13 => (1_000, "Unix milliseconds"),
        16 => (1_000_000, "Unix microseconds"),
        19 => (1_000_000_000, "Unix nanoseconds"),
        length => {
            return Err(format!(
                "A {length}-digit number is not a recognized timestamp (10 = seconds, 13 = milliseconds, 16 = microseconds, 19 = nanoseconds)"
            ));
        }
    };
    let raw: i128 = digits
        .parse()
        .map_err(|_| format!("\"{digits}\" is too large for a timestamp"))?;
    let value: i128 = if negative { -raw } else { raw };
    let seconds: i64 = (value / divisor)
        .try_into()
        .map_err(|_| "The timestamp is out of range".to_string())?;
    let utc = chrono::DateTime::from_timestamp(seconds, 0)
        .ok_or_else(|| "The timestamp is out of range".to_string())?;
    Ok(timestamp_block(utc, Some(format!("{value} ({unit})"))))
}

fn timestamp_from_date(input: &str) -> Result<String, String> {
    // RFC 3339 (with an explicit offset) — deterministic, no timezone guessing.
    if let Ok(date) = chrono::DateTime::parse_from_rfc3339(input) {
        return Ok(timestamp_block(date.with_timezone(&chrono::Utc), None));
    }
    // Naive forms — interpreted as local time (what "10:00" means to the person typing it).
    for format in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%d",
    ] {
        if let Ok(date) = chrono::NaiveDate::parse_from_str(input, format) {
            let midnight = date.and_hms_opt(0, 0, 0).expect("midnight is always valid");
            let local = local_from_naive(midnight)
                .ok_or_else(|| "Ambiguous local time (DST transition)".to_string())?;
            return Ok(timestamp_block(
                local.with_timezone(&chrono::Utc),
                Some(format!("{input} (parsed as a local date, midnight)")),
            ));
        }
        if let Ok(datetime) = chrono::NaiveDateTime::parse_from_str(input, format) {
            let local = local_from_naive(datetime)
                .ok_or_else(|| "Ambiguous local time (DST transition)".to_string())?;
            return Ok(timestamp_block(
                local.with_timezone(&chrono::Utc),
                Some(format!("{input} (parsed as local time)")),
            ));
        }
    }
    Err(format!(
        "\"{input}\" is neither a timestamp (10/13/16/19 digits) nor a date (RFC 3339, YYYY-MM-DD [HH:MM[:SS]])"
    ))
}

fn local_from_naive(naive: chrono::NaiveDateTime) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::TimeZone;
    chrono::Local
        .from_local_datetime(&naive)
        .single()
        .or_else(|| chrono::Local.from_local_datetime(&naive).earliest())
}

/// The output block for a resolved instant: UTC, local, Unix seconds/milliseconds, RFC 2822 and
/// a relative time.
fn timestamp_block(utc: chrono::DateTime<chrono::Utc>, input_note: Option<String>) -> String {
    let local = utc.with_timezone(&chrono::Local);
    let seconds = utc.timestamp();
    let mut lines = Vec::new();
    if let Some(note) = input_note {
        lines.push(format!("Input: {note}"));
    }
    lines.push(format!(
        "UTC:      {}",
        utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    ));
    lines.push(format!(
        "Local:    {}",
        local.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
    ));
    lines.push(format!("Unix:     {seconds} s · {} ms", seconds * 1000));
    lines.push(format!("RFC 2822: {}", utc.to_rfc2822()));
    lines.push(format!(
        "Relative: {}",
        relative_time(seconds - chrono::Utc::now().timestamp())
    ));
    lines.join("\n")
}

/// Human relative time ("3 days ago", "in 2 hours", "just now"). English by design: it is
/// technical output content, not a UI label.
pub(crate) fn relative_time(seconds_from_now: i64) -> String {
    let past = seconds_from_now < 0;
    let seconds = seconds_from_now.unsigned_abs();
    let (value, unit) = if seconds < 45 {
        (seconds, "second")
    } else if seconds < 2_700 {
        ((seconds + 30) / 60, "minute")
    } else if seconds < 79_200 {
        ((seconds + 1_800) / 3_600, "hour")
    } else if seconds < 1_209_600 {
        ((seconds + 43_200) / 86_400, "day")
    } else if seconds < 28_512_000 {
        ((seconds + 1_296_000) / 2_592_000, "month")
    } else {
        ((seconds + 15_768_000) / 31_536_000, "year")
    };
    if value == 0 {
        return "just now".to_string();
    }
    let plural = if value == 1 { "" } else { "s" };
    if past {
        format!("{value} {unit}{plural} ago")
    } else {
        format!("in {value} {unit}{plural}")
    }
}

// ── UUID ──

/// Which UUID version the generator makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UuidVersion {
    /// v4 — random (the default).
    V4,
    /// v7 — time-ordered (k-sortable, Unix-millisecond timestamp in the top bits).
    V7,
}

/// Generate `count` UUIDs, one per line (dashes, lowercase — the canonical form).
pub(crate) fn uuid_generate(version: UuidVersion, count: usize) -> String {
    let count = count.clamp(1, 100);
    (0..count)
        .map(|_| match version {
            UuidVersion::V4 => uuid::Uuid::new_v4(),
            UuidVersion::V7 => uuid::Uuid::now_v7(),
        })
        .map(|uuid| uuid.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

// ── JSON ↔ YAML ↔ TOML ──

/// One of the three config formats the converter handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfigFormat {
    Json,
    Yaml,
    Toml,
}

impl ConfigFormat {
    /// The format's name as shown in the status line ("Detected %{format}").
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::Yaml => "YAML",
            Self::Toml => "TOML",
        }
    }
}

/// Detect the input format by parsing: JSON first (strict), then TOML (strict), then YAML
/// (everything looks like YAML). `serde_json::Value` is the interchange representation (its
/// object maps keep insertion order in this build, so keys survive round trips).
fn config_parse(text: &str) -> Result<(serde_json::Value, ConfigFormat), String> {
    let trimmed = text.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
            return Ok((value, ConfigFormat::Json));
        }
    }
    // TOML documents are tables; `serde_json::Value` cannot hold TOML datetimes, so a
    // datetime-only document falls through to YAML (which reads them as strings) — fine for
    // a display tool.
    if let Ok(value) = toml::from_str::<serde_json::Value>(text) {
        return Ok((value, ConfigFormat::Toml));
    }
    if let Ok(value) = serde_saphyr::from_str::<serde_json::Value>(text) {
        return Ok((value, ConfigFormat::Yaml));
    }
    Err("Could not parse the input as JSON, YAML or TOML".to_string())
}

/// Parse `text` in any of the three formats and serialize the value as `target`. Converting a
/// format to itself normalizes it (the same pretty-printing each format's writer does).
/// Returns (output, detected source format).
pub(crate) fn convert_config(
    text: &str,
    target: ConfigFormat,
) -> Result<(String, ConfigFormat), String> {
    let (value, detected) = config_parse(text)?;
    let output = match target {
        ConfigFormat::Json => {
            serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
        }
        ConfigFormat::Yaml => serde_saphyr::to_string(&value)
            .map_err(|error| format!("YAML output failed: {error}"))?,
        ConfigFormat::Toml => {
            if !value.is_object() {
                return Err(format!(
                    "TOML output needs a top-level table (the input is a bare {})",
                    match value {
                        serde_json::Value::Array(_) => "array",
                        serde_json::Value::String(_) => "string",
                        serde_json::Value::Number(_) => "number",
                        serde_json::Value::Bool(_) => "boolean",
                        _ => "value",
                    }
                ));
            }
            toml::to_string_pretty(&value)
                .map_err(|error| format!("TOML output failed: {error}"))?
        }
    };
    Ok((output, detected))
}

// ── Converters (number base / data size / color) ──

/// Which converter family the modal shows (the family chips).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConverterFamily {
    Base,
    Size,
    Color,
}

/// Parse an integer in any base (⌘. converters "Number base" family): an optional sign, an
/// optional `0x`/`0b`/`0o` prefix (hex/bin/octal; `0d` is decimal), underscores as separators,
/// and digits valid for the base. Bare digits are decimal. Returns the value and the radix it
/// was parsed with.
fn parse_radix(input: &str) -> Result<(i128, u32), String> {
    let clean: String = input.chars().filter(|c| *c != '_').collect();
    let clean = clean.trim();
    let (negative, rest) = match clean.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, clean.strip_prefix('+').unwrap_or(clean)),
    };
    let lowered = rest.to_ascii_lowercase();
    let (radix, digits) = if let Some(digits) = lowered.strip_prefix("0x") {
        (16, digits)
    } else if let Some(digits) = lowered.strip_prefix("0b") {
        (2, digits)
    } else if let Some(digits) = lowered.strip_prefix("0o") {
        (8, digits)
    } else if let Some(digits) = lowered.strip_prefix("0d") {
        (10, digits)
    } else {
        (10, lowered.as_str())
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return Err(format!(
            "\"{input}\" is not a base-{radix} number (use 0x for hex, 0b for binary, 0o for octal)"
        ));
    }
    digits
        .parse::<i128>()
        .ok()
        .filter(|_| radix == 10)
        .or_else(|| i128::from_str_radix(digits, radix).ok())
        .map(|value| if negative { -value } else { value })
        .map(|value| (value, radix))
        .ok_or_else(|| format!("\"{input}\" does not fit a signed 128-bit integer"))
}

/// The number-base converter: read the input in any base, show it in all four (DEC, HEX, OCT,
/// BIN with underscore groups every 8 bits for readability).
pub(crate) fn convert_number_base(input: &str) -> Result<String, String> {
    let (value, radix) = parse_radix(input)?;
    let bits = format!("{:b}", value.unsigned_abs());
    let grouped = bits
        .as_bytes()
        .rchunks(8)
        .rev()
        .map(std::str::from_utf8)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Number is too large to display".to_string())?
        .join("_");
    let width = (128 - value.unsigned_abs().leading_zeros()).max(1);
    Ok([
        format!("DEC: {value}"),
        format!("HEX: 0x{:x}", value.unsigned_abs()),
        format!("OCT: 0o{:o}", value.unsigned_abs()),
        format!("BIN: 0b{grouped}"),
        format!("Bits: {width} · Parsed as base {radix}"),
    ]
    .join("\n"))
}

/// Parse a human data size ("1.5 KiB", "2 MB", "512") or a byte count. Output shows exact bytes
/// plus the human form in both conventions (IEC 1024-based, SI 1000-based).
pub(crate) fn convert_data_size(input: &str) -> Result<String, String> {
    let text = input.trim();
    if text.is_empty() {
        return Err("Enter a byte count (1536) or a size (1.5 KiB, 2 MB)".to_string());
    }
    // Split trailing unit letters from the leading number.
    let split = text
        .char_indices()
        .find(|&(index, character)| {
            index > 0 && (character.is_ascii_alphabetic() || character == 'i')
        })
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    let (number_text, unit) = text.split_at(split);
    let unit = unit.trim().replace(' ', "");
    let value: f64 = number_text
        .trim()
        .parse()
        .map_err(|_| format!("\"{number_text}\" is not a number"))?;
    if !unit.is_empty() && value < 0.0 {
        return Err("A unit size cannot be negative".to_string());
    }
    let (bytes, _note) = if unit.is_empty() {
        (value, String::new())
    } else {
        let factor = match unit.to_ascii_lowercase().as_str() {
            "b" | "bytes" => 1.0,
            "kb" | "k" => 1_000.0,
            "mb" | "m" => 1_000_000.0,
            "gb" | "g" => 1_000_000_000.0,
            "tb" | "t" => 1_000_000_000_000.0,
            "pb" | "p" => 1_000_000_000_000_000.0,
            "kib" => 1_024.0,
            "mib" => 1_024.0 * 1_024.0,
            "gib" => 1_024.0 * 1_024.0 * 1_024.0,
            "tib" => 1_024.0_f64 * 1_024.0 * 1_024.0 * 1_024.0,
            "pib" => 1_024.0_f64.powi(5),
            other => {
                return Err(format!(
                    "\"{other}\" is not a unit (B, kB, MB, GB, TB, PB, KiB, MiB, GiB, TiB, PiB)"
                ))
            }
        };
        (value * factor, String::new())
    };
    if bytes.fract() != 0.0 {
        return Err(format!(
            "\"{text}\" is not a whole number of bytes ({bytes})"
        ));
    }
    Ok([
        format!("Bytes: {}", human_count(bytes)),
        format!("IEC:  {}", human_size_iec(bytes)),
        format!("SI:   {}", human_size_si(bytes)),
    ]
    .join("\n"))
}

/// Human integer with thin grouping ("1,572,864").
fn human_count(value: f64) -> String {
    let value = value as u128;
    let text = value.to_string();
    let mut grouped = String::new();
    for (index, character) in text.chars().enumerate() {
        if index > 0 && (text.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(character);
    }
    grouped
}

fn human_size_iec(bytes: f64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut value = bytes;
    let mut unit = 0;
    while value >= 1_024.0 && unit + 1 < UNITS.len() {
        value /= 1_024.0;
        unit += 1;
    }
    format!("{} {}", trim_number(value), UNITS[unit])
}

fn human_size_si(bytes: f64) -> String {
    const UNITS: [&str; 6] = ["B", "kB", "MB", "GB", "TB", "PB"];
    let mut value = bytes;
    let mut unit = 0;
    while value >= 1_000.0 && unit + 1 < UNITS.len() {
        value /= 1_000.0;
        unit += 1;
    }
    format!("{} {}", trim_number(value), UNITS[unit])
}

/// A number without a pointless ".0".
fn trim_number(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// One 8-bit RGB color with an alpha channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rgba {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

/// The color converter: `#rgb/#rgba/#rrggbb/#rrggbbaa`, `rgb()/rgba()` in — HEX, rgb()/rgba()
/// and hsl()/hsla() out.
pub(crate) fn convert_color(input: &str) -> Result<String, String> {
    let color = parse_color(input)?;
    let mut lines = vec![
        format!(
            "HEX:  #{:02x}{:02x}{:02x}{}",
            color.r,
            color.g,
            color.b,
            if color.a == 255 {
                String::new()
            } else {
                format!("{:02x}", color.a)
            }
        ),
        format!("RGB:  rgb({}, {}, {})", color.r, color.g, color.b),
    ];
    if color.a == 255 {
        lines.push("RGBA: fully opaque (no alpha needed)".to_string());
    } else {
        lines.push(format!(
            "RGBA: rgba({}, {}, {}, {})",
            color.r,
            color.g,
            color.b,
            color.a as f64 / 255.0
        ));
    }
    let (h, s, l) = rgb_to_hsl(color.r, color.g, color.b);
    lines.push(format!(
        "HSL:  hsl({:.0}, {:.0}%, {:.0}%)",
        h,
        s * 100.0,
        l * 100.0
    ));
    Ok(lines.join("\n"))
}

/// Parse a CSS color: `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa` or `rgb()/rgba()` (alpha as
/// 0–1 or a percentage).
fn parse_color(input: &str) -> Result<Rgba, String> {
    let text = input.trim();
    if let Some(hex) = text.strip_prefix('#') {
        let hex = hex.trim_end_matches(';');
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("#{hex}\" has non-hex digits"));
        }
        let byte = |pair: &str| u8::from_str_radix(pair, 16).unwrap_or(0);
        return match hex.len() {
            3 => Ok(Rgba {
                r: byte(&format!("{}{}", &hex[0..1], &hex[0..1])),
                g: byte(&format!("{}{}", &hex[1..2], &hex[1..2])),
                b: byte(&format!("{}{}", &hex[2..3], &hex[2..3])),
                a: 255,
            }),
            4 => Ok(Rgba {
                r: byte(&format!("{}{}", &hex[0..1], &hex[0..1])),
                g: byte(&format!("{}{}", &hex[1..2], &hex[1..2])),
                b: byte(&format!("{}{}", &hex[2..3], &hex[2..3])),
                a: byte(&format!("{}{}", &hex[3..4], &hex[3..4])),
            }),
            6 => Ok(Rgba {
                r: byte(&hex[0..2]),
                g: byte(&hex[2..4]),
                b: byte(&hex[4..6]),
                a: 255,
            }),
            8 => Ok(Rgba {
                r: byte(&hex[0..2]),
                g: byte(&hex[2..4]),
                b: byte(&hex[4..6]),
                a: byte(&hex[6..8]),
            }),
            length => Err(format!(
                "#{hex} is {length} digits — use #rgb, #rgba, #rrggbb or #rrggbbaa"
            )),
        };
    }
    let lowered = text.to_ascii_lowercase();
    let parse_component = |component: &str| -> Result<u8, String> {
        let component = component.trim();
        if let Some(percent) = component.strip_suffix('%') {
            let value: f64 = percent
                .trim()
                .parse()
                .map_err(|_| format!("\"{component}\" is not a percentage"))?;
            return Ok((value / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8);
        }
        component
            .parse::<u8>()
            .map_err(|_| format!("\"{component}\" is not a 0–255 component"))
    };
    let parse_alpha = |alpha: &str| -> Result<u8, String> {
        let alpha = alpha.trim();
        if let Some(percent) = alpha.strip_suffix('%') {
            let value: f64 = percent
                .trim()
                .parse()
                .map_err(|_| format!("\"{alpha}\" is not a percentage"))?;
            return Ok((value / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8);
        }
        let value: f64 = alpha
            .parse()
            .map_err(|_| format!("\"{alpha}\" is not a 0–1 alpha"))?;
        Ok((value * 255.0).round().clamp(0.0, 255.0) as u8)
    };
    for (name, has_alpha) in [("rgb", false), ("rgba", true)] {
        let Some(inner) = lowered
            .strip_prefix(name)
            .and_then(|rest| rest.trim().strip_prefix('('))
            .and_then(|rest| rest.strip_suffix(')'))
        else {
            continue;
        };
        let mut parts: Vec<&str> = inner.split(',').collect();
        // Modern space-separated syntax: "rgb(255 0 0)" / "rgb(255 0 0 / 0.5)".
        if parts.len() == 1 {
            let mut spaced = inner.split('/');
            parts = spaced
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .collect();
            if let Some(alpha) = spaced.next() {
                parts.push(alpha.trim());
            }
        }
        let expected = if has_alpha { 4 } else { 3 };
        if parts.len() != expected && !(expected == 4 && parts.len() == 3) {
            return Err(format!(
                "{name}() takes {expected} comma-separated components, got {}",
                parts.len()
            ));
        }
        let r = parse_component(parts[0])?;
        let g = parse_component(parts[1])?;
        let b = parse_component(parts[2])?;
        let a = match parts.get(3) {
            Some(alpha) => parse_alpha(alpha)?,
            None => 255,
        };
        return Ok(Rgba { r, g, b, a });
    }
    Err(format!(
        "\"{text}\" is not a color — use #rgb/#rrggbb, #rgba/#rrggbbaa or rgb()/rgba()"
    ))
}

/// RGB (0–255) → hue in degrees, saturation and lightness in 0–1 (the CSS definitions).
fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, 0.0, l);
    }
    let delta = max - min;
    let s = if l > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let h = if max == rf {
        ((gf - bf) / delta + (if gf < bf { 6.0 } else { 0.0 })) * 60.0
    } else if max == gf {
        ((bf - rf) / delta + 2.0) * 60.0
    } else {
        ((rf - gf) / delta + 4.0) * 60.0
    };
    (h, s, l)
}

// ── Cron explainer ──

/// A parsed 5-field cron expression: minute/hour/day-of-month/month/day-of-week bit sets
/// (with the Vixie "restricted" flags for the DOM/DOW OR rule).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CronSchedule {
    minutes: u64,
    hours: u64,
    months: u64,
    days: u64,
    dows: u64,
    dom_restricted: bool,
    dow_restricted: bool,
    /// The original expression (shown back in the output).
    raw: String,
}

/// Parse a 5-field cron expression (`m h dom mon dow`, each field `*`, lists `a,b`, ranges
/// `a-b`, steps `*/n` and `a-b/n`, names `mon`/`jan`) or one of the `@` aliases. `@reboot` is
/// rejected: it cannot be scheduled.
pub(crate) fn cron_parse(expression: &str) -> Result<CronSchedule, String> {
    let text = expression.trim();
    if let Some(alias) = text.strip_prefix('@') {
        let fields: &str = match alias.to_ascii_lowercase().as_str() {
            "hourly" => "0 * * * *",
            "daily" | "midnight" => "0 0 * * *",
            "weekly" => "0 0 * * 0",
            "monthly" => "0 0 1 * *",
            "yearly" | "annually" => "0 0 1 1 *",
            "reboot" => {
                return Err("@reboot cannot be scheduled — it runs when the machine starts".into())
            }
            other => return Err(format!("Unknown alias @{other}")),
        };
        return cron_parse(fields).map(|mut schedule| {
            schedule.raw = text.to_string();
            schedule
        });
    }
    let fields: Vec<&str> = text.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(format!(
            "A cron expression has 5 fields (minute hour day-of-month month day-of-week), got {}",
            fields.len()
        ));
    }
    let minutes = cron_field(fields[0], 0, 59, &[], 0)?;
    let hours = cron_field(fields[1], 0, 23, &[], 0)?;
    let (days, dom_restricted) = cron_field_restricted(fields[2], 1, 31, &[], 0)?;
    let (months, _) = cron_field_restricted(fields[3], 1, 12, &MONTH_NAMES, 1)?;
    let (dows, dow_restricted) = cron_field_restricted(fields[4], 0, 7, &DAY_NAMES, 0)?;
    // Canonicalize Sunday: 0 and 7 are the same day, so both bits end up set.
    let dows = dows | (dows >> 7) | ((dows & 1) << 7);
    Ok(CronSchedule {
        minutes,
        hours,
        months,
        days,
        dows,
        dom_restricted,
        dow_restricted,
        raw: text.to_string(),
    })
}

const MONTH_NAMES: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const DAY_NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// Resolve one field name to its number (`mon` → 1, `jan` → 1); case-insensitive.
fn cron_name(names: &[&str], token: &str) -> Option<u32> {
    names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(token))
        .map(|position| position as u32)
}

/// One cron field → a bit set (bit `v` set when value `v` matches), values shifted so
/// `min` lands at bit 0.
fn cron_field(
    field: &str,
    min: u32,
    max: u32,
    names: &[&str],
    name_offset: u32,
) -> Result<u64, String> {
    cron_field_restricted(field, min, max, names, name_offset).map(|(bits, _)| bits)
}

/// Like [`cron_field`] but also reports whether the field restricts anything (not `*`) —
/// Vixie cron's DOM/DOW match is OR when both are restricted, AND when one is `*`.
/// `name_offset` maps a name's index to its value (months: jan = index 0 = 1; days of week:
/// sun = index 0 = 0).
fn cron_field_restricted(
    field: &str,
    min: u32,
    max: u32,
    names: &[&str],
    name_offset: u32,
) -> Result<(u64, bool), String> {
    let full = if max - min + 1 >= 64 {
        u64::MAX
    } else {
        (1u64 << (max - min + 1)) - 1
    };
    let mut bits = 0u64;
    let mut restricted = false;
    for part in field.split(',') {
        let (range_part, step) = match part.split_once('/') {
            Some((range, step)) => (range, step),
            None => (part, ""),
        };
        let step: u32 = match step {
            "" => 1,
            text => {
                let parsed: u32 = text
                    .parse()
                    .map_err(|_| format!("\"{step}\" is not a step count"))?;
                if parsed == 0 {
                    return Err("The step cannot be 0".to_string());
                }
                parsed
            }
        };
        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some(open) = range_part.strip_suffix('-') {
            // "5-" means "5 to max" in some dialects; keep it strict instead.
            return Err(format!("\"{part}\" is an open range (use {open}-{max})"));
        } else if let Some((from, to)) = range_part.split_once('-') {
            (
                cron_value(from, min, max, names, name_offset)?,
                cron_value(to, min, max, names, name_offset)?,
            )
        } else {
            // A single value with a step ("5/15") means "starting at 5, every 15".
            let value = cron_value(range_part, min, max, names, name_offset)?;
            (value, if step > 1 { max } else { value })
        };
        if start > end || end > max || start < min {
            return Err(format!("\"{part}\" is out of range ({min}-{max})"));
        }
        if range_part != "*" {
            restricted = true;
        }
        let mut value = start;
        while value <= end {
            bits |= 1u64 << (value - min);
            value += step;
        }
    }
    if bits == 0 {
        return Err(format!("\"{field}\" matches nothing"));
    }
    // A field that selects everything is "*" in effect (e.g. "0-59") — Vixie counts that as
    // unrestricted for the DOM/DOW rule.
    if bits == full {
        restricted = false;
    }
    Ok((bits, restricted))
}

/// One field token (number or name) → its value (names offset by `name_offset`).
fn cron_value(
    token: &str,
    min: u32,
    max: u32,
    names: &[&str],
    name_offset: u32,
) -> Result<u32, String> {
    let value = if let Some(number) = cron_name(names, token) {
        number + name_offset
    } else {
        token
            .parse()
            .map_err(|_| format!("\"{token}\" is not a number or a name"))?
    };
    if value < min || value > max {
        return Err(format!("\"{token}\" is out of range ({min}-{max})"));
    }
    Ok(value)
}

impl CronSchedule {
    /// Whether the given local date matches the day fields (Vixie rule: DOM and DOW are ORed
    /// when both are restricted, ANDed when one is `*`).
    fn day_matches(&self, date: chrono::NaiveDate) -> bool {
        use chrono::Datelike;
        if !self.months & (1 << (date.month() - 1)) != 0 {
            return false;
        }
        let dom_bit = self.days & (1 << (date.day() - 1)) != 0;
        let dow = date.weekday().num_days_from_sunday();
        let dow_bit = self.dows & (1 << dow) != 0;
        match (self.dom_restricted, self.dow_restricted) {
            (true, true) => dom_bit || dow_bit,
            (true, false) => dom_bit,
            (false, true) => dow_bit,
            (false, false) => true,
        }
    }

    /// The first local datetime **strictly after** `from` that matches (minute resolution).
    /// `None` when no match exists within the scan horizon (a Feb-31 expression never
    /// matches).
    fn next_after(&self, from: chrono::NaiveDateTime) -> Option<chrono::NaiveDateTime> {
        use chrono::{Duration, Timelike};
        // Start at the next whole minute: a run at the current minute is already in the past.
        let mut candidate = (from + Duration::minutes(1))
            .with_second(0)
            .and_then(|c| c.with_nanosecond(0))
            .unwrap_or(from);
        // Day-level cap: a valid expression hits within any 4-year window; scanning beyond 20
        // years means the expression matches no date (Feb 31) — bail out instead of looping.
        let horizon = from + Duration::days(20 * 366);
        while candidate <= horizon {
            let date = candidate.date();
            if !self.day_matches(date) {
                // Jump to the next day's midnight (the day fields cannot match today).
                candidate = (date + Duration::days(1)).and_hms_opt(0, 0, 0)?;
                continue;
            }
            let hour = candidate.hour();
            if self.hours & (1 << hour) == 0 {
                // No matching hour today: jump to midnight tomorrow (the matching hours were
                // either all before `hour` or don't exist).
                let next_hour = (hour..24).find(|&h| self.hours & (1 << h) != 0);
                match next_hour {
                    Some(h) if h > hour => {
                        candidate = date.and_hms_opt(h, 0, 0)?;
                    }
                    _ => {
                        candidate = (date + Duration::days(1)).and_hms_opt(0, 0, 0)?;
                    }
                }
                continue;
            }
            let minute = candidate.minute();
            let next_minute = (minute..60).find(|&m| self.minutes & (1 << m) != 0);
            match next_minute {
                Some(m) => {
                    candidate = date.and_hms_opt(hour, m, 0)?;
                    return Some(candidate);
                }
                None => {
                    // Roll to the next matching hour today, else midnight tomorrow.
                    let next_hour = (hour + 1..24).find(|&h| self.hours & (1 << h) != 0);
                    match next_hour {
                        Some(h) => candidate = date.and_hms_opt(h, 0, 0)?,
                        None => candidate = (date + Duration::days(1)).and_hms_opt(0, 0, 0)?,
                    }
                }
            }
        }
        None
    }
}

/// The full cron explainer block: what the expression means, then the next `count` runs in
/// local time.
pub(crate) fn cron_explain(expression: &str, count: usize) -> Result<String, String> {
    use chrono::TimeZone;
    let schedule = cron_parse(expression)?;
    let mut lines = vec![format!("Meaning: {}", cron_describe(&schedule))];
    lines.push("Next runs (local):".to_string());
    let mut cursor = chrono::Local::now().naive_local();
    for _ in 0..count {
        let Some(next) = schedule.next_after(cursor) else {
            return Err(format!(
                "\"{}\" never matches any date (a day like Feb 31 never exists)",
                schedule.raw
            ));
        };
        // Resolve through the local timezone so DST gaps/overlaps render correctly.
        let local = chrono::Local
            .from_local_datetime(&next)
            .earliest()
            .unwrap_or_else(|| {
                chrono::Local
                    .from_local_datetime(&next)
                    .single()
                    .unwrap_or_else(|| chrono::Utc::now().with_timezone(&chrono::Local))
            });
        lines.push(format!(
            "  {} ({})",
            local.format("%Y-%m-%d %H:%M (%a)"),
            relative_time(local.timestamp() - chrono::Local::now().timestamp())
        ));
        cursor = next;
    }
    Ok(lines.join("\n"))
}

/// Plain-language description of a schedule ("At 09:00, Monday through Friday").
fn cron_describe(schedule: &CronSchedule) -> String {
    let minutes: Vec<u32> = (0..60)
        .filter(|&m| schedule.minutes & (1 << m) != 0)
        .collect();
    let hours: Vec<u32> = (0..24)
        .filter(|&h| schedule.hours & (1 << h) != 0)
        .collect();
    let months: Vec<u32> = (1..=12)
        .filter(|&m| schedule.months & (1 << (m - 1)) != 0)
        .collect();
    // Time part.
    let time = if minutes.len() == 60 && hours.len() == 24 {
        "Every minute".to_string()
    } else if minutes.len() == 60 {
        format!(
            "Every hour, at :{:02} past the hour",
            minutes.first().copied().unwrap_or(0)
        )
    } else if hours.len() == 24 {
        let step = cron_step(&minutes);
        match step {
            Some(step) => format!("Every {step} minutes"),
            None => format!("At minute {} of every hour", cron_list(&minutes, false)),
        }
    } else {
        let clock = |h: u32| format!("{:02}:{:02}", h, minutes.first().copied().unwrap_or(0));
        let hour_step = cron_step(&hours);
        let minute_step = cron_step(&minutes);
        if minutes.len() == 1 && hours.len() == 1 {
            format!("At {}", clock(hours[0]))
        } else if minute_step.is_some() && hour_step.is_some() {
            format!(
                "Every {} minutes past every {} hours, first at {}",
                minute_step.unwrap_or(1),
                hour_step.unwrap_or(1),
                clock(hours.first().copied().unwrap_or(0))
            )
        } else {
            let times: Vec<String> = hours.iter().map(|h| clock(*h)).collect();
            format!("At {}", cron_join(&times))
        }
    };
    // Day part.
    let doms: Vec<u32> = (1..=31)
        .filter(|&d| schedule.days & (1 << (d - 1)) != 0)
        .collect();
    let dows: Vec<u32> = (0..7).filter(|&d| schedule.dows & (1 << d) != 0).collect();
    let day = if !schedule.dom_restricted && !schedule.dow_restricted {
        "every day".to_string()
    } else if schedule.dom_restricted && schedule.dow_restricted {
        format!("{} or {}", cron_list(&doms, true), cron_dow_list(&dows))
    } else if schedule.dom_restricted {
        cron_list(&doms, true)
    } else {
        cron_dow_list(&dows)
    };
    let month = if months.len() == 12 {
        String::new()
    } else {
        let names: Vec<String> = months
            .iter()
            .map(|&m| MONTH_NAMES[(m - 1) as usize].to_string())
            .collect();
        format!(" in {}", cron_join(&names))
    };
    format!("{time}, {day}{month}")
}

/// The uniform step in a consecutive run of values (`[0,5,10,…]` → Some(5)), `None` otherwise.
fn cron_step(values: &[u32]) -> Option<u32> {
    if values.len() < 2 {
        return None;
    }
    let step = values[1] - values[0];
    for pair in values.windows(2) {
        if pair[1] - pair[0] != step {
            return None;
        }
    }
    // A "step" of 1 is just every value; only a real stride counts.
    (step > 1).then_some(step)
}

/// Comma-separated list, compacting consecutive runs into ranges ("1-5, 10") when `ranges`.
fn cron_list(values: &[u32], ranges: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut index = 0;
    while index < values.len() {
        let start = values[index];
        let mut end = start;
        while index + 1 < values.len() && values[index + 1] == end + 1 {
            index += 1;
            end = values[index];
        }
        if ranges && end > start {
            parts.push(format!("{start}-{end}"));
        } else {
            parts.push(start.to_string());
        }
        index += 1;
    }
    cron_join(&parts)
}

/// Day-of-week values as names ("Monday through Friday", "Sat, Sun").
fn cron_dow_list(dows: &[u32]) -> String {
    const NAMES: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    let names: Vec<String> = dows
        .iter()
        .map(|&d| NAMES[d as usize].to_string())
        .collect();
    if dows == [1, 2, 3, 4, 5] {
        return "Monday through Friday".to_string();
    }
    cron_join(&names)
}

/// "A, B and C" for three-plus items, "A and B" for two.
fn cron_join(parts: &[String]) -> String {
    match parts.len() {
        0 => String::new(),
        1 => parts[0].clone(),
        2 => format!("{} and {}", parts[0], parts[1]),
        _ => format!(
            "{} and {}",
            parts[..parts.len() - 1].join(", "),
            parts[parts.len() - 1]
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Base64 ──

    #[test]
    fn base64_round_trip() {
        let encoded = base64_encode("hello wörld");
        assert_eq!(base64_decode(&encoded).unwrap(), "hello wörld");
    }

    #[test]
    fn base64_decode_is_liberal() {
        // URL-safe alphabet, no padding, embedded whitespace.
        assert_eq!(base64_decode("aGVsbG8").unwrap(), "hello");
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), "hello");
        assert_eq!(base64_decode("aGVs\n bG8").unwrap(), "hello");
        assert_eq!(base64_decode(&base64_encode("café")).unwrap(), "café");
    }

    #[test]
    fn base64_decode_rejects_garbage() {
        assert!(base64_decode("aGVs*bG8")
            .unwrap_err()
            .contains("Invalid Base64"));
        // 5 characters: not a multiple of 4 even after padding.
        assert!(base64_decode("abcde").unwrap_err().contains("length"));
        // Valid Base64 of invalid UTF-8.
        let invalid_utf8 = STANDARD.encode([0xff, 0xfe]);
        assert!(base64_decode(&invalid_utf8).unwrap_err().contains("UTF-8"));
    }

    // ── URL ──

    #[test]
    fn url_encode_is_strict_rfc3986() {
        // Space → %20, reserved characters escaped, unreserved kept.
        assert_eq!(url_encode("a b"), "a%20b");
        assert_eq!(url_encode("A-z_9~."), "A-z_9~.");
        assert_eq!(url_encode("a+b/c?d=e&f"), "a%2Bb%2Fc%3Fd%3De%26f");
        assert_eq!(url_encode("café"), "caf%C3%A9");
    }

    #[test]
    fn url_decode_round_trip_and_plus() {
        assert_eq!(url_decode("a%20b").unwrap(), "a b");
        // A literal `+` stays `+` (only form decoding turns it into a space).
        assert_eq!(url_decode("a+b").unwrap(), "a+b");
        assert_eq!(url_decode("%2B").unwrap(), "+");
        for text in ["hello world", "café ☕", "a+b&c=d?e/f"] {
            assert_eq!(url_decode(&url_encode(text)).unwrap(), text);
        }
    }

    #[test]
    fn url_decode_rejects_bad_escapes() {
        assert!(url_decode("100%").unwrap_err().contains("position 3"));
        assert!(url_decode("%zz").unwrap_err().contains("position 0"));
        // %C3 alone is a truncated UTF-8 sequence.
        assert!(url_decode("%C3").unwrap_err().contains("UTF-8"));
    }

    // ── JSON ──

    #[test]
    fn json_format_preserves_key_order() {
        let formatted = json_format("{\"b\":1,\"a\":2}").unwrap();
        assert!(formatted.find("\"b\"").unwrap() < formatted.find("\"a\"").unwrap());
    }

    #[test]
    fn json_minify_and_errors() {
        assert_eq!(json_minify("{ \"a\": 1 }").unwrap(), "{\"a\":1}");
        let error = json_format("{").unwrap_err();
        assert!(
            error.contains("line"),
            "serde errors carry a position: {error}"
        );
    }

    // ── JWT ──

    /// Fixed throwaway test keys (openssl-generated; never used anywhere else). Tokens are
    /// signed at test time, so the tests are deterministic without golden bytes.
    const RSA_PRIVATE_PEM: &str = "-----BEGIN PRIVATE KEY-----\nMIIEvAIBADANBgkqhkiG9w0BAQEFAASCBKYwggSiAgEAAoIBAQCt9JDxujAKk4DV\nYOPNLq/rQ01XyjCzkNPwQw/f5AuzqOJkR4q5S+rZ4ZomafgnWSs7YfDKtxePWdgI\n1tB+gkyy1iViv1K2bVnrsAei9QwMr+G8K5vL3PZCRmWeKrLykgjEbN3OiyFjf8Dh\npuyehxlUznczgBo6wDBVX0K0vdZYVD/zRMRBDS6wIkto8NykOIM2ExvWAgyeTum+\nx4CeLVw8OdH7WGFtfbiUY/AjeaD5m8WftKdlMhVurENKHsl/ye+f4IMxNTWdVv1R\n86QTYRnfFjh4Od4/uSFt2LPcLOZhI9XnwUufEyyKw49maupiR5aMvdBOBm3AijKb\nS6uw86hrAgMBAAECggEAEMeLRt95/6TEXWpZjuxdKIkqNLjag14Jxrf+GAKcF/OU\nCUg9Wvi2HQr9640Qbfs6VSGlY5ucBV/aAg0QH3Coi7eZJsuw45fr5igcrhAlEWds\nLTja1ldO1owj0S+DnPjCwu+2++1ZUyR6xOMGszC+gmFIB9e1FmWwQ9ixS1RK3X1a\nHMwzXgurPB+oAHwvf7ujaqO9bWHP9/nJv5s4k7amB9cYvLOpkF0xSEa772jLNItt\n9KzWCZoCjPB31TcJccJQw9gMccIGe4BcJ//sCm8kpoFNV0ENQDilGCLsKCLtaU7W\n0LrK9eCfVHS/GeoenHpbTMXrNDCK2/2Nc53GMnfdwQKBgQDklhAz8N/cZG40Tk3R\nr5QdEVrJJ8FqYTdk0x/c+v8u4FaB/NSxJFdKCQD13bdhPC90gUpEiR6Ps7Z5DSjL\nUUwu8Ek+WXySFSvvo/FcZ/hYpVmVLTPLIthEQwLky15/Ryvyj+Tuw0NmGbfinA1U\n48ratOQcoLidKm7f5jxaOFHrBwKBgQDC0UEghJHDwgeB0EdLp8yjUEupQ7KVZuCi\nR8je94Ik3guXPjkNOzR9fBg6wKzkCPaM2rkALWP1JzzerVvnJclDxfoAvHC1QYZt\nK82A+zxX5sEVHPSoN2ZA2mztp2yIr/zv3ajU9YTsArsvyvbMwVCu2tiqhT1EH9ds\n91e/vYVqfQKBgAIuEC9+n5PpfUeQa5uRUhdI4BXFBEowbSfP/6DK3/4hc5G/yIN7\n9j0lgtXVbHdH7Kfux7eJmzoBm77hyj7OIqzb68blcZOvEgEyDg40i6DEyurqSHEq\nfud/wBpQejE6i4e/qY5BXHYvzpohpNrnZTrauMYxHjGZgv8toeu2V8mnAoGADP/T\nfaz64PoQcCwKpdSzhe40rj2zK97qfEmX8LDJQVaDpXrkaaqarQjbwQfcQXcLpIhv\nscBVnCUbHayppjnSPTB3pxbr2lxd8OjsVH/vHdpq5dLBzHut2gP5Ir56MoCzuvmq\na1NapDjmbqD3aOA5VwGJVY+AcAxD3qR+eW/W+C0CgYAzXH+vh+wtRFa+gi7CBZK6\nKaN2HurbUsePrgfr89SP8qZxmpMJ9sJBwqnazeslGeGR0QMf/h9SEy1buEsMRqXk\n4jAgR0hLidNhhe9YOlOWYIpKZlbEqg7WO834giy7FMWLsh9ImRcc0W1CWDy5HXLM\niBFgMFkoMJmUKK/SOD3LbA==\n-----END PRIVATE KEY-----\n";
    const RSA_PUBLIC_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEArfSQ8bowCpOA1WDjzS6v\n60NNV8ows5DT8EMP3+QLs6jiZEeKuUvq2eGaJmn4J1krO2HwyrcXj1nYCNbQfoJM\nstYlYr9Stm1Z67AHovUMDK/hvCuby9z2QkZlniqy8pIIxGzdzoshY3/A4absnocZ\nVM53M4AaOsAwVV9CtL3WWFQ/80TEQQ0usCJLaPDcpDiDNhMb1gIMnk7pvseAni1c\nPDnR+1hhbX24lGPwI3mg+ZvFn7SnZTIVbqxDSh7Jf8nvn+CDMTU1nVb9UfOkE2EZ\n3xY4eDneP7khbdiz3CzmYSPV58FLnxMsisOPZmrqYkeWjL3QTgZtwIoym0ursPOo\nawIDAQAB\n-----END PUBLIC KEY-----\n";
    const EC_PRIVATE_PEM: &str = "-----BEGIN PRIVATE KEY-----\nMIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgoyUF/LEIMykWinB6\nQrcstBJkTL4bEuyB15FdNH+a5zehRANCAAR2F1MDv63ofzuizDH/s58u+BFX2gae\nErrdG491tSr9RtKzd4yAhpBpO0LghHDgpApyHjXKYvipa36bSnbCVCBr\n-----END PRIVATE KEY-----\n";
    const EC_PUBLIC_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEdhdTA7+t6H87oswx/7OfLvgRV9oG\nnhK63RuPdbUq/UbSs3eMgIaQaTtC4IRw4KQKch41ymL4qWt+m0p2wlQgaw==\n-----END PUBLIC KEY-----\n";
    const ED_PRIVATE_PEM: &str = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIO8sb+HQ1IX/tfiCmJV65mEVwKRRBNq4kbOHAMMZ0SsG\n-----END PRIVATE KEY-----\n";
    const ED_PUBLIC_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAVKn7L0Tc4YJcJC9p/fDFT2U+Q9cCvpUvq/QvEsvPDuw=\n-----END PUBLIC KEY-----\n";

    fn secret_keys(secret: &str) -> JwtKeys<'_> {
        JwtKeys {
            secret,
            secret_base64: false,
            pem: "",
        }
    }

    fn pem_keys(pem: &str) -> JwtKeys<'_> {
        JwtKeys {
            secret: "",
            secret_base64: false,
            pem,
        }
    }

    fn no_keys() -> JwtKeys<'static> {
        JwtKeys::default()
    }

    #[test]
    fn jwt_encode_decode_round_trip() {
        let payload = r#"{"sub":"42","exp":1999999999}"#;
        let token = jwt_encode(payload, &secret_keys("secret"), JwtAlg::Hs256).unwrap();
        let decoded = jwt_decode(&token, &secret_keys("secret")).unwrap();
        assert_eq!(decoded.alg, Some(JwtAlg::Hs256));
        assert_eq!(decoded.signature, JwtSignature::Valid);
        assert!(decoded.header.as_ref().unwrap().contains("HS256"));
        assert!(decoded.payload.as_ref().unwrap().contains("\"sub\""));
        // exp is rendered as a date with a relative time, and not flagged expired.
        assert!(decoded.dates.contains("exp: 2033"));
        assert_eq!(decoded.validity, JwtValidity::Ok);
    }

    #[test]
    fn jwt_decode_flags_tampering() {
        let token = jwt_encode(r#"{"sub":"42"}"#, &secret_keys("secret"), JwtAlg::Hs256).unwrap();
        // Wrong secret.
        let decoded = jwt_decode(&token, &secret_keys("wrong")).unwrap();
        assert_eq!(decoded.signature, JwtSignature::Invalid);
        // No secret: decoding still works, the signature is simply unchecked.
        let decoded = jwt_decode(&token, &no_keys()).unwrap();
        assert_eq!(decoded.signature, JwtSignature::NotVerified);
        assert!(decoded.payload.is_ok());
        // Tampered payload (signature no longer matches).
        let forged_payload =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"sub":"43"}"#);
        let mut parts: Vec<&str> = token.split('.').collect();
        parts[1] = forged_payload.as_str();
        let tampered = parts.join(".");
        let decoded = jwt_decode(&tampered, &secret_keys("secret")).unwrap();
        assert_eq!(decoded.signature, JwtSignature::Invalid);
    }

    #[test]
    fn jwt_decode_is_lenient_like_jwt_io() {
        let token = jwt_encode(r#"{"sub":"42"}"#, &secret_keys("secret"), JwtAlg::Hs384).unwrap();
        // A `Bearer ` prefix and quotes are stripped (an Authorization header value).
        let bearer = format!("Bearer \"{token}\"");
        let decoded = jwt_decode(&bearer, &secret_keys("secret")).unwrap();
        assert_eq!(decoded.signature, JwtSignature::Valid);

        // A broken payload only breaks its own section; the header still renders.
        let bad_payload = format!(
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.{}.aaa",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("not json")
        );
        let decoded = jwt_decode(&bad_payload, &no_keys()).unwrap();
        assert!(decoded.header.as_ref().unwrap().contains("HS256"));
        assert!(decoded.payload.unwrap_err().contains("not valid JSON"));

        // A 2-segment unsecured JWS decodes as unsigned.
        let unsigned = format!(
            "{}.{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#),
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"sub":"42"}"#)
        );
        let decoded = jwt_decode(&unsigned, &no_keys()).unwrap();
        assert_eq!(decoded.signature, JwtSignature::Unsigned);

        // `alg: none` with a non-empty signature is invalid (RFC 7515).
        let bad_none = format!("{unsigned}.aaa");
        let decoded = jwt_decode(&bad_none, &no_keys()).unwrap();
        assert_eq!(decoded.signature, JwtSignature::Invalid);

        // Not a JWT at all.
        assert!(jwt_decode("abc", &no_keys())
            .unwrap_err()
            .contains("no '.' separator"));
        // 5 parts = an encrypted JWE, reported as such.
        assert!(jwt_decode("a.b.c.d.e", &no_keys())
            .unwrap_err()
            .contains("JWE"));
    }

    #[test]
    fn jwt_decode_rejects_malformed_tokens() {
        assert!(jwt_decode("a.b.c.d", &no_keys())
            .unwrap_err()
            .contains("4 dot-separated"));
    }

    #[test]
    fn jwt_encode_requires_key_and_json() {
        assert!(jwt_encode("{}", &no_keys(), JwtAlg::Hs512)
            .unwrap_err()
            .contains("secret"));
        assert!(jwt_encode("{}", &no_keys(), JwtAlg::Rs256)
            .unwrap_err()
            .contains("private key PEM"));
        assert!(jwt_encode("nope", &secret_keys("s"), JwtAlg::Hs256)
            .unwrap_err()
            .contains("not valid JSON"));
        // A public key cannot sign.
        let error = jwt_encode("{}", &pem_keys(RSA_PUBLIC_PEM), JwtAlg::Rs256).unwrap_err();
        assert!(error.contains("private key"), "{error}");
    }

    #[test]
    fn jwt_base64_encoded_secret_uses_decoded_bytes() {
        // "c2VjcmV0" is Base64 for "secret": with the chip on the key bytes are "secret".
        let keys = JwtKeys {
            secret: "c2VjcmV0",
            secret_base64: true,
            pem: "",
        };
        let token = jwt_encode(r#"{"sub":"1"}"#, &keys, JwtAlg::Hs256).unwrap();
        assert_eq!(
            jwt_decode(&token, &secret_keys("secret"))
                .unwrap()
                .signature,
            JwtSignature::Valid
        );
        // The raw text "c2VjcmV0" itself does not sign the same token.
        assert_eq!(
            jwt_decode(&token, &secret_keys("c2VjcmV0"))
                .unwrap()
                .signature,
            JwtSignature::Invalid
        );
        // An invalid Base64 secret is reported, not silently used.
        let bad = JwtKeys {
            secret: "not base64!!",
            secret_base64: true,
            pem: "",
        };
        let token = jwt_encode(r#"{"sub":"1"}"#, &secret_keys("x"), JwtAlg::Hs256).unwrap();
        assert!(matches!(
            jwt_decode(&token, &bad).unwrap().signature,
            JwtSignature::Unverifiable(reason) if reason.contains("not valid Base64")
        ));
    }

    #[test]
    fn jwt_asymmetric_algorithms_verify_with_pem_keys() {
        let payload = r#"{"sub":"42"}"#;
        // RS256: sign with the private PEM, verify with the public PEM.
        let token = jwt_encode(payload, &pem_keys(RSA_PRIVATE_PEM), JwtAlg::Rs256).unwrap();
        let decoded = jwt_decode(&token, &pem_keys(RSA_PUBLIC_PEM)).unwrap();
        assert_eq!(decoded.alg, Some(JwtAlg::Rs256));
        assert_eq!(decoded.signature, JwtSignature::Valid);
        // Wrong family of key: the PEM cannot be read for RSA.
        let decoded = jwt_decode(&token, &pem_keys(EC_PUBLIC_PEM)).unwrap();
        assert!(matches!(
            decoded.signature,
            JwtSignature::Unverifiable(reason) if reason.contains("cannot read the PEM")
        ));
        // No key given: unchecked, decoding fine.
        let decoded = jwt_decode(&token, &no_keys()).unwrap();
        assert_eq!(decoded.signature, JwtSignature::NotVerified);
        // A tampered token with the right key is Invalid.
        let tampered = format!("{}.x", token.rsplit_once('.').unwrap().0);
        let decoded = jwt_decode(&tampered, &pem_keys(RSA_PUBLIC_PEM)).unwrap();
        assert_eq!(decoded.signature, JwtSignature::Invalid);

        // ES256 and EdDSA round-trip through their key pairs.
        let token = jwt_encode(payload, &pem_keys(EC_PRIVATE_PEM), JwtAlg::Es256).unwrap();
        assert_eq!(
            jwt_decode(&token, &pem_keys(EC_PUBLIC_PEM))
                .unwrap()
                .signature,
            JwtSignature::Valid
        );
        let token = jwt_encode(payload, &pem_keys(ED_PRIVATE_PEM), JwtAlg::EdDsa).unwrap();
        assert_eq!(
            jwt_decode(&token, &pem_keys(ED_PUBLIC_PEM))
                .unwrap()
                .signature,
            JwtSignature::Valid
        );
    }

    #[test]
    fn jwt_resign_round_trips_and_preserves_header_text() {
        let header = r#"{"alg":"HS256","typ":"JWT","kid":"k1"}"#;
        let payload = r#"{"sub":"42"}"#;
        let signed = jwt_resign(header, payload, &secret_keys("secret"));
        assert!(signed.error.is_none());
        // The header segment is exactly the edited text (no re-serialization), so extra
        // fields like kid survive.
        let header_segment = signed.token.split('.').next().unwrap();
        assert_eq!(base64url_decode(header_segment).unwrap(), header.as_bytes());
        let decoded = jwt_decode(&signed.token, &secret_keys("secret")).unwrap();
        assert_eq!(decoded.signature, JwtSignature::Valid);
        // Without a key the token is still re-encoded, just unsigned (no error: the
        // verdict already says the signature is not verified).
        let signed = jwt_resign(header, payload, &no_keys());
        assert!(signed.error.is_none());
        assert!(signed.token.ends_with('.'));
        assert_eq!(
            jwt_decode(&signed.token, &no_keys()).unwrap().signature,
            JwtSignature::NotVerified
        );
        // alg: none is unsigned on purpose.
        let signed = jwt_resign(r#"{"alg":"none"}"#, payload, &no_keys());
        assert!(signed.error.is_none());
        assert_eq!(
            jwt_decode(&signed.token, &no_keys()).unwrap().signature,
            JwtSignature::Unsigned
        );
        // A key that cannot sign (a public key) surfaces the reason.
        let signed = jwt_resign(r#"{"alg":"RS256"}"#, payload, &pem_keys(RSA_PUBLIC_PEM));
        assert!(signed.error.as_deref().unwrap().contains("private key"));
    }

    #[test]
    fn jwt_validity_verdicts() {
        let now = chrono::Utc::now().timestamp();
        let expired = jwt_encode(
            &format!(r#"{{"exp":{}}}"#, now - 3600),
            &secret_keys("s"),
            JwtAlg::Hs256,
        )
        .unwrap();
        assert_eq!(
            jwt_decode(&expired, &no_keys()).unwrap().validity,
            JwtValidity::Expired(3600)
        );
        let not_yet = jwt_encode(
            &format!(r#"{{"nbf":{}}}"#, now + 3600),
            &secret_keys("s"),
            JwtAlg::Hs256,
        )
        .unwrap();
        assert_eq!(
            jwt_decode(&not_yet, &no_keys()).unwrap().validity,
            JwtValidity::NotYetValid(3600)
        );
        // exp in the future and nbf in the past are both fine.
        let ok = jwt_encode(
            &format!(r#"{{"exp":{},"nbf":{}}}"#, now + 3600, now - 60),
            &secret_keys("s"),
            JwtAlg::Hs256,
        )
        .unwrap();
        assert_eq!(
            jwt_decode(&ok, &no_keys()).unwrap().validity,
            JwtValidity::Ok
        );
    }

    // ── Regex ──

    #[test]
    fn regex_run_lists_matches_and_groups() {
        let report = regex_run(
            r"(\w+)@(\w+)",
            "mail bob@host and alice@site",
            RegexFlags::default(),
        )
        .unwrap();
        assert_eq!(report.total, 2);
        assert_eq!(report.ranges.len(), 2);
        assert!(report.lines[0].contains("bob@host"));
        // Groups are listed under their match (indented lines after the match line).
        assert!(report.lines[1].contains("group 1: \"bob\""));
        assert!(report.lines[2].contains("group 2: \"host\""));
        // line/column are 1-based.
        assert!(report.lines[0].contains("line 1"));
    }

    #[test]
    fn regex_run_flags_and_errors() {
        let flags = RegexFlags {
            case_insensitive: true,
            ..RegexFlags::default()
        };
        assert_eq!(regex_run("HELLO", "hello", flags).unwrap().total, 1);
        let error = regex_run("(unclosed", "text", RegexFlags::default()).unwrap_err();
        assert!(
            error.contains("unclosed"),
            "compile error is surfaced: {error}"
        );
        // An empty pattern matches nothing (the modal shows a hint instead).
        assert_eq!(
            regex_run("", "text", RegexFlags::default()).unwrap().total,
            0
        );
    }

    // ── Timestamp ──

    #[test]
    fn timestamp_from_epoch_seconds_and_millis() {
        let block = timestamp_convert("1765618860").unwrap();
        assert!(block.contains("Input: 1765618860 (Unix seconds)"));
        assert!(block.contains("UTC:      2025-12-13T09:41:00Z"));
        assert!(block.contains("Unix:     1765618860 s"));

        let block = timestamp_convert("1765618860000").unwrap();
        assert!(block.contains("Unix milliseconds"));
        assert!(block.contains("UTC:      2025-12-13T09:41:00Z"));
    }

    #[test]
    fn timestamp_negative_epoch() {
        let block = timestamp_convert("-1765618860").unwrap();
        assert!(block.contains("UTC:      1914-01-19T14:19:00Z"));
    }

    #[test]
    fn timestamp_from_rfc3339_is_utc_deterministic() {
        let block = timestamp_convert("2025-12-13T09:41:00Z").unwrap();
        assert!(block.contains("Unix:     1765618860 s"));
        let block = timestamp_convert("2025-12-13T11:41:00+02:00").unwrap();
        assert!(block.contains("Unix:     1765618860 s"));
    }

    #[test]
    fn timestamp_rejects_unknown_input() {
        assert!(timestamp_convert("12345678901")
            .unwrap_err()
            .contains("11-digit"));
        assert!(timestamp_convert("next tuesday")
            .unwrap_err()
            .contains("neither"));
    }

    #[test]
    fn relative_time_words() {
        assert_eq!(relative_time(0), "just now");
        assert_eq!(relative_time(30), "in 30 seconds");
        assert_eq!(relative_time(90), "in 2 minutes");
        assert_eq!(relative_time(-3600), "1 hour ago");
        assert_eq!(relative_time(-172_800), "2 days ago");
        assert_eq!(relative_time(100 * 31_536_000), "in 100 years");
    }

    // ── UUID ──

    #[test]
    fn uuid_generate_produces_valid_unique_ids() {
        let v4 = uuid_generate(UuidVersion::V4, 3);
        assert_eq!(v4.lines().count(), 3);
        let parsed: Vec<uuid::Uuid> = v4
            .lines()
            .map(|line| uuid::Uuid::parse_str(line).unwrap())
            .collect();
        assert!(parsed.windows(2).all(|pair| pair[0] != pair[1]), "unique");
        assert_eq!(parsed[0].get_version_num(), 4);
        let v7 = uuid_generate(UuidVersion::V7, 2);
        let parsed7: Vec<uuid::Uuid> = v7
            .lines()
            .map(|line| uuid::Uuid::parse_str(line).unwrap())
            .collect();
        assert_eq!(parsed7[0].get_version_num(), 7);
        // The count is clamped to something modal-sized.
        assert_eq!(uuid_generate(UuidVersion::V4, 0).lines().count(), 1);
        assert_eq!(uuid_generate(UuidVersion::V4, 500).lines().count(), 100);
    }

    // ── JSON ↔ YAML ↔ TOML ──

    #[test]
    fn convert_config_detects_and_round_trips() {
        let json = r#"{"name": "app", "retries": 3, "nested": {"on": true}}"#;
        // JSON → YAML.
        let (yaml, detected) = convert_config(json, ConfigFormat::Yaml).unwrap();
        assert_eq!(detected, ConfigFormat::Json);
        assert!(yaml.contains("name: app"), "{yaml}");
        assert!(yaml.contains("retries: 3"), "{yaml}");
        // YAML → TOML.
        let (toml_text, detected) = convert_config(&yaml, ConfigFormat::Toml).unwrap();
        assert_eq!(detected, ConfigFormat::Yaml);
        assert!(toml_text.contains("retries = 3"), "{toml_text}");
        // TOML → JSON closes the triangle with the same values.
        let (back, detected) = convert_config(&toml_text, ConfigFormat::Json).unwrap();
        assert_eq!(detected, ConfigFormat::Toml);
        let value: serde_json::Value = serde_json::from_str(&back).unwrap();
        assert_eq!(value["name"], "app");
        assert_eq!(value["nested"]["on"], true);
    }

    #[test]
    fn convert_config_to_itself_normalizes() {
        let (pretty, detected) = convert_config(r#"{"b":1,"a":2}"#, ConfigFormat::Json).unwrap();
        assert_eq!(detected, ConfigFormat::Json);
        assert!(pretty.contains('\n'), "re-printed with indentation");
        // Key order survives (preserve_order is on in this build).
        assert!(pretty.find("\"b\"").unwrap() < pretty.find("\"a\"").unwrap());
    }

    #[test]
    fn convert_config_errors_are_readable() {
        assert!(convert_config("::: garbage :::", ConfigFormat::Json)
            .unwrap_err()
            .contains("Could not parse"));
        // A bare array cannot be TOML (a top-level table is required).
        let (yaml, _) = convert_config("[1, 2]", ConfigFormat::Yaml).unwrap();
        assert!(convert_config(&yaml, ConfigFormat::Toml)
            .unwrap_err()
            .contains("top-level table"));
    }

    // ── Converters ──

    #[test]
    fn convert_number_base_reads_prefixes_and_shows_all() {
        let text = convert_number_base("0xff").unwrap();
        assert!(text.contains("DEC: 255"), "{text}");
        assert!(text.contains("HEX: 0xff"), "{text}");
        assert!(text.contains("OCT: 0o377"), "{text}");
        assert!(text.contains("BIN: 0b11111111"), "{text}");
        assert!(text.contains("Parsed as base 16"));
        // Negative numbers keep the sign; bare digits are decimal.
        let text = convert_number_base("-10").unwrap();
        assert!(text.contains("DEC: -10"), "{text}");
        assert!(text.contains("HEX: 0xa"), "{text}");
        // Underscores as separators and a binary round trip (the numeric lines agree; only
        // the "Parsed as base" note differs).
        let binary = convert_number_base("0b1010_1010").unwrap();
        let decimal = convert_number_base("170").unwrap();
        for index in 0..4 {
            assert_eq!(
                binary.lines().nth(index),
                decimal.lines().nth(index),
                "line {index}"
            );
        }
        // Errors name the base.
        assert!(convert_number_base("0xnope")
            .unwrap_err()
            .contains("base-16"));
        assert!(convert_number_base("hello")
            .unwrap_err()
            .contains("base-10"));
    }

    #[test]
    fn convert_data_size_both_directions() {
        // Bytes in, human out (IEC and SI agree to differ).
        let text = convert_data_size("1536").unwrap();
        assert!(text.contains("Bytes: 1,536"), "{text}");
        assert!(text.contains("IEC:  1.5 KiB"), "{text}");
        assert!(text.contains("SI:   1.54 kB"), "{text}");
        // Human in, bytes out.
        let text = convert_data_size("1.5 KiB").unwrap();
        assert!(text.contains("Bytes: 1,536"), "{text}");
        assert_eq!(
            convert_data_size("2 MB").unwrap(),
            convert_data_size("2000000")
                .unwrap()
                .replace("SI:   2 MB\n", "")
        );
        // Case-insensitive unit.
        assert!(convert_data_size("1GiB")
            .unwrap()
            .contains("Bytes: 1,073,741,824"));
        // Errors.
        assert!(convert_data_size("").unwrap_err().contains("byte count"));
        assert!(convert_data_size("5 Zib")
            .unwrap_err()
            .contains("not a unit"));
        assert!(convert_data_size("1.5 bytes")
            .unwrap_err()
            .contains("whole number"));
    }

    #[test]
    fn convert_color_parses_all_shorthands() {
        // #rgb expands each digit.
        let text = convert_color("#f00").unwrap();
        assert!(text.contains("HEX:  #ff0000"), "{text}");
        assert!(text.contains("RGB:  rgb(255, 0, 0)"), "{text}");
        // #rrggbb and #rrggbbaa.
        assert!(convert_color("#00ff0080")
            .unwrap()
            .contains("HEX:  #00ff0080"));
        // rgb() and rgba() (alpha as 0–1 or percent).
        assert_eq!(
            convert_color("rgb(255, 0, 0)").unwrap(),
            convert_color("#ff0000").unwrap()
        );
        let text = convert_color("rgba(0, 0, 255, 0.5)").unwrap();
        assert!(text.contains("HEX:  #0000ff80"), "{text}");
        // HSL output is present and sane for a primary color.
        assert!(convert_color("#f00")
            .unwrap()
            .contains("HSL:  hsl(0, 100%, 50%)"));
        // Errors.
        assert!(convert_color("#12345").unwrap_err().contains("digits"));
        assert!(convert_color("rgb(1, 2)")
            .unwrap_err()
            .contains("components"));
        assert!(convert_color("purple").unwrap_err().contains("not a color"));
    }

    // ── Cron ──

    #[test]
    fn cron_parse_accepts_the_standard_syntax() {
        // Every field variant: `*`, list, range, step, name.
        let schedule = cron_parse("0,30 9-17 * jan fri").unwrap();
        assert!(schedule.minutes & 1 != 0 && schedule.minutes & (1 << 30) != 0);
        assert!(schedule.hours & (1 << 9) != 0 && schedule.hours & (1 << 17) != 0);
        // Sunday as both 0 and 7.
        assert_eq!(
            cron_parse("* * * * 0").unwrap().dows,
            cron_parse("* * * * 7").unwrap().dows
        );
        // Aliases expand to the classic field sets.
        let alias = cron_parse("@daily").unwrap();
        let explicit = cron_parse("0 0 * * *").unwrap();
        assert_eq!(
            (
                alias.minutes,
                alias.hours,
                alias.days,
                alias.months,
                alias.dows
            ),
            (
                explicit.minutes,
                explicit.hours,
                explicit.days,
                explicit.months,
                explicit.dows
            )
        );
        // Errors carry the problem.
        assert!(cron_parse("* * * *").unwrap_err().contains("5 fields"));
        assert!(cron_parse("99 * * * *")
            .unwrap_err()
            .contains("out of range"));
        assert!(cron_parse("@reboot").unwrap_err().contains("reboot"));
        assert!(cron_parse("*/0 * * * *").unwrap_err().contains("step"));
        assert!(cron_parse("90 * * * *")
            .unwrap_err()
            .contains("out of range"));
    }

    #[test]
    fn cron_describe_reads_like_a_sentence() {
        let describe = |expression| cron_describe(&cron_parse(expression).unwrap());
        assert_eq!(describe("* * * * *"), "Every minute, every day");
        assert_eq!(describe("*/5 * * * *"), "Every 5 minutes, every day");
        assert_eq!(
            describe("0 9 * * mon-fri"),
            "At 09:00, Monday through Friday"
        );
        assert_eq!(describe("0 0 1 1 *"), "At 00:00, 1 in jan");
    }

    #[test]
    fn cron_next_runs_are_soon_and_ordered() {
        use chrono::Timelike;
        // Every minute: the next run is within a minute.
        let schedule = cron_parse("* * * * *").unwrap();
        let now = chrono::Local::now().naive_local();
        let next = schedule.next_after(now).unwrap();
        let delta = (next - now).num_seconds();
        assert!(
            (0..=60).contains(&delta),
            "next minute within 60s, got {delta}"
        );
        // A fixed-time schedule walks forward day by day.
        let schedule = cron_parse("30 4 * * *").unwrap();
        let mut cursor = now;
        let first = schedule.next_after(cursor).unwrap();
        assert_eq!(first.hour(), 4);
        assert_eq!(first.minute(), 30);
        cursor = first;
        let second = schedule
            .next_after(cursor + chrono::Duration::minutes(1))
            .unwrap();
        assert_eq!((second - first).num_minutes(), 24 * 60);
    }

    #[test]
    fn cron_impossible_dates_error_cleanly() {
        // Feb 31 never exists — the explainer reports it instead of hanging.
        let error = cron_explain("0 0 31 2 *", 3).unwrap_err();
        assert!(error.contains("never matches"), "{error}");
    }

    #[test]
    fn cron_explain_renders_a_block() {
        let block = cron_explain("*/10 * * * *", 3).unwrap();
        assert!(block.starts_with("Meaning: Every 10 minutes"), "{block}");
        assert!(block.contains("Next runs (local):"));
        assert_eq!(block.lines().count(), 5, "meaning + header + 3 runs");
    }
}
