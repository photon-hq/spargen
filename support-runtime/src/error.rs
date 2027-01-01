use bytes::Bytes;
use reqwest::header::HeaderMap;
use reqwest::StatusCode;

use crate::ResponseValue;

/// The closed error taxonomy shared by every spargen-generated client. `E` is the
/// operation's typed error body (an enum when several error statuses are documented).
///
/// Nine variants are constructed; taxonomy class #10 (cancellation) is a documented drop-safety
/// guarantee, not a variant (see the crate docs). Every variant implements [`std::error::Error`]
/// with full source chains, and `Debug` never leaks secrets.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error<E> {
    /// #1 — invalid base URL, or parameter/body serialization failure (near-impossible by
    /// construction).
    RequestConstruction(RequestError),
    /// #2 — DNS failure, connection refused/reset, TLS handshake or certificate error.
    Transport(TransportError),
    /// #3 — connect vs total-request timeout (as configured on the injected client).
    Timeout(TimeoutError),
    /// #4 — malformed HTTP or decompression failure.
    Protocol(ProtocolError),
    /// #5 — redirect-policy exhaustion (per the injected client's policy).
    Redirect(RedirectError),
    /// #6 — a documented non-success status parsed into the operation's typed error body.
    Api(ResponseValue<E>),
    /// #7 — an undocumented status; the raw body is preserved for forensics.
    UnexpectedStatus {
        /// The response status.
        status: StatusCode,
        /// The response headers.
        headers: HeaderMap,
        /// The raw response body.
        body: Bytes,
        /// The `Idempotency-Key` the request was sent with, if any.
        idempotency_key: Option<String>,
    },
    /// #8 — the response body failed to deserialize; retains the response status and headers (so
    /// the status and a request-ID header survive a body the client cannot read), the serde error
    /// path, and the (capped) raw body. For a streamed item they are those of the response that
    /// carried the malformed frame.
    Decode {
        /// The response status.
        status: StatusCode,
        /// The response headers.
        headers: HeaderMap,
        /// The serde deserialization error path.
        path: String,
        /// The retained raw body (up to the configured cap).
        body: Bytes,
        /// Whether the retained body was truncated at the cap.
        truncated: bool,
        /// The `Idempotency-Key` the request was sent with, if any.
        idempotency_key: Option<String>,
    },
    /// #9 — the connection dropped mid-stream on a streamed response.
    InterruptedBody(TransportError),
}

impl<E> Error<E> {
    /// Build a request-construction error from any owned error value.
    pub fn request_construction(source: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::RequestConstruction(RequestError {
            source: Some(Box::new(source)),
            idempotency_key: None,
        })
    }

    /// Build a request-construction error from a static message.
    pub fn request_message(message: impl Into<String>) -> Self {
        Self::RequestConstruction(RequestError {
            source: Some(Box::new(MessageError(message.into()))),
            idempotency_key: None,
        })
    }

    /// Classify a reqwest error into the closest runtime taxonomy class.
    pub fn from_reqwest(error: reqwest::Error) -> Self {
        Self::from_transport(TransportError::new(error))
    }

    /// Classify a backend's transport failure, keeping the `Idempotency-Key` it was sent with.
    pub(crate) fn from_transport(error: TransportError) -> Self {
        let TransportError {
            source,
            idempotency_key,
        } = error;
        if source.is_timeout() {
            Error::Timeout(TimeoutError {
                kind: TimeoutKind::Total,
                idempotency_key,
            })
        } else if source.is_redirect() {
            Error::Redirect(RedirectError {
                source,
                idempotency_key,
            })
        } else if source.is_decode() {
            Error::Protocol(ProtocolError {
                source,
                idempotency_key,
            })
        } else if source.is_request() {
            Error::RequestConstruction(RequestError {
                source: Some(Box::new(source)),
                idempotency_key,
            })
        } else {
            Error::Transport(TransportError {
                source,
                idempotency_key,
            })
        }
    }

    /// The `Idempotency-Key` header the request was sent with, so a caller can retry the same
    /// change with the same key. Every failure after the request was sent keeps it: an HTTP error
    /// response, a transport failure, a timeout, an interrupted or undecodable body. `None` when
    /// the request carried no key or failed before it was sent.
    ///
    /// The key comes from the request [`crate::send`] handed to the backend, or from the backend
    /// when it added or replaced the key (see [`crate::SentIdempotencyKey`]). On `wasm32`,
    /// reqwest's responses carry no extensions, so only transport failures and timeouts keep it.
    pub fn idempotency_key(&self) -> Option<&str> {
        match self {
            Error::RequestConstruction(error) => error.idempotency_key.as_deref(),
            Error::Transport(error) | Error::InterruptedBody(error) => {
                error.idempotency_key.as_deref()
            }
            Error::Timeout(error) => error.idempotency_key.as_deref(),
            Error::Protocol(error) => error.idempotency_key.as_deref(),
            Error::Redirect(error) => error.idempotency_key.as_deref(),
            Error::Api(value) => value.idempotency_key(),
            Error::UnexpectedStatus {
                idempotency_key, ..
            }
            | Error::Decode {
                idempotency_key, ..
            } => idempotency_key.as_deref(),
        }
    }

    /// Whether the failure is worth retrying: transport failures, timeouts, `429`, and `5xx`
    /// Lets callers wrap any retry policy around the client without spargen
    /// shipping one.
    pub fn is_transient(&self) -> bool {
        match self {
            Error::Transport(_) | Error::Timeout(_) | Error::InterruptedBody(_) => true,
            Error::Api(value) => {
                value.status() == StatusCode::TOO_MANY_REQUESTS || value.status().is_server_error()
            }
            Error::UnexpectedStatus { status, .. } => {
                *status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
            }
            Error::RequestConstruction(_)
            | Error::Protocol(_)
            | Error::Redirect(_)
            | Error::Decode { .. } => false,
        }
    }
}

impl Error<std::convert::Infallible> {
    /// Widen a never-typed failure into any operation's error type. Dispatch routines that cannot
    /// produce a typed API error return `Error<Infallible>`; generated shims widen at the call
    /// site via `.map_err(Error::widen)`.
    pub fn widen<E>(self) -> Error<E> {
        match self {
            Error::RequestConstruction(e) => Error::RequestConstruction(e),
            Error::Transport(e) => Error::Transport(e),
            Error::Timeout(e) => Error::Timeout(e),
            Error::Protocol(e) => Error::Protocol(e),
            Error::Redirect(e) => Error::Redirect(e),
            // Statically uninhabited: an `Error<Infallible>` cannot hold an API error body.
            #[allow(unreachable_code)]
            Error::Api(value) => match value.into_inner() {},
            Error::UnexpectedStatus {
                status,
                headers,
                body,
                idempotency_key,
            } => Error::UnexpectedStatus {
                status,
                headers,
                body,
                idempotency_key,
            },
            Error::Decode {
                status,
                headers,
                path,
                body,
                truncated,
                idempotency_key,
            } => Error::Decode {
                status,
                headers,
                path,
                body,
                truncated,
                idempotency_key,
            },
            Error::InterruptedBody(e) => Error::InterruptedBody(e),
        }
    }
}

impl<E: std::fmt::Display> std::fmt::Display for Error<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::RequestConstruction(_) => f.write_str("request construction failed"),
            Error::Transport(_) => f.write_str("transport failed"),
            Error::Timeout(error) => write!(f, "{:?} timeout elapsed", error.kind),
            Error::Protocol(_) => f.write_str("protocol error"),
            Error::Redirect(_) => f.write_str("redirect policy exhausted"),
            Error::Api(value) => write!(f, "documented API error ({})", value.status()),
            Error::UnexpectedStatus { status, .. } => {
                write!(f, "unexpected response status {status}")
            }
            Error::Decode { status, path, .. } => {
                write!(f, "response decode failed for status {status} at {path}")
            }
            Error::InterruptedBody(_) => f.write_str("response body was interrupted"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for Error<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::RequestConstruction(e) => Some(e),
            Error::Transport(e) => Some(e),
            Error::Protocol(e) => Some(e),
            Error::Redirect(e) => Some(e),
            Error::Api(value) => Some(value.inner()),
            Error::InterruptedBody(e) => Some(e),
            Error::Timeout(_) | Error::UnexpectedStatus { .. } | Error::Decode { .. } => None,
        }
    }
}

#[derive(Debug)]
struct MessageError(String);

impl std::fmt::Display for MessageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MessageError {}

/// A model builder's `build` found a required field unset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildError {
    field: &'static str,
}

impl BuildError {
    /// The required field `field`, by its wire name, was not set.
    pub fn missing_field(field: &'static str) -> Self {
        Self { field }
    }

    /// The wire name of the field that was not set.
    pub fn field(&self) -> &str {
        self.field
    }
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the required field `{}` was not set", self.field)
    }
}

impl std::error::Error for BuildError {}

/// Request-construction failure (taxonomy #1).
#[derive(Debug)]
pub struct RequestError {
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
    idempotency_key: Option<String>,
}

/// Transport-layer failure (taxonomy #2 / #9).
#[derive(Debug)]
pub struct TransportError {
    source: reqwest::Error,
    idempotency_key: Option<String>,
}

impl TransportError {
    /// Wrap a `reqwest::Error` as a transport failure. [`crate::HttpBackend`] implementations, whose
    /// currency is reqwest's own types, report failures through this so [`crate::send`] can
    /// reclassify them via [`Error::from_reqwest`] — keeping timeout/redirect/protocol
    /// classification identical to executing directly on a `reqwest::Client`.
    pub fn new(source: reqwest::Error) -> Self {
        Self {
            source,
            idempotency_key: None,
        }
    }

    /// Record the `Idempotency-Key` the failed request was sent with. A backend that adds or
    /// replaces the key reports it here; otherwise [`crate::send`] records the key of the request
    /// it handed to the backend. [`Error::idempotency_key`] returns it.
    pub fn with_idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    /// Fill in the key [`crate::send`] handed to the backend, unless the backend reported one.
    pub(crate) fn or_idempotency_key(mut self, key: Option<String>) -> Self {
        if self.idempotency_key.is_none() {
            self.idempotency_key = key;
        }
        self
    }
}

/// A timeout (taxonomy #3): which timeout elapsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeoutError {
    kind: TimeoutKind,
    idempotency_key: Option<String>,
}

impl TimeoutError {
    /// Which timeout elapsed.
    pub fn kind(&self) -> TimeoutKind {
        self.kind
    }
}

/// Which timeout elapsed (taxonomy #3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutKind {
    /// The connect timeout.
    Connect,
    /// The total-request timeout.
    Total,
}

/// Protocol-layer failure — malformed HTTP or decompression (taxonomy #4).
#[derive(Debug)]
pub struct ProtocolError {
    source: reqwest::Error,
    idempotency_key: Option<String>,
}

/// Redirect-policy exhaustion (taxonomy #5).
#[derive(Debug)]
pub struct RedirectError {
    source: reqwest::Error,
    idempotency_key: Option<String>,
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.source {
            Some(source) => write!(f, "{source}"),
            None => f.write_str("request construction failed"),
        }
    }
}

impl std::error::Error for RequestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|source| source.as_ref() as &(dyn std::error::Error + 'static))
    }
}

macro_rules! impl_reqwest_source_error {
    ($ty:ty, $label:literal) => {
        impl std::fmt::Display for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}: {}", $label, self.source)
            }
        }

        impl std::error::Error for $ty {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.source)
            }
        }
    };
}

impl_reqwest_source_error!(TransportError, "transport error");
impl_reqwest_source_error!(ProtocolError, "protocol error");
impl_reqwest_source_error!(RedirectError, "redirect error");

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use reqwest::header::HeaderMap;
    use reqwest::StatusCode;

    use crate::ResponseValue;

    use super::{BuildError, Error, TimeoutError, TimeoutKind};

    fn timeout(idempotency_key: Option<&str>) -> TimeoutError {
        TimeoutError {
            kind: TimeoutKind::Total,
            idempotency_key: idempotency_key.map(str::to_owned),
        }
    }

    #[test]
    fn retry_classifier_includes_timeouts_and_5xx() {
        let timeout = Error::<String>::Timeout(timeout(None));
        assert!(timeout.is_transient());

        let status = Error::<String>::UnexpectedStatus {
            status: StatusCode::SERVICE_UNAVAILABLE,
            headers: HeaderMap::new(),
            body: Bytes::new(),
            idempotency_key: None,
        };
        assert!(status.is_transient());
    }

    #[test]
    fn retry_classifier_excludes_client_errors() {
        let api = Error::Api(ResponseValue::new(
            StatusCode::BAD_REQUEST,
            HeaderMap::new(),
            "bad".to_owned(),
        ));
        assert!(!api.is_transient());
    }

    #[test]
    fn widen_preserves_the_variant_and_its_idempotency_key() {
        let narrow = Error::<std::convert::Infallible>::Timeout(timeout(Some("key-1")));
        let widened: Error<String> = narrow.widen();
        assert!(matches!(&widened, Error::Timeout(error) if error.kind() == TimeoutKind::Total));
        assert_eq!(widened.idempotency_key(), Some("key-1"));
        assert_eq!(widened.to_string(), "Total timeout elapsed");
    }

    #[test]
    fn build_error_names_the_missing_field() {
        let error = BuildError::missing_field("displayName");
        assert_eq!(error.field(), "displayName");
        assert_eq!(
            error.to_string(),
            "the required field `displayName` was not set"
        );
    }

    #[test]
    fn api_errors_read_the_key_their_response_value_keeps() {
        let api = Error::Api(
            ResponseValue::new(
                StatusCode::CONFLICT,
                HeaderMap::new(),
                "conflict".to_owned(),
            )
            .with_idempotency_key(Some("key-2".to_owned())),
        );
        assert_eq!(api.idempotency_key(), Some("key-2"));
        let decode = Error::<String>::Decode {
            status: StatusCode::BAD_GATEWAY,
            headers: HeaderMap::new(),
            path: "expected value".to_owned(),
            body: Bytes::from_static(b"<html>"),
            truncated: false,
            idempotency_key: Some("key-3".to_owned()),
        };
        assert_eq!(decode.idempotency_key(), Some("key-3"));
    }

    #[test]
    fn errors_raised_before_sending_carry_no_key() {
        let error = Error::<String>::request_message("no credential for `token`");
        assert_eq!(error.idempotency_key(), None);
    }

    #[test]
    fn request_message_source_displays_the_message() {
        let error = Error::<std::convert::Infallible>::request_message("no credential for `token`");
        assert!(matches!(error, Error::RequestConstruction(_)));
        let source = std::error::Error::source(&error).expect("request errors carry a source");
        assert_eq!(source.to_string(), "no credential for `token`");
    }
}
