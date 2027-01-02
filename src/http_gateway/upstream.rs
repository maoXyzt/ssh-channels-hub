use hyper::Uri;
use hyper_util::client::legacy::{
  Error,
  connect::{
    HttpConnector,
    dns::{GaiResolver, Name},
  },
};
use std::{
  error::Error as _,
  pin::Pin,
  task::{Context, Poll},
};
use tower_service::Service;

type ConnectError = <HttpConnector<Resolver> as Service<Uri>>::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(super) enum Failure {
  #[error("dns")]
  Dns,
  #[error("tcp")]
  Tcp,
  #[error("tls")]
  Tls,
  #[error("http")]
  Http,
  #[error("connect_timeout")]
  ConnectTimeout(u64),
  #[error("response_timeout")]
  ResponseTimeout,
}

impl Failure {
  pub(super) fn classify(error: &Error) -> Self {
    if !error.is_connect() {
      return Self::Http;
    }
    Self::connection(error.source())
  }

  pub(super) fn connection(source: Option<&(dyn std::error::Error + 'static)>) -> Self {
    if let Some(failure) = source.and_then(|source| source.downcast_ref::<Failure>()) {
      return *failure;
    }
    // hyper-rustls forwards HTTP connector errors unchanged. Other errors
    // while opening an HTTPS connection come from name validation or TLS.
    if let Some(connect) = source.and_then(|e| e.downcast_ref::<ConnectError>()) {
      if connect.source().is_some_and(|e| e.is::<LookupError>()) {
        Self::Dns
      } else {
        Self::Tcp
      }
    } else {
      Self::Tls
    }
  }
}

// Preserve the resolution stage without matching platform-specific error strings.
#[derive(Debug, thiserror::Error)]
#[error("DNS lookup failed")]
pub(super) struct LookupError(#[source] std::io::Error);

#[derive(Clone)]
pub(super) struct Resolver(GaiResolver);

impl Service<Name> for Resolver {
  type Response = <GaiResolver as Service<Name>>::Response;
  type Error = LookupError;
  type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;
  fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
    self.0.poll_ready(cx).map_err(LookupError)
  }
  fn call(&mut self, name: Name) -> Self::Future {
    let future = self.0.call(name);
    Box::pin(async move { future.await.map_err(LookupError) })
  }
}

pub(super) fn transport() -> HttpConnector<Resolver> {
  let mut http = HttpConnector::new_with_resolver(Resolver(GaiResolver::new()));
  http.enforce_http(false);
  http
}

#[derive(Clone)]
pub(super) struct TimedConnector {
  pub(super) inner: super::Connector,
  pub(super) timeout: Option<std::time::Duration>,
}

impl Service<Uri> for TimedConnector {
  type Response = <super::Connector as Service<Uri>>::Response;
  type Error = super::BoxError;
  type Future = <super::Connector as Service<Uri>>::Future;
  fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
    self.inner.poll_ready(cx)
  }
  fn call(&mut self, uri: Uri) -> Self::Future {
    let connect = self.inner.call(uri);
    let Some(timeout) = self.timeout else {
      return connect;
    };
    Box::pin(async move {
      tokio::time::timeout(timeout, connect)
        .await
        .map_err(|_| Failure::ConnectTimeout(timeout.as_secs()))?
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use hyper_util::{client::legacy::Client, rt::TokioExecutor};

  #[derive(Clone)]
  struct FailedLookup;
  impl Service<Name> for FailedLookup {
    type Response = std::iter::Empty<std::net::SocketAddr>;
    type Error = LookupError;
    type Future = std::future::Ready<Result<Self::Response, Self::Error>>;
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
      Poll::Ready(Ok(()))
    }
    fn call(&mut self, _: Name) -> Self::Future {
      std::future::ready(Err(LookupError(std::io::Error::other("fixture"))))
    }
  }

  #[tokio::test]
  async fn recognizes_lookup_failure_through_hyper() {
    let client = Client::builder(TokioExecutor::new())
      .build::<_, http_body_util::Empty<bytes::Bytes>>(HttpConnector::new_with_resolver(
        FailedLookup,
      ));
    let error = client
      .get("http://test.invalid/".parse().unwrap())
      .await
      .unwrap_err();
    assert_eq!(Failure::classify(&error), Failure::Dns);
  }
}
