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
}
