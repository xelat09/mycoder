//! Masking of secrets in agent stderr.

/// Hidden characters (issued in place of secret values).
pub(crate) const MASK: &str = "••••";

/// It seems like the name of env has a secret (look at the name separated by `_`). usage fingerprint word
/// Among (`agent_panel::usage`'s `CREDENTIAL_WORDS`), only the words whose value itself is secret. Connection destination
/// Do not hide the location (URL/HOME) as it is necessary to read the reason.
pub(crate) fn is_secret_variable(name: &str) -> bool {
    const SECRET_WORDS: &[&str] = &[
        "KEY",
        "APIKEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "CREDENTIALS",
        "AUTH",
        "OAUTH",
        "BEARER",
        "COOKIE",
        "HEADER",
        "HEADERS",
    ];
    name.to_ascii_uppercase()
        .split('_')
        .any(|word| SECRET_WORDS.contains(&word))
}

/// Hide something that seems secret from the stderr line: The value of the secret name (6 or more characters) from the env passed to the agent,
/// Well-known key shapes (16 or more characters such as `sk-…`, `ghp_…`, `xoxb-…`, `AKIA…`, `AIza…`, etc.) and the word after `Bearer`.
/// Since it is possible that some data may be missed, the premise is to display it only on the screen (not save it) even after turning it face down.
pub fn mask_secrets<'a>(
    lines: Vec<String>,
    env: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> Vec<String> {
    let mut secrets: Vec<&str> = env
        .into_iter()
        .filter(|(name, value)| is_secret_variable(name) && value.chars().count() >= 6)
        .map(|(_, value)| value.as_str())
        .collect();
    // Disappear from the long value (if the short value is part of the long value, the long value will be missed).
    secrets.sort_by_key(|value| std::cmp::Reverse(value.len()));
    lines
        .into_iter()
        .map(|line| {
            let line = secrets
                .iter()
                .fold(line, |line, secret| line.replace(secret, MASK));
            mask_token_shapes(&line)
        })
        .collect()
}

/// Cover up the well-known key-shaped word and the word following `Bearer` (separators are spaces, quotation marks, `=`, `:`, `,`).
pub(crate) fn mask_token_shapes(line: &str) -> String {
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_",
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
        "AKIA",
        "AIza",
    ];
    let is_delimiter =
        |character: char| character.is_whitespace() || "\"'`=:,;()[]{}<>".contains(character);
    let mut masked = String::with_capacity(line.len());
    let mut word = String::new();
    let mut after_bearer = false;
    let flush = |word: &mut String, masked: &mut String, after_bearer: &mut bool| {
        if word.is_empty() {
            return;
        }
        let shaped =
            word.chars().count() >= 16 && PREFIXES.iter().any(|prefix| word.starts_with(prefix));
        if shaped || *after_bearer {
            masked.push_str(MASK);
        } else {
            masked.push_str(word);
        }
        *after_bearer = word.eq_ignore_ascii_case("bearer");
        word.clear();
    };
    for character in line.chars() {
        if is_delimiter(character) {
            flush(&mut word, &mut masked, &mut after_bearer);
            masked.push(character);
        } else {
            word.push(character);
        }
    }
    flush(&mut word, &mut masked, &mut after_bearer);
    masked
}
