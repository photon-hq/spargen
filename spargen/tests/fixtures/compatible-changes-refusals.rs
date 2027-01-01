//! A required value that was not set is refused by name, and nothing is sent.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use widgets::{types, BlockingClient, Client, Error, ExecuteFuture, HttpBackend};

#[derive(Debug, Default)]
struct CountSent(AtomicUsize);

impl HttpBackend for CountSent {
    fn execute(&self, _request: reqwest::Request) -> ExecuteFuture<'_> {
        self.0.fetch_add(1, Ordering::SeqCst);
        // Stop at the transport boundary: no socket, service or asynchronous runtime needed.
        Box::pin(std::future::pending())
    }
}

/// Fails the test when a request reaches it: a blocking call would wait for an answer forever.
#[derive(Debug)]
struct RefuseToSend;

impl HttpBackend for RefuseToSend {
    fn execute(&self, request: reqwest::Request) -> ExecuteFuture<'_> {
        panic!("{} was sent", request.url());
    }
}

/// The reason a request was refused, or `None` when it reached the transport.
fn refusal<T, E>(call: impl Future<Output = Result<T, Error<E>>>) -> Option<String> {
    let mut call = std::pin::pin!(call);
    match call.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(Err(Error::RequestConstruction(error))) => Some(error.to_string()),
        Poll::Ready(_) => panic!("the call ended without a refusal"),
        Poll::Pending => None,
    }
}

#[test]
fn an_unset_required_parameter_or_body_is_refused_by_name() {
    let backend = Arc::new(CountSent::default());
    let client = Client::with_backend(backend.clone(), "https://example.test").unwrap();
    let delete = || client.delete_widget("w-1".to_owned());
    assert_eq!(
        refusal(delete().idempotency_key("k".to_owned()).send()).as_deref(),
        Some("the required parameter `expectedVersion` was not set")
    );
    assert_eq!(
        refusal(delete().expected_version(3).send()).as_deref(),
        Some("the required parameter `Idempotency-Key` was not set")
    );
    assert_eq!(
        refusal(client.create_widget().send()).as_deref(),
        Some("the required request body was not set")
    );
    assert_eq!(backend.0.load(Ordering::SeqCst), 0);

    let complete = delete().expected_version(3).idempotency_key("k".to_owned());
    assert_eq!(refusal(complete.send()), None);
    assert_eq!(backend.0.load(Ordering::SeqCst), 1);
}

#[test]
fn the_blocking_client_refuses_the_same_calls() {
    let client =
        BlockingClient::with_backend(Arc::new(RefuseToSend), "https://example.test").unwrap();
    match client.delete_widget("w-1".to_owned()).send() {
        Err(Error::RequestConstruction(error)) => assert_eq!(
            error.to_string(),
            "the required parameter `expectedVersion` was not set"
        ),
        other => panic!("expected a refusal, got {other:?}"),
    }
    match client.create_widget().send() {
        Err(Error::RequestConstruction(error)) => {
            assert_eq!(error.to_string(), "the required request body was not set");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn an_unset_required_field_is_refused_by_name() {
    let error = types::NewWidget::builder()
        .finish(types::Finish::Matte)
        .build()
        .unwrap_err();
    assert_eq!(error.field(), "name");
    assert_eq!(error.to_string(), "the required field `name` was not set");
}
