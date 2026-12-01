//! Casing conversions using Unicode-XID-aware segmentation. `heck` is deliberately not
//! used — it is not Unicode-XID-correct, which correct identifier allocation requires.

/// Convert `raw` to `PascalCase` (for types and variants).
pub fn to_pascal_case(raw: &str) -> String {
    let words = words_or_symbols(raw);
    if words.is_empty() {
        return "Generated".to_owned();
    }
    words
        .into_iter()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

/// Convert `raw` to `snake_case` (for fields, methods, modules).
pub fn to_snake_case(raw: &str) -> String {
    let words = words_or_symbols(raw);
    if words.is_empty() {
        "generated".to_owned()
    } else {
        words.join("_")
    }
}

/// The words of `raw`, led by `minus`/`plus` when `raw` starts with a sign; for a value with no
/// letters or digits at all (an enum value such as `*`
/// or `#`), the names of its ASCII symbols instead, so it still gets a distinct, readable name
/// rather than the shared `Generated` fallback.
fn words_or_symbols(raw: &str) -> Vec<String> {
    let mut found = words(raw);
    if !found.is_empty() {
        // A leading sign is meaning, not a separator: `-Infinity` and `Infinity`, or a
        // descending `-created_at` sort key and `created_at`, must not share a name.
        let sign = match raw.trim_start().chars().next() {
            Some('-') => Some("minus"),
            Some('+') => Some("plus"),
            _ => None,
        };
        if let Some(sign) = sign {
            found.insert(0, sign.to_owned());
        }
        return found;
    }
    raw.chars()
        .filter(|ch| !ch.is_whitespace())
        .map(symbol_name)
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
        .into_iter()
        .flat_map(|name| name.split('_'))
        .map(str::to_owned)
        .collect()
}

/// The name of an ASCII punctuation character, or `None` for anything else.
fn symbol_name(ch: char) -> Option<&'static str> {
    Some(match ch {
        '!' => "exclamation",
        '"' => "quote",
        '#' => "hash",
        '$' => "dollar",
        '%' => "percent",
        '&' => "ampersand",
        '\'' => "apostrophe",
        '(' => "left_paren",
        ')' => "right_paren",
        '*' => "asterisk",
        '+' => "plus",
        ',' => "comma",
        '-' => "minus",
        '.' => "dot",
        '/' => "slash",
        ':' => "colon",
        ';' => "semicolon",
        '<' => "less_than",
        '=' => "equals",
        '>' => "greater_than",
        '?' => "question",
        '@' => "at",
        '[' => "left_bracket",
        '\\' => "backslash",
        ']' => "right_bracket",
        '^' => "caret",
        '_' => "underscore",
        '`' => "backtick",
        '{' => "left_brace",
        '|' => "pipe",
        '}' => "right_brace",
        '~' => "tilde",
        _ => return None,
    })
}

/// The lower-cased ASCII words of `raw`. A word ends at a separator and before a capital that
/// follows a lowercase letter (`getAccount`). A digit continues the run it sits in, so
/// `top10Results` is `top10` + `results`. A run of capitals joins the word after it
/// (`OAuthClient` is `oauth` + `client`, `ETag` is `etag`) unless the run holds a digit: such
/// a run is an acronym of its own and ends before the capital that starts the next word, so
/// `M2MClient` is `m2m` + `client` and `2FA` is `2fa`.
fn words(raw: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous_lowercase = false;
    let mut acronym_has_digit = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if !ch.is_ascii_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            previous_lowercase = false;
            acronym_has_digit = false;
            continue;
        }
        if ch.is_ascii_uppercase() && !current.is_empty() {
            let starts_word = chars.peek().is_some_and(char::is_ascii_lowercase);
            if previous_lowercase || (acronym_has_digit && starts_word) {
                words.push(std::mem::take(&mut current));
                acronym_has_digit = false;
            }
        }
        if ch.is_ascii_digit() {
            acronym_has_digit |= !previous_lowercase;
        } else {
            previous_lowercase = ch.is_ascii_lowercase();
        }
        current.push(ch.to_ascii_lowercase());
    }

    if !current.is_empty() {
        words.push(current);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::{to_pascal_case, to_snake_case};

    #[test]
    fn symbol_only_values_are_named_by_their_symbols() {
        assert_eq!(to_pascal_case("*"), "Asterisk");
        assert_eq!(to_pascal_case("#"), "Hash");
        assert_eq!(to_pascal_case("+1"), "Plus1");
        assert_eq!(to_pascal_case("-Infinity"), "MinusInfinity");
        assert_eq!(to_snake_case("-created_at"), "minus_created_at");
        assert_eq!(to_pascal_case("in-progress"), "InProgress");
        assert_eq!(to_pascal_case("<="), "LessThanEquals");
        assert_eq!(to_snake_case("-"), "minus");
        // No letters, digits or ASCII symbols: the generic fallback remains.
        assert_eq!(to_pascal_case(""), "Generated");
        assert_eq!(to_pascal_case("日本"), "Generated");
    }

    #[test]
    fn a_capital_run_with_a_digit_is_one_acronym() {
        assert_eq!(
            to_snake_case("createServiceIdentityM2MClient"),
            "create_service_identity_m2m_client"
        );
        assert_eq!(
            to_pascal_case("createServiceIdentityM2MClient"),
            "CreateServiceIdentityM2mClient"
        );
        assert_eq!(
            to_snake_case("getServiceIdentityM2MConfiguration"),
            "get_service_identity_m2m_configuration"
        );
        assert_eq!(
            to_pascal_case("getServiceIdentityM2MConfiguration"),
            "GetServiceIdentityM2mConfiguration"
        );
        assert_eq!(to_snake_case("getM2M"), "get_m2m");
        assert_eq!(to_snake_case("B2BCustomer"), "b2b_customer");
        assert_eq!(to_snake_case("S3Bucket"), "s3_bucket");
        assert_eq!(to_snake_case("EC2Instance"), "ec2_instance");
        assert_eq!(to_pascal_case("2FA"), "2fa");
        assert_eq!(to_snake_case("2FAToken"), "2fa_token");
        assert_eq!(to_snake_case("m2m_client"), "m2m_client");
        assert_eq!(to_pascal_case("M2mClient"), "M2mClient");
    }

    #[test]
    fn a_digit_after_lowercase_letters_stays_in_their_word() {
        assert_eq!(to_snake_case("top10Results"), "top10_results");
        assert_eq!(to_snake_case("version2Response"), "version2_response");
        assert_eq!(to_snake_case("list10DlcBrands"), "list10_dlc_brands");
        assert_eq!(to_snake_case("sha256Hex"), "sha256_hex");
        assert_eq!(to_snake_case("IPv4Address"), "ipv4_address");
        assert_eq!(to_snake_case("OAuth2Client"), "oauth2_client");
        assert_eq!(to_snake_case("create2FAChallenge"), "create2_fachallenge");
    }

    #[test]
    fn a_capital_run_without_a_digit_joins_the_next_word() {
        assert_eq!(to_snake_case("OAuthClient"), "oauth_client");
        assert_eq!(to_pascal_case("OAuthClient"), "OauthClient");
        assert_eq!(to_snake_case("OAuth"), "oauth");
        assert_eq!(to_snake_case("ETag"), "etag");
        assert_eq!(to_snake_case("HTTPServer"), "httpserver");
        assert_eq!(to_snake_case("X-Request-ID"), "x_request_id");
        assert_eq!(to_snake_case("getAccount"), "get_account");
        assert_eq!(to_pascal_case("sendMessage"), "SendMessage");
    }
}
