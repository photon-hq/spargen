//! The small set of dispatch routines shared within a generated client: build URL →
//! attach auth → send → classify status → decode. Sharing happens *within* a generated client
//! (not via a shared crate), so per-operation functions stay thin `#[inline]` shims.
//!
//! URL/send/classification are non-generic; only body decode is generic, monomorphized once per
//! distinct body type — the one place monomorphization is unavoidable.

use std::convert::Infallible;

use bytes::Bytes;
use reqwest::header::HeaderValue;
use reqwest::{Request, RequestBuilder, Response, Url};
use secrecy::{ExposeSecret, SecretString};
use serde::de::DeserializeOwned;

use crate::{AuthKind, AuthScheme, ClientCore, Credential, Error, ResponseValue, TransportError};

/// Build a request URL from the base URL and a pre-rendered path plus pre-encoded query
/// fragments. Paths compile to static segment concatenation — no runtime regex. Non-generic.
///
/// `query` holds complete `name=value` fragments that the parameter helpers have already
/// percent-encoded. They are installed verbatim rather than through `query_pairs_mut`, which would
/// re-encode the style delimiters and make a `,` that joins two array items indistinguishable from
/// a `,` inside one of them.
pub fn build_url(
    core: &ClientCore,
    path: &str,
    query: &[String],
) -> Result<Url, Error<Infallible>> {
    build_url_on(core, None, path, query)
}

/// As [`build_url`], but against an optional per-operation server override. An absolute override
/// replaces the client's base URL; a relative one is joined onto it.
pub fn build_url_on(
    core: &ClientCore,
    server: Option<&str>,
    path: &str,
    query: &[String],
) -> Result<Url, Error<Infallible>> {
    let mut url = base_for(core, server)?;
    let base_path = url.path().trim_end_matches('/');
    let request_path = path.trim_start_matches('/');
    let joined = if base_path.is_empty() {
        format!("/{request_path}")
    } else if request_path.is_empty() {
        base_path.to_owned()
    } else {
        format!("{base_path}/{request_path}")
    };
    // `Url::set_path` leaves `%`, `;`, `=`, `,` and `.` alone, so pre-encoded values and the
    // `matrix`/`label` style prefixes survive it unchanged.
    url.set_path(&joined);
    append_query(&mut url, query);
    Ok(url)
}

/// Resolve the base URL for one request: the client's own, or a per-operation server override.
fn base_for(core: &ClientCore, server: Option<&str>) -> Result<Url, Error<Infallible>> {
    match server {
        None => Ok(core.base_url().clone()),
        Some(server) => match Url::parse(server) {
            Ok(absolute) => Ok(absolute),
            // A relative override is resolved against the client's base URL.
            Err(_) => core
                .base_url()
                .join(server)
                .map_err(Error::request_construction),
        },
    }
}

/// Append pre-encoded fragments to a URL, preserving any query the base URL already carried.
fn append_query(url: &mut Url, query: &[String]) {
    if query.is_empty() {
        return;
    }
    let joined = match url.query() {
        Some(existing) if !existing.is_empty() => format!("{existing}&{}", query.join("&")),
        _ => query.join("&"),
    };
    url.set_query(Some(&joined));
}

/// Build a URL whose entire query string is owned by an OpenAPI 3.2 `in: querystring` parameter.
/// Both forms replace any query embedded in the selected server URL.
pub fn build_url_with_query_string(
    core: &ClientCore,
    path: &str,
    query: &[String],
    query_string: Option<&str>,
) -> Result<Url, Error<Infallible>> {
    build_url_with_query_string_on(core, None, path, query, query_string)
}

/// As [`build_url_with_query_string`], but against an optional per-operation server override.
pub fn build_url_with_query_string_on(
    core: &ClientCore,
    server: Option<&str>,
    path: &str,
    query: &[String],
    query_string: Option<&str>,
) -> Result<Url, Error<Infallible>> {
    let mut url = build_url_on(core, server, path, &[])?;
    // `in: querystring` owns the complete query. A query embedded in the selected server URL must
    // not leak into that value.
    url.set_query(None);
    append_query(&mut url, query);
    if let Some(query_string) = query_string {
        let joined = match url.query() {
            Some(existing) if !existing.is_empty() => format!("{existing}&{query_string}"),
            _ => query_string.to_owned(),
        };
        url.set_query(Some(&joined));
    }
    Ok(url)
}

/// Attach credentials for an operation's security requirement. `requirements` is an OR
/// of alternatives, each an AND of schemes; the first alternative whose schemes all have a
/// registered credential wins, deterministically. An empty alternative (`{}` in the spec) marks
/// security optional and always satisfies. If no alternative is satisfiable the request fails
/// before it is sent — a request-construction error, never a silent 401.
pub async fn attach_auth(
    core: &ClientCore,
    request: RequestBuilder,
    requirements: &[&[AuthScheme]],
) -> Result<RequestBuilder, Error<Infallible>> {
    if requirements.is_empty() {
        return Ok(request);
    }
    let Some(alternative) = requirements.iter().find(|alternative| {
        alternative.iter().all(|scheme| {
            // `mutualTLS` is satisfied by the transport's client certificate, so it never needs a
            // registered credential and never blocks an alternative from being chosen.
            matches!(scheme.kind, AuthKind::MutualTls) || core.credential(scheme.name).is_some()
        })
    }) else {
        let mut names: Vec<&str> = requirements
            .iter()
            .flat_map(|alternative| alternative.iter().map(|scheme| scheme.name))
            .collect();
        names.sort_unstable();
        names.dedup();
        return Err(Error::request_message(format!(
            "no registered credential satisfies the operation's security requirement \
             (schemes: {})",
            names.join(", ")
        )));
    };
    let mut request = request;
    for scheme in *alternative {
        if matches!(scheme.kind, AuthKind::MutualTls) {
            continue;
        }
        // Present by construction: the alternative was selected because every scheme resolves.
        let Some(credential) = core.credential(scheme.name) else {
            continue;
        };
        request = apply_credential(request, scheme, credential).await?;
    }
    Ok(request)
}

async fn apply_credential(
    request: RequestBuilder,
    scheme: &AuthScheme,
    credential: &Credential,
) -> Result<RequestBuilder, Error<Infallible>> {
    // A provider yields a single secret, usable anywhere a bearer token or apiKey fits.
    let token: Option<SecretString> = match credential {
        Credential::Bearer(secret) | Credential::ApiKey(secret) => Some(secret.clone()),
        Credential::Provider(provider) => {
            Some(provider().await.map_err(Error::request_construction)?)
        }
        Credential::Basic { .. } => None,
    };
    match scheme.kind {
        AuthKind::Basic => match credential {
            Credential::Basic { username, password } => {
                Ok(request.basic_auth(username, Some(password.expose_secret())))
            }
            _ => Err(credential_mismatch(scheme.name, "http basic")),
        },
        AuthKind::Bearer => match token {
            Some(token) => Ok(request.bearer_auth(token.expose_secret())),
            None => Err(credential_mismatch(scheme.name, "bearer")),
        },
        AuthKind::ApiKeyHeader(name) => match token {
            Some(token) => Ok(request.header(name, sensitive_value(token.expose_secret())?)),
            None => Err(credential_mismatch(scheme.name, "apiKey")),
        },
        AuthKind::ApiKeyQuery(name) => match token {
            Some(token) => Ok(request.query(&[(name, token.expose_secret())])),
            None => Err(credential_mismatch(scheme.name, "apiKey")),
        },
        // Satisfied by the transport; `attach_auth` never reaches this arm.
        AuthKind::MutualTls => Ok(request),
        AuthKind::ApiKeyCookie(name) => match token {
            Some(token) => {
                let cookie = format!("{name}={}", token.expose_secret());
                Ok(request.header(reqwest::header::COOKIE, sensitive_value(&cookie)?))
            }
            None => Err(credential_mismatch(scheme.name, "apiKey")),
        },
    }
}

fn sensitive_value(secret: &str) -> Result<HeaderValue, Error<Infallible>> {
    let mut value = HeaderValue::from_str(secret).map_err(Error::request_construction)?;
    value.set_sensitive(true);
    Ok(value)
}

fn credential_mismatch(scheme: &str, kind: &str) -> Error<Infallible> {
    Error::request_message(format!(
        "the credential registered for security scheme `{scheme}` cannot satisfy its `{kind}` type"
    ))
}

/// Send a prepared request through the core's transport [`crate::HttpBackend`], mapping
/// transport/timeout/protocol/redirect failures into the taxonomy. The backend reports failures as
/// a [`crate::TransportError`] wrapping the originating `reqwest::Error`; that error is run back
/// through [`Error::from_reqwest`] here, so classification is identical to executing directly on the
/// reqwest client. Non-generic.
///
/// The request's `Idempotency-Key` header is recorded on the response
/// ([`crate::SentIdempotencyKey`]) and on a transport failure, unless the backend reported the key
/// it sent, so every later error keeps it ([`Error::idempotency_key`]).
pub async fn send(core: &ClientCore, request: Request) -> Result<Response, Error<Infallible>> {
    let idempotency_key = request
        .headers()
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .filter(|key| !key.is_empty())
        .map(str::to_owned);
    match core.backend().execute(request).await {
        Ok(response) => Ok(record_idempotency_key(response, idempotency_key)),
        Err(error) => Err(Error::from_transport(
            error.or_idempotency_key(idempotency_key),
        )),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn record_idempotency_key(mut response: Response, idempotency_key: Option<String>) -> Response {
    let Some(key) = idempotency_key else {
        return response;
    };
    if response
        .extensions()
        .get::<crate::SentIdempotencyKey>()
        .is_none()
    {
        response
            .extensions_mut()
            .insert(crate::SentIdempotencyKey::new(key));
    }
    response
}

#[cfg(target_arch = "wasm32")]
fn record_idempotency_key(response: Response, _idempotency_key: Option<String>) -> Response {
    response
}

/// The `Idempotency-Key` the request behind `response` was sent with, as [`send`] or the backend
/// recorded it. Generated code reads it before consuming the body, to keep it on the errors it
/// builds from that body.
#[cfg(not(target_arch = "wasm32"))]
pub fn sent_idempotency_key(response: &Response) -> Option<String> {
    response
        .extensions()
        .get::<crate::SentIdempotencyKey>()
        .map(|key| key.as_str().to_owned())
}

/// The `Idempotency-Key` the request behind `response` was sent with. Always `None` on `wasm32`,
/// where reqwest's responses carry no extensions.
#[cfg(target_arch = "wasm32")]
pub fn sent_idempotency_key(_response: &Response) -> Option<String> {
    None
}

/// Read a whole body. A failure while reading keeps the request's `Idempotency-Key`.
pub(crate) async fn read_body<E>(
    response: Response,
    idempotency_key: Option<&str>,
) -> Result<Bytes, Error<E>> {
    response.bytes().await.map_err(|error| {
        Error::from_transport(
            TransportError::new(error).or_idempotency_key(idempotency_key.map(str::to_owned)),
        )
    })
}

/// Decode a success response body into `T`, wrapping it with status and headers. Monomorphized once
/// per body type. Decode failures become [`Error::Decode`] with the serde path and a capped body.
pub async fn decode_success<T>(
    _core: &ClientCore,
    response: Response,
) -> Result<ResponseValue<T>, Error<Infallible>>
where
    T: DeserializeOwned,
{
    let status = response.status();
    let headers = response.headers().clone();
    let idempotency_key = sent_idempotency_key(&response);
    let body = read_body(response, idempotency_key.as_deref()).await?;
    match serde_json::from_slice::<T>(&body) {
        Ok(value) => Ok(ResponseValue::new(status, headers, value)),
        Err(error) => Err(Error::Decode {
            status,
            headers,
            path: error.to_string(),
            body,
            truncated: false,
            idempotency_key,
        }),
    }
}

/// Decode a raw UTF-8 success body as the JSON string value described by a textual OpenAPI media
/// type. Converting through `Value::String` keeps generated string enums and string formats typed
/// while avoiding JSON's quote requirement on the wire.
pub async fn decode_success_text<T>(
    _core: &ClientCore,
    response: Response,
) -> Result<ResponseValue<T>, Error<Infallible>>
where
    T: DeserializeOwned,
{
    let status = response.status();
    let headers = response.headers().clone();
    let idempotency_key = sent_idempotency_key(&response);
    let body = read_body(response, idempotency_key.as_deref()).await?;
    match decode_text_body::<T>(&body) {
        Ok(value) => Ok(ResponseValue::new(status, headers, value)),
        Err(path) => Err(Error::Decode {
            status,
            headers,
            path,
            body,
            truncated: false,
            idempotency_key,
        }),
    }
}

/// Decode a raw binary success body without attempting JSON deserialization.
pub async fn decode_success_bytes(
    _core: &ClientCore,
    response: Response,
) -> Result<ResponseValue<Bytes>, Error<Infallible>> {
    let status = response.status();
    let headers = response.headers().clone();
    let idempotency_key = sent_idempotency_key(&response);
    let body = read_body(response, idempotency_key.as_deref()).await?;
    Ok(ResponseValue::new(status, headers, body))
}

/// Deserialize a raw UTF-8 body through a JSON string value. Exposed to the generated shim so
/// multi-status response variants use exactly the same textual codec as single-body responses.
pub fn decode_text_body<T>(body: &[u8]) -> Result<T, String>
where
    T: DeserializeOwned,
{
    let text = std::str::from_utf8(body).map_err(|error| error.to_string())?;
    serde_json::from_value(serde_json::Value::String(text.to_owned()))
        .map_err(|error| error.to_string())
}

/// Read a success response body whole, returning its status, headers, and raw bytes so generated
/// code can select the matching per-status variant and decode it. Non-generic: the per-variant
/// `serde_json::from_slice` (and the error taxonomy on failure) stays in the thin generated shim,
/// which owns the status→variant table and its distinct body types.
pub async fn read_success_body(
    response: Response,
) -> Result<(reqwest::StatusCode, reqwest::header::HeaderMap, Bytes), Error<Infallible>> {
    let status = response.status();
    let headers = response.headers().clone();
    let idempotency_key = sent_idempotency_key(&response);
    let body = read_body(response, idempotency_key.as_deref()).await?;
    Ok((status, headers, body))
}

/// Read a non-success response body capped at `max_error_body`, returning its status, headers, the
/// (capped) bytes, and whether they were truncated. Generated code for a multi-status error enum
/// picks the documented variant by status and decodes it (→ [`Error::Api`], or [`Error::Decode`] on
/// parse failure); a status matching no documented selector becomes [`Error::UnexpectedStatus`].
/// The `E` parameter only threads the taxonomy through a transport failure while reading.
pub async fn read_error_body<E>(
    core: &ClientCore,
    response: Response,
) -> Result<(reqwest::StatusCode, reqwest::header::HeaderMap, Bytes, bool), Error<E>> {
    let status = response.status();
    let headers = response.headers().clone();
    let idempotency_key = sent_idempotency_key(&response);
    let (body, truncated) = read_capped(core, response, idempotency_key.as_deref()).await?;
    Ok((status, headers, body, truncated))
}

/// A status selector an operation documents as an error response. Generated code passes these as
/// static tables so classification distinguishes documented from undocumented statuses.
#[derive(Debug, Clone, Copy)]
pub enum StatusSpec {
    /// An exact status code, e.g. `404`.
    Exact(u16),
    /// A status range by leading digit, e.g. `Range(5)` for `5XX`.
    Range(u8),
    /// The `default` response — matches any status.
    Any,
}

impl StatusSpec {
    /// Whether the selector covers the given status.
    pub fn matches(self, status: reqwest::StatusCode) -> bool {
        match self {
            StatusSpec::Exact(code) => status.as_u16() == code,
            StatusSpec::Range(prefix) => status.as_u16() / 100 == u16::from(prefix),
            StatusSpec::Any => true,
        }
    }
}

/// Classify a non-success response: a documented status parses into the operation's typed error
/// body ([`Error::Api`], #6, falling back to [`Error::Decode`] on parse failure); an undocumented
/// status becomes [`Error::UnexpectedStatus`] (#7) with the raw body preserved. Retains at most
/// `max_error_body` bytes either way.
pub async fn classify_error<E>(
    core: &ClientCore,
    response: Response,
    documented: &[StatusSpec],
) -> Error<E>
where
    E: DeserializeOwned,
{
    let status = response.status();
    let headers = response.headers().clone();
    let idempotency_key = sent_idempotency_key(&response);
    match read_capped(core, response, idempotency_key.as_deref()).await {
        Ok((body, truncated)) => {
            if documented.iter().any(|spec| spec.matches(status)) {
                match serde_json::from_slice::<E>(&body) {
                    Ok(value) => Error::Api(
                        ResponseValue::new(status, headers, value)
                            .with_idempotency_key(idempotency_key),
                    ),
                    Err(error) => Error::Decode {
                        status,
                        headers,
                        path: error.to_string(),
                        body,
                        truncated,
                        idempotency_key,
                    },
                }
            } else {
                Error::UnexpectedStatus {
                    status,
                    headers,
                    body,
                    idempotency_key,
                }
            }
        }
        Err(error) => error,
    }
}

/// Classify a documented textual error body, preserving the same cap and taxonomy as JSON errors.
pub async fn classify_error_text<E>(
    core: &ClientCore,
    response: Response,
    documented: &[StatusSpec],
) -> Error<E>
where
    E: DeserializeOwned,
{
    let status = response.status();
    let headers = response.headers().clone();
    let idempotency_key = sent_idempotency_key(&response);
    match read_capped(core, response, idempotency_key.as_deref()).await {
        Ok((body, truncated)) => {
            if documented.iter().any(|spec| spec.matches(status)) {
                match decode_text_body::<E>(&body) {
                    Ok(value) => Error::Api(
                        ResponseValue::new(status, headers, value)
                            .with_idempotency_key(idempotency_key),
                    ),
                    Err(path) => Error::Decode {
                        status,
                        headers,
                        path,
                        body,
                        truncated,
                        idempotency_key,
                    },
                }
            } else {
                Error::UnexpectedStatus {
                    status,
                    headers,
                    body,
                    idempotency_key,
                }
            }
        }
        Err(error) => error,
    }
}

/// Classify a documented raw-byte error body without passing it through a structured decoder.
pub async fn classify_error_bytes(
    core: &ClientCore,
    response: Response,
    documented: &[StatusSpec],
) -> Error<Bytes> {
    let status = response.status();
    let headers = response.headers().clone();
    let idempotency_key = sent_idempotency_key(&response);
    match read_capped(core, response, idempotency_key.as_deref()).await {
        Ok((body, _truncated)) => {
            if documented.iter().any(|spec| spec.matches(status)) {
                Error::Api(
                    ResponseValue::new(status, headers, body).with_idempotency_key(idempotency_key),
                )
            } else {
                Error::UnexpectedStatus {
                    status,
                    headers,
                    body,
                    idempotency_key,
                }
            }
        }
        Err(error) => error,
    }
}

/// Wrap a non-success response as [`Error::UnexpectedStatus`] (#7) for operations that document no
/// error body at all, retaining at most `max_error_body` bytes.
pub async fn unexpected_status<E>(core: &ClientCore, response: Response) -> Error<E> {
    let status = response.status();
    let headers = response.headers().clone();
    let idempotency_key = sent_idempotency_key(&response);
    match read_capped(core, response, idempotency_key.as_deref()).await {
        Ok((body, _truncated)) => Error::UnexpectedStatus {
            status,
            headers,
            body,
            idempotency_key,
        },
        Err(error) => error,
    }
}

async fn read_capped<E>(
    core: &ClientCore,
    response: Response,
    idempotency_key: Option<&str>,
) -> Result<(Bytes, bool), Error<E>> {
    let cap = core.config().max_error_body;
    let bytes = read_body(response, idempotency_key).await?;
    if bytes.len() <= cap {
        Ok((bytes, false))
    } else {
        Ok((bytes.slice(..cap), true))
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::Arc;
    use std::task::{Context, Poll, Waker};

    use secrecy::SecretString;

    use crate::{AuthKind, AuthScheme, ClientCore, Credential, TokenFuture};

    use super::attach_auth;

    /// The static-credential paths never actually suspend, so a single poll with a noop waker is
    /// enough — no async runtime needed in the runtime's own test suite.
    fn poll_ready<F: Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("future was not immediately ready"),
        }
    }

    fn core() -> ClientCore {
        ClientCore::new("https://example.com").unwrap()
    }

    fn get(core: &ClientCore) -> reqwest::RequestBuilder {
        core.http()
            .request(reqwest::Method::GET, "https://example.com/op")
    }

    const BEARER: &[AuthScheme] = &[AuthScheme {
        name: "token",
        kind: AuthKind::Bearer,
    }];

    #[test]
    fn attaches_bearer_credential() {
        let mut core = core();
        core.set_credential("token", Credential::Bearer(SecretString::from("t0k")));
        let request = poll_ready(attach_auth(&core, get(&core), &[BEARER]))
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            request.headers()[reqwest::header::AUTHORIZATION],
            "Bearer t0k"
        );
    }

    #[test]
    fn attaches_provider_token_as_bearer() {
        let mut core = core();
        core.set_credential(
            "token",
            Credential::Provider(Arc::new(|| {
                Box::pin(async { Ok(SecretString::from("fresh")) }) as TokenFuture
            })),
        );
        let request = poll_ready(attach_auth(&core, get(&core), &[BEARER]))
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            request.headers()[reqwest::header::AUTHORIZATION],
            "Bearer fresh"
        );
    }

    #[test]
    fn attaches_api_key_query_from_first_satisfiable_alternative() {
        let mut core = core();
        core.set_credential("key", Credential::ApiKey(SecretString::from("k3y")));
        let request = poll_ready(attach_auth(
            &core,
            get(&core),
            &[
                BEARER,
                &[AuthScheme {
                    name: "key",
                    kind: AuthKind::ApiKeyQuery("api_key"),
                }],
            ],
        ))
        .unwrap()
        .build()
        .unwrap();
        assert_eq!(request.url().query(), Some("api_key=k3y"));
    }

    #[test]
    fn empty_alternative_marks_security_optional() {
        let core = core();
        let request = poll_ready(attach_auth(&core, get(&core), &[BEARER, &[]]))
            .unwrap()
            .build()
            .unwrap();
        assert!(request.headers().is_empty());
    }

    #[test]
    fn missing_credential_fails_before_send() {
        let core = core();
        let error = poll_ready(attach_auth(&core, get(&core), &[BEARER])).unwrap_err();
        assert!(error.to_string().contains("request construction"));
        let source = std::error::Error::source(&error).unwrap();
        assert!(source.to_string().contains("token"), "{source}");
    }

    #[test]
    fn mismatched_credential_kind_fails() {
        let mut core = core();
        core.set_credential(
            "token",
            Credential::Basic {
                username: "u".to_owned(),
                password: SecretString::from("p"),
            },
        );
        let error = poll_ready(attach_auth(&core, get(&core), &[BEARER])).unwrap_err();
        let source = std::error::Error::source(&error).unwrap();
        assert!(source.to_string().contains("bearer"), "{source}");
    }

    #[test]
    fn api_key_header_is_sensitive() {
        let mut core = core();
        core.set_credential("key", Credential::ApiKey(SecretString::from("k3y")));
        let request = poll_ready(attach_auth(
            &core,
            get(&core),
            &[&[AuthScheme {
                name: "key",
                kind: AuthKind::ApiKeyHeader("X-Api-Key"),
            }]],
        ))
        .unwrap()
        .build()
        .unwrap();
        let value = &request.headers()["X-Api-Key"];
        assert_eq!(value, "k3y");
        assert!(value.is_sensitive());
    }

    use super::{build_url, build_url_on, build_url_with_query_string, StatusSpec};

    fn core_at(base: &str) -> ClientCore {
        ClientCore::new(base).unwrap()
    }

    #[test]
    fn build_url_collapses_double_slash_at_join() {
        let core = core_at("https://example.com/");
        let url = build_url(&core, "/foo", &[]).unwrap();
        // Trailing base slash + leading path slash collapse to a single separator.
        assert_eq!(url.path(), "/foo");
        // An empty query must not stamp a trailing `?` onto the serialized URL.
        assert_eq!(url.as_str(), "https://example.com/foo");
    }

    #[test]
    fn build_url_preserves_base_path_prefix() {
        let core = core_at("https://example.com/api");
        let url = build_url(&core, "foo", &[]).unwrap();
        assert_eq!(url.path(), "/api/foo");
    }

    #[test]
    fn build_url_empty_path_keeps_base_path() {
        let prefixed = core_at("https://example.com/api");
        assert_eq!(build_url(&prefixed, "", &[]).unwrap().path(), "/api");

        let root = core_at("https://example.com");
        assert_eq!(build_url(&root, "", &[]).unwrap().path(), "/");
    }

    #[test]
    fn build_url_installs_pre_encoded_query_fragments_verbatim() {
        let core = core_at("https://example.com");
        // The caller has already encoded the data and left the style delimiter literal; the two
        // commas here must stay distinguishable all the way onto the wire.
        let url = build_url(
            &core,
            "/search",
            &["q=a%20b%26c".to_owned(), "tags=x%2Cy,z".to_owned()],
        )
        .unwrap();
        assert_eq!(url.query(), Some("q=a%20b%26c&tags=x%2Cy,z"));
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("q".to_owned(), "a b&c".to_owned()),
                ("tags".to_owned(), "x,y,z".to_owned()),
            ]
        );
    }

    #[test]
    fn build_url_appends_to_a_query_already_on_the_base_url() {
        let core = core_at("https://example.com?tenant=acme");
        let url = build_url(&core, "/search", &["q=rust".to_owned()]).unwrap();
        assert_eq!(url.query(), Some("tenant=acme&q=rust"));
    }

    #[test]
    fn build_url_keeps_matrix_and_label_prefixes_in_the_path() {
        let core = core_at("https://example.com");
        // `set_path` must not disturb `;`, `=`, `,` or an existing percent-triple.
        let url = build_url(&core, "/map/;position=B,150,R,100", &[]).unwrap();
        assert_eq!(url.path(), "/map/;position=B,150,R,100");
        let labelled = build_url(&core, "/files/.tar%2Egz", &[]).unwrap();
        assert_eq!(labelled.path(), "/files/.tar%2Egz");
    }

    #[test]
    fn build_url_on_replaces_the_base_with_an_absolute_server_override() {
        let core = core_at("https://example.com/api");
        let url = build_url_on(&core, Some("https://files.example.net/v2"), "/blobs", &[]).unwrap();
        assert_eq!(url.as_str(), "https://files.example.net/v2/blobs");
    }

    #[test]
    fn build_url_on_joins_a_relative_server_override_onto_the_base() {
        let core = core_at("https://example.com/api/");
        let url = build_url_on(&core, Some("../edge/"), "/blobs", &[]).unwrap();
        assert_eq!(url.as_str(), "https://example.com/edge/blobs");
    }

    #[test]
    fn build_url_with_query_string_installs_a_whole_query_verbatim() {
        let core = core_at("https://example.com?stale=server-value");
        // The whole-query value arrives already encoded by the generated method.
        let url = build_url_with_query_string(
            &core,
            "/search",
            &[],
            Some("%7B%22numbers%22%3A%5B1%2C2%5D%7D"),
        )
        .unwrap();
        assert_eq!(url.query(), Some("%7B%22numbers%22%3A%5B1%2C2%5D%7D"));
    }

    #[test]
    fn build_url_replaces_the_server_query_with_a_form_whole_query_string() {
        let core = core_at("https://example.com?stale=server-value");
        let url =
            build_url_with_query_string(&core, "/search", &["term=rust%20api".to_owned()], None)
                .unwrap();
        assert_eq!(url.query(), Some("term=rust%20api"));
    }

    #[test]
    fn status_spec_matches_exact_range_and_any() {
        use reqwest::StatusCode;

        assert!(StatusSpec::Exact(404).matches(StatusCode::NOT_FOUND));
        assert!(!StatusSpec::Exact(404).matches(StatusCode::INTERNAL_SERVER_ERROR));

        assert!(StatusSpec::Range(5).matches(StatusCode::SERVICE_UNAVAILABLE));
        assert!(!StatusSpec::Range(5).matches(StatusCode::NOT_FOUND));

        assert!(StatusSpec::Any.matches(StatusCode::OK));
        assert!(StatusSpec::Any.matches(StatusCode::IM_A_TEAPOT));
    }

    use std::convert::Infallible;

    use super::{
        classify_error, classify_error_bytes, classify_error_text, decode_success,
        decode_success_bytes, decode_success_text, decode_text_body, read_error_body,
        read_success_body,
    };
    use crate::{Error, ResponseValue};

    /// Synthesize an in-memory `reqwest::Response` (no server, no runtime) so the body readers can be
    /// driven with a poll-once noop waker.
    fn json_response(status: u16, body: &str) -> reqwest::Response {
        reqwest::Response::from(
            http::Response::builder()
                .status(status)
                .body(body.to_owned())
                .expect("valid synthetic response"),
        )
    }

    fn raw_response(status: u16, body: impl Into<reqwest::Body>) -> reqwest::Response {
        reqwest::Response::from(
            http::Response::builder()
                .status(status)
                .body(body.into())
                .expect("valid synthetic response"),
        )
    }

    #[derive(serde::Deserialize, Debug, PartialEq)]
    enum TextChoice {
        #[serde(rename = "ready")]
        Ready,
    }

    #[test]
    fn textual_codec_uses_raw_utf8_as_a_typed_json_string() {
        assert_eq!(
            decode_text_body::<String>(b"not quoted").unwrap(),
            "not quoted"
        );
        assert_eq!(
            decode_text_body::<TextChoice>(b"ready").unwrap(),
            TextChoice::Ready
        );
        assert!(decode_text_body::<String>(&[0xff]).is_err());

        let value = poll_ready(decode_success_text::<String>(
            &core(),
            json_response(200, "<p>raw</p>"),
        ))
        .unwrap();
        assert_eq!(value.into_inner(), "<p>raw</p>");
    }

    #[test]
    fn binary_codec_preserves_success_and_documented_error_bytes() {
        let success = poll_ready(decode_success_bytes(
            &core(),
            raw_response(200, bytes::Bytes::from_static(b"\0raw\xff")),
        ))
        .unwrap();
        assert_eq!(&success.into_inner()[..], b"\0raw\xff");

        let error = poll_ready(classify_error_bytes(
            &core(),
            raw_response(400, bytes::Bytes::from_static(b"bad\0")),
            &[StatusSpec::Exact(400)],
        ));
        match error {
            Error::Api(response) => assert_eq!(&response.into_inner()[..], b"bad\0"),
            other => panic!("expected raw API error, got {other:?}"),
        }
    }

    #[test]
    fn textual_error_codec_keeps_documented_status_semantics() {
        let error = poll_ready(classify_error_text::<String>(
            &core(),
            json_response(400, "plain failure"),
            &[StatusSpec::Exact(400)],
        ));
        match error {
            Error::Api(response) => assert_eq!(response.into_inner(), "plain failure"),
            other => panic!("expected textual API error, got {other:?}"),
        }
    }

    #[test]
    fn read_success_body_returns_status_and_bytes() {
        let response = json_response(201, r#"{"ok":true}"#);
        let (status, _headers, body) = poll_ready(read_success_body(response)).unwrap();
        assert_eq!(status, reqwest::StatusCode::CREATED);
        assert_eq!(&body[..], br#"{"ok":true}"#);
    }

    #[test]
    fn read_error_body_truncates_at_cap() {
        let mut core = core();
        core.config_mut().max_error_body = 4;
        let response = json_response(500, "0123456789");
        let (status, _headers, body, truncated) =
            poll_ready(read_error_body::<std::convert::Infallible>(&core, response)).unwrap();
        assert_eq!(status, reqwest::StatusCode::INTERNAL_SERVER_ERROR);
        assert!(truncated);
        assert_eq!(body.len(), 4);
        assert_eq!(&body[..], b"0123");
    }

    // Stand-ins for a generated multi-status SUCCESS enum: two success statuses, distinct bodies.
    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct Created {
        id: u32,
    }
    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct Accepted {
        job: String,
    }
    #[derive(Debug, PartialEq)]
    enum SuccessEnum {
        Status200(Created),
        Status202(Accepted),
    }

    /// Mirror of the generated per-status success dispatch: read once, select the variant whose
    /// selector matches (vec order = precedence), decode into it, else an undocumented-success error.
    fn dispatch_success(
        response: reqwest::Response,
    ) -> Result<ResponseValue<SuccessEnum>, Error<Infallible>> {
        let idempotency_key = sent_idempotency_key(&response);
        let (status, headers, body) = poll_ready(read_success_body(response))?;
        if StatusSpec::Exact(200).matches(status) {
            let value =
                serde_json::from_slice::<Created>(&body).map_err(|error| Error::Decode {
                    status,
                    headers: headers.clone(),
                    path: error.to_string(),
                    body: body.clone(),
                    truncated: false,
                    idempotency_key: idempotency_key.clone(),
                })?;
            return Ok(ResponseValue::new(
                status,
                headers,
                SuccessEnum::Status200(value),
            ));
        }
        if StatusSpec::Exact(202).matches(status) {
            let value =
                serde_json::from_slice::<Accepted>(&body).map_err(|error| Error::Decode {
                    status,
                    headers: headers.clone(),
                    path: error.to_string(),
                    body: body.clone(),
                    truncated: false,
                    idempotency_key: idempotency_key.clone(),
                })?;
            return Ok(ResponseValue::new(
                status,
                headers,
                SuccessEnum::Status202(value),
            ));
        }
        Err(Error::UnexpectedStatus {
            status,
            headers,
            body,
            idempotency_key,
        })
    }

    #[test]
    fn success_dispatch_selects_variant_per_status() {
        let created = dispatch_success(json_response(200, r#"{"id":7}"#)).unwrap();
        assert_eq!(*created.inner(), SuccessEnum::Status200(Created { id: 7 }));
        let accepted = dispatch_success(json_response(202, r#"{"job":"j"}"#)).unwrap();
        assert_eq!(
            *accepted.inner(),
            SuccessEnum::Status202(Accepted {
                job: "j".to_owned()
            })
        );
    }

    #[test]
    fn success_dispatch_undocumented_status_has_no_untyped_fallback() {
        // 201 is a success status matching no documented variant → an unexpected-status error, never
        // a silent `serde_json::Value`.
        let error = dispatch_success(json_response(201, r#"{"id":1}"#)).unwrap_err();
        assert!(matches!(error, Error::UnexpectedStatus { .. }));
    }

    #[test]
    fn success_dispatch_parse_failure_is_decode() {
        let error = dispatch_success(json_response(200, "not json")).unwrap_err();
        assert!(matches!(error, Error::Decode { .. }));
    }

    // Stand-ins for a generated multi-status ERROR enum: an exact status plus a range that would
    // also cover it — precedence must prefer the exact selector (it is checked first).
    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct Conflict {
        conflict: String,
    }
    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct ClientError {
        message: String,
    }
    #[derive(Debug, PartialEq)]
    enum ApiError {
        Status409(Conflict),
        Status4xx(ClientError),
    }

    /// Mirror of the generated per-status error classification: read capped, select by status (exact
    /// before range), decode → `Api`; a parse failure → `Decode`; an undocumented status →
    /// `UnexpectedStatus`.
    fn dispatch_error(response: reqwest::Response) -> Error<ApiError> {
        let core = core();
        let idempotency_key = sent_idempotency_key(&response);
        let (status, headers, body, truncated) =
            match poll_ready(read_error_body::<ApiError>(&core, response)) {
                Ok(parts) => parts,
                Err(error) => return error,
            };
        if StatusSpec::Exact(409).matches(status) {
            return match serde_json::from_slice::<Conflict>(&body) {
                Ok(value) => Error::Api(
                    ResponseValue::new(status, headers, ApiError::Status409(value))
                        .with_idempotency_key(idempotency_key),
                ),
                Err(error) => Error::Decode {
                    status,
                    headers,
                    path: error.to_string(),
                    body,
                    truncated,
                    idempotency_key,
                },
            };
        }
        if StatusSpec::Range(4).matches(status) {
            return match serde_json::from_slice::<ClientError>(&body) {
                Ok(value) => Error::Api(
                    ResponseValue::new(status, headers, ApiError::Status4xx(value))
                        .with_idempotency_key(idempotency_key),
                ),
                Err(error) => Error::Decode {
                    status,
                    headers,
                    path: error.to_string(),
                    body,
                    truncated,
                    idempotency_key,
                },
            };
        }
        Error::UnexpectedStatus {
            status,
            headers,
            body,
            idempotency_key,
        }
    }

    #[test]
    fn error_dispatch_exact_selector_beats_range() {
        // 409 matches both `Exact(409)` and `Range(4)`; the exact variant wins because it is tried
        // first, preserving spec precedence.
        match dispatch_error(json_response(409, r#"{"conflict":"dup"}"#)) {
            Error::Api(value) => assert_eq!(
                *value.inner(),
                ApiError::Status409(Conflict {
                    conflict: "dup".to_owned()
                })
            ),
            other => panic!("expected Api(Status409), got {other:?}"),
        }
    }

    #[test]
    fn error_dispatch_range_matches_other_4xx() {
        match dispatch_error(json_response(404, r#"{"message":"nope"}"#)) {
            Error::Api(value) => assert_eq!(
                *value.inner(),
                ApiError::Status4xx(ClientError {
                    message: "nope".to_owned()
                })
            ),
            other => panic!("expected Api(Status4xx), got {other:?}"),
        }
    }

    #[test]
    fn error_dispatch_undocumented_status_is_unexpected() {
        let error = dispatch_error(json_response(500, r#"{}"#));
        assert!(matches!(error, Error::UnexpectedStatus { .. }));
    }

    #[test]
    fn error_dispatch_parse_failure_is_decode() {
        let error = dispatch_error(json_response(409, "not json"));
        assert!(matches!(error, Error::Decode { .. }));
    }

    #[test]
    fn classify_error_decode_failure_keeps_status_and_headers() {
        // A documented status whose body is not the documented shape (an intermediary's plain-text
        // 502, say) must still report the status and the request-ID header.
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(502)
                .header("content-type", "text/plain")
                .header("x-request-id", "req_gateway")
                .body("error code: 502".to_owned())
                .expect("valid synthetic response"),
        );
        let error = poll_ready(classify_error::<Conflict>(
            &core(),
            response,
            &[StatusSpec::Exact(502)],
        ));
        match error {
            Error::Decode {
                status,
                headers,
                body,
                ..
            } => {
                assert_eq!(status, 502);
                assert_eq!(headers["x-request-id"], "req_gateway");
                assert_eq!(body.as_ref(), b"error code: 502");
            }
            other => panic!("expected a decode error, got {other:?}"),
        }
    }

    #[test]
    fn decode_success_failure_keeps_status_and_headers() {
        let error = poll_ready(decode_success::<Created>(
            &core(),
            json_response(200, "not json"),
        ))
        .unwrap_err();
        assert!(matches!(error, Error::Decode { status, .. } if status == 200));
    }

    use std::pin::Pin;

    use super::{send, sent_idempotency_key};
    use crate::{ExecuteFuture, HttpBackend, SentIdempotencyKey, TimeoutKind, TransportError};

    /// A backend that answers every request with a canned response, optionally reporting the
    /// `Idempotency-Key` it sent as a backend that adds or replaces the key does.
    #[derive(Debug)]
    struct RespondingBackend {
        status: u16,
        body: &'static str,
        reported_key: Option<&'static str>,
    }

    impl HttpBackend for RespondingBackend {
        fn execute(&self, _request: reqwest::Request) -> ExecuteFuture<'_> {
            let mut response = json_response(self.status, self.body);
            if let Some(key) = self.reported_key {
                response
                    .extensions_mut()
                    .insert(SentIdempotencyKey::new(key));
            }
            Box::pin(async move { Ok(response) })
        }
    }

    /// A backend whose every request fails before a response arrives.
    #[derive(Debug)]
    struct FailingBackend {
        error: fn() -> reqwest::Error,
        reported_key: Option<&'static str>,
    }

    impl HttpBackend for FailingBackend {
        fn execute(&self, _request: reqwest::Request) -> ExecuteFuture<'_> {
            let error = TransportError::new((self.error)());
            let error = match self.reported_key {
                Some(key) => error.with_idempotency_key(key),
                None => error,
            };
            Box::pin(async move { Err(error) })
        }
    }

    /// A response body that fails with an I/O timeout, which reqwest reports as a timeout.
    struct TimedOutBody;

    impl futures_core::Stream for TimedOutBody {
        type Item = Result<bytes::Bytes, std::io::Error>;

        fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            Poll::Ready(Some(Err(std::io::ErrorKind::TimedOut.into())))
        }
    }

    fn timed_out_response() -> reqwest::Response {
        raw_response(200, reqwest::Body::wrap_stream(TimedOutBody))
    }

    fn timeout_error() -> reqwest::Error {
        let error = poll_ready(timed_out_response().bytes()).unwrap_err();
        assert!(error.is_timeout(), "{error:?}");
        error
    }

    fn connection_error() -> reqwest::Error {
        reqwest::Client::new()
            .get("http://[::1")
            .build()
            .unwrap_err()
    }

    fn core_with(backend: impl HttpBackend + 'static) -> ClientCore {
        ClientCore::with_backend(Arc::new(backend), "https://example.com").unwrap()
    }

    fn keyed_post(core: &ClientCore, key: &str) -> reqwest::Request {
        core.http()
            .post("https://example.com/widgets")
            .header("Idempotency-Key", key)
            .body("{}")
            .build()
            .unwrap()
    }

    fn send_and_classify(core: &ClientCore, request: reqwest::Request) -> Error<Conflict> {
        let response = poll_ready(send(core, request)).unwrap();
        poll_ready(classify_error::<Conflict>(
            core,
            response,
            &[StatusSpec::Exact(409), StatusSpec::Exact(502)],
        ))
    }

    #[test]
    fn http_error_responses_keep_the_sent_idempotency_key() {
        let core = core_with(RespondingBackend {
            status: 409,
            body: r#"{"conflict":"in progress"}"#,
            reported_key: None,
        });
        let error = send_and_classify(&core, keyed_post(&core, "key-409"));
        assert!(matches!(error, Error::Api(_)), "{error:?}");
        assert_eq!(error.idempotency_key(), Some("key-409"));

        let core = core_with(RespondingBackend {
            status: 502,
            body: "<html>bad gateway</html>",
            reported_key: None,
        });
        let error = send_and_classify(&core, keyed_post(&core, "key-502"));
        assert!(matches!(error, Error::Decode { .. }), "{error:?}");
        assert_eq!(error.idempotency_key(), Some("key-502"));

        let core = core_with(RespondingBackend {
            status: 503,
            body: "",
            reported_key: None,
        });
        let error = send_and_classify(&core, keyed_post(&core, "key-503"));
        assert!(matches!(error, Error::UnexpectedStatus { .. }), "{error:?}");
        assert_eq!(error.idempotency_key(), Some("key-503"));
    }

    #[test]
    fn generated_status_dispatch_keeps_the_sent_idempotency_key() {
        let core = core_with(RespondingBackend {
            status: 409,
            body: r#"{"conflict":"dup"}"#,
            reported_key: None,
        });
        let response = poll_ready(send(&core, keyed_post(&core, "key-enum"))).unwrap();
        let error = dispatch_error(response);
        assert!(matches!(error, Error::Api(_)), "{error:?}");
        assert_eq!(error.idempotency_key(), Some("key-enum"));

        let core = core_with(RespondingBackend {
            status: 201,
            body: r#"{"id":1}"#,
            reported_key: None,
        });
        let response = poll_ready(send(&core, keyed_post(&core, "key-201"))).unwrap();
        let error = dispatch_success(response).unwrap_err();
        assert!(matches!(error, Error::UnexpectedStatus { .. }), "{error:?}");
        assert_eq!(error.idempotency_key(), Some("key-201"));
    }

    #[test]
    fn transport_errors_and_timeouts_keep_the_sent_idempotency_key() {
        let core = core_with(FailingBackend {
            error: connection_error,
            reported_key: None,
        });
        let error = poll_ready(send(&core, keyed_post(&core, "key-transport"))).unwrap_err();
        assert!(matches!(error, Error::Transport(_)), "{error:?}");
        assert_eq!(error.idempotency_key(), Some("key-transport"));

        let core = core_with(FailingBackend {
            error: timeout_error,
            reported_key: None,
        });
        let error = poll_ready(send(&core, keyed_post(&core, "key-timeout"))).unwrap_err();
        assert!(
            matches!(&error, Error::Timeout(timeout) if timeout.kind() == TimeoutKind::Total),
            "{error:?}"
        );
        assert_eq!(error.idempotency_key(), Some("key-timeout"));
    }

    #[test]
    fn a_body_that_times_out_keeps_the_sent_idempotency_key() {
        let mut response = timed_out_response();
        response
            .extensions_mut()
            .insert(SentIdempotencyKey::new("key-body"));
        let error = poll_ready(decode_success::<Created>(&core(), response)).unwrap_err();
        assert!(matches!(error, Error::Timeout(_)), "{error:?}");
        assert_eq!(error.idempotency_key(), Some("key-body"));
    }

    #[test]
    fn a_key_the_backend_reports_takes_precedence() {
        let core = core_with(RespondingBackend {
            status: 409,
            body: r#"{"conflict":"dup"}"#,
            reported_key: Some("key-from-backend"),
        });
        let error = send_and_classify(&core, keyed_post(&core, "key-from-request"));
        assert_eq!(error.idempotency_key(), Some("key-from-backend"));

        let core = core_with(FailingBackend {
            error: timeout_error,
            reported_key: Some("key-from-backend"),
        });
        let error = poll_ready(send(&core, keyed_post(&core, "key-from-request"))).unwrap_err();
        assert_eq!(error.idempotency_key(), Some("key-from-backend"));
    }

    #[test]
    fn requests_without_a_key_report_none() {
        let core = core_with(RespondingBackend {
            status: 409,
            body: r#"{"conflict":"dup"}"#,
            reported_key: None,
        });
        let request = core
            .http()
            .post("https://example.com/widgets")
            .header("Idempotency-Key", "")
            .build()
            .unwrap();
        let response = poll_ready(send(&core, request)).unwrap();
        assert_eq!(sent_idempotency_key(&response), None);
        let error = poll_ready(classify_error::<Conflict>(
            &core,
            response,
            &[StatusSpec::Exact(409)],
        ));
        assert_eq!(error.idempotency_key(), None);

        let core = core_with(FailingBackend {
            error: timeout_error,
            reported_key: None,
        });
        let request = core
            .http()
            .get("https://example.com/widgets")
            .build()
            .unwrap();
        let error = poll_ready(send(&core, request)).unwrap_err();
        assert_eq!(error.idempotency_key(), None);
    }

    #[test]
    fn successful_responses_expose_no_idempotency_key() {
        let core = core_with(RespondingBackend {
            status: 200,
            body: r#"{"id":7}"#,
            reported_key: None,
        });
        let response = poll_ready(send(&core, keyed_post(&core, "key-ok"))).unwrap();
        let value = poll_ready(decode_success::<Created>(&core, response)).unwrap();
        assert_eq!(value.idempotency_key(), None);
    }
}
