pub mod stats;
pub(crate) use stats::GatewayMetrics;
pub use stats::GatewayStats;
mod upstream;
use crate::config::GatewayTimeouts;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::body::{Body, Incoming};
use hyper::header::{
  CONNECTION, HOST, HeaderMap, HeaderName, HeaderValue, PROXY_AUTHENTICATE, PROXY_AUTHORIZATION,
  TE, TRAILER, TRANSFER_ENCODING, UPGRADE,
};
use hyper::http::uri::{Authority, PathAndQuery, Scheme};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, Uri, Version};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::{Builder, Client, connect::HttpConnector};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use std::convert::Infallible;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::rustls::crypto::aws_lc_rs::default_provider;
use tracing::warn;
use upstream::Failure;

const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const UPSTREAM_HEADER_TIMEOUT: Duration = Duration::from_secs(300);

pub(crate) type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub(crate) type GatewayBody = UnsyncBoxBody<Bytes, BoxError>;
type Connector = HttpsConnector<HttpConnector<upstream::Resolver>>;
type GatewayClient = Client<upstream::TimedConnector, GatewayBody>;

fn upstream_authority(host: &str, port: u16) -> String {
  if host.contains(':') {
    format!("[{host}]:{port}")
  } else {
    format!("{host}:{port}")
  }
}

fn native_connector() -> Result<Connector, String> {
  Ok(
    HttpsConnectorBuilder::new()
      .with_provider_and_native_roots(default_provider())
      .map_err(|error| format!("Failed to load native TLS roots: {error}"))?
      .https_only()
      .enable_http1()
      .wrap_connector(upstream::transport()),
  )
}

#[derive(Default)]
pub struct SessionGateways {
  // Cache load failures too so sibling routes do not repeat a failing system lookup.
  connector: tokio::sync::OnceCell<Result<Connector, String>>,
}

impl SessionGateways {
  async fn connector(
    &self,
    load: impl FnOnce() -> Result<Connector, String> + Send + 'static,
  ) -> Result<Connector, String> {
    self
      .connector
      .get_or_init(|| async {
        tokio::task::spawn_blocking(load)
          .await
          .map_err(|error| format!("TLS connector task failed: {error}"))?
      })
      .await
      .clone()
  }

  /// Probe a fixed upstream with the gateway trust store, without sending HTTP.
  pub async fn probe_tls(&self, host: &str, port: u16) -> Result<(), &'static str> {
    use tower_service::Service;
    let mut connector = self
      .connector(native_connector)
      .await
      .map_err(|_| "Check system TLS roots")?;
    let authority = upstream_authority(host, port);
    let uri = Uri::builder()
      .scheme(Scheme::HTTPS)
      .authority(authority)
      .path_and_query("/")
      .build()
      .map_err(|_| "Invalid upstream authority")?;
    std::future::poll_fn(|cx| connector.poll_ready(cx))
      .await
      .map_err(|_| "Connector unavailable")?;
    connector
      .call(uri)
      .await
      .map_err(|error| match Failure::connection(Some(error.as_ref())) {
        Failure::Dns => "Check upstream DNS",
        Failure::Tcp => "Check upstream TCP port and firewall",
        _ => "Check TLS handshake, hostname and certificate trust",
      })?;
    Ok(())
  }

  pub(crate) async fn gateway(
    &self,
    host: &str,
    port: u16,
    timeouts: GatewayTimeouts,
  ) -> Result<HttpGateway, String> {
    let connector = self.connector(native_connector).await?;
    HttpGateway::with_connector(host, port, Scheme::HTTPS, connector, timeouts)
  }
}

#[derive(Clone)]
pub struct HttpGateway {
  scheme: Scheme,
  authority: Authority,
  host_header: HeaderValue,
  upstream_label: String,
  client: GatewayClient,
  metrics: GatewayMetrics,
  header_timeout: Duration,
}

impl HttpGateway {
  #[allow(dead_code)] // Public library API, unused by the CLI.
  pub fn new(host: &str, port: u16) -> Result<Self, String> {
    Self::with_connector(
      host,
      port,
      Scheme::HTTPS,
      native_connector()?,
      Default::default(),
    )
  }

  fn with_connector(
    host: &str,
    port: u16,
    scheme: Scheme,
    connector: Connector,
    timeouts: GatewayTimeouts,
  ) -> Result<Self, String> {
    let authority_text = upstream_authority(host, port);
    let authority = authority_text
      .parse::<Authority>()
      .map_err(|error| format!("Invalid HTTP gateway authority '{authority_text}': {error}"))?;
    let host_text = if host.contains(':') {
      format!("[{host}]")
    } else {
      host.to_string()
    };
    let is_default_port = matches!((scheme.as_str(), port), ("https", 443) | ("http", 80));
    let host_value = if is_default_port {
      host_text
    } else {
      authority_text.clone()
    };
    let host_header = HeaderValue::from_str(&host_value)
      .map_err(|error| format!("Invalid HTTP gateway Host header: {error}"))?;
    let client = upstream_client_builder().build(upstream::TimedConnector {
      inner: connector,
      timeout: timeouts
        .connect_secs
        .map(|secs| Duration::from_secs(secs.get().into())),
    });
    let header_timeout = timeouts
      .response_header_secs
      .map(|secs| Duration::from_secs(secs.get().into()))
      .unwrap_or(UPSTREAM_HEADER_TIMEOUT);
    Ok(Self {
      scheme,
      authority,
      host_header,
      upstream_label: authority_text,
      header_timeout,
      client,
      metrics: Default::default(),
    })
  }

  pub(crate) fn with_metrics(mut self, metrics: GatewayMetrics) -> Self {
    self.metrics = metrics;
    self
  }

  pub async fn serve_connection<S>(
    &self,
    stream: S,
    channel_name: String,
  ) -> Result<(), hyper::Error>
  where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
  {
    let gateway = self.clone();
    hyper::server::conn::http1::Builder::new()
      .half_close(true)
      .serve_connection(
        TokioIo::new(stream),
        service_fn(move |request| {
          let gateway = gateway.clone();
          let channel_name = channel_name.clone();
          async move { gateway.handle(request, &channel_name).await }
        }),
      )
      .with_upgrades()
      .await
  }

  /// Forwards HTTP bodies unchanged, switching to a byte relay only after a
  /// supported upstream WebSocket handshake. TLS and the target stay fixed.
  async fn handle(
    &self,
    mut request: Request<Incoming>,
    channel_name: &str,
  ) -> Result<Response<GatewayBody>, Infallible> {
    if !supported_transfer_encoding(request.headers()) {
      return Ok(text_response(
        StatusCode::NOT_IMPLEMENTED,
        "Unsupported transfer encoding\n",
      ));
    }
    // Hyper provides the downstream upgrade handoff only for HTTP/1.1.
    let is_websocket = request.version() == Version::HTTP_11
      && has_header_token(request.headers(), CONNECTION, "upgrade")
      && has_header_token(request.headers(), UPGRADE, "websocket");
    if request.method() == Method::CONNECT
      || (request.headers().contains_key(UPGRADE) && !is_websocket)
    {
      return Ok(text_response(
        StatusCode::BAD_REQUEST,
        "HTTP gateway supports HTTP/1.1 and WebSocket requests\n",
      ));
    }

    let path_and_query = request
      .uri()
      .path_and_query()
      .cloned()
      .unwrap_or_else(|| PathAndQuery::from_static("/"));
    let uri = match Uri::builder()
      .scheme(self.scheme.clone())
      .authority(self.authority.clone())
      .path_and_query(path_and_query)
      .build()
    {
      Ok(uri) => uri,
      Err(error) => {
        warn!(channel = %channel_name, error = %error, "Invalid HTTP gateway request target");
        return Ok(text_response(
          StatusCode::BAD_REQUEST,
          "Invalid HTTP gateway request target\n",
        ));
      }
    };

    let is_head = request.method() == Method::HEAD;
    let downstream_upgrade = is_websocket.then(|| hyper::upgrade::on(&mut request));
    *request.uri_mut() = uri;
    prepare_upstream_request(&mut request);
    if is_websocket {
      request
        .headers_mut()
        .insert(CONNECTION, HeaderValue::from_static("upgrade"));
      request
        .headers_mut()
        .insert(UPGRADE, HeaderValue::from_static("websocket"));
    }
    request.headers_mut().insert(HOST, self.host_header.clone());
    let (parts, body) = request.into_parts();
    let request = Request::from_parts(parts, incoming_body(body));

    let start = tokio::time::Instant::now();
    match tokio::time::timeout(self.header_timeout, self.client.request(request)).await {
      Ok(Ok(response)) if !supported_response_encoding(is_head, &response) => {
        self.metrics.record(start, Err(Failure::Http));
        Ok(text_response(
          StatusCode::BAD_GATEWAY,
          "Unsupported upstream transfer encoding\n",
        ))
      }
      Ok(Ok(mut response)) => {
        if response.status() == StatusCode::SWITCHING_PROTOCOLS {
          if !is_websocket
            || !has_header_token(response.headers(), CONNECTION, "upgrade")
            || !is_websocket_response(response.headers())
          {
            self.metrics.record(start, Err(Failure::Http));
            return Ok(text_response(
              StatusCode::BAD_GATEWAY,
              "Invalid upstream WebSocket upgrade\n",
            ));
          }
          self.metrics.record(start, Ok(response.status()));
          let upstream_upgrade = hyper::upgrade::on(&mut response);
          let downstream_upgrade = downstream_upgrade.expect("WebSocket request has an upgrade");
          let channel_name = channel_name.to_string();
          tokio::spawn(async move {
            let result = async {
              let (downstream, upstream) = tokio::try_join!(downstream_upgrade, upstream_upgrade)?;
              tokio::io::copy_bidirectional(
                &mut TokioIo::new(downstream),
                &mut TokioIo::new(upstream),
              )
              .await?;
              Ok::<_, BoxError>(())
            }
            .await;
            if let Err(error) = result {
              warn!(channel = %channel_name, error = %error, "WebSocket gateway relay failed");
            }
          });
          let (mut parts, body) = response.into_parts();
          strip_hop_by_hop_headers(&mut parts.headers);
          parts
            .headers
            .insert(CONNECTION, HeaderValue::from_static("upgrade"));
          parts
            .headers
            .insert(UPGRADE, HeaderValue::from_static("websocket"));
          return Ok(Response::from_parts(parts, incoming_body(body)));
        }
        self.metrics.record(start, Ok(response.status()));
        let (mut parts, body) = response.into_parts();
        strip_hop_by_hop_headers(&mut parts.headers);
        Ok(Response::from_parts(parts, incoming_body(body)))
      }
      Ok(Err(error)) => {
        let failure = Failure::classify(&error);
        self.metrics.record(start, Err(failure));
        if let Failure::ConnectTimeout(timeout_secs) = failure {
          warn!(
            channel = %channel_name,
            upstream = %self.upstream_label,
            failure = %failure,
            timeout_secs,
            "HTTP gateway upstream connection timed out"
          );
          return Ok(text_response(
            StatusCode::GATEWAY_TIMEOUT,
            "HTTP gateway upstream connection timed out\n",
          ));
        }
        warn!(
          channel = %channel_name,
          upstream = %self.upstream_label,
          failure = %failure,
          error = %error,
          "HTTP gateway upstream request failed"
        );
        Ok(text_response(
          StatusCode::BAD_GATEWAY,
          "HTTP gateway upstream request failed\n",
        ))
      }
      Err(_) => {
        self.metrics.record(start, Err(Failure::ResponseTimeout));
        warn!(
          channel = %channel_name,
          upstream = %self.upstream_label,
          failure = %Failure::ResponseTimeout,
          timeout_secs = self.header_timeout.as_secs(),
          "HTTP gateway upstream response headers timed out"
        );
        Ok(text_response(
          StatusCode::GATEWAY_TIMEOUT,
          "HTTP gateway upstream response headers timed out\n",
        ))
      }
    }
  }
}

pub(crate) fn upstream_client_builder() -> Builder {
  let mut builder = Client::builder(TokioExecutor::new());
  builder
    .pool_timer(TokioTimer::new())
    .pool_idle_timeout(POOL_IDLE_TIMEOUT);
  builder
}

/// Hyper removes chunk framing but leaves other transfer codings applied.
/// Reject chains (including repeated fields) before stripping hop headers.
pub(crate) fn supported_transfer_encoding(headers: &HeaderMap) -> bool {
  let mut values = headers.get_all(TRANSFER_ENCODING).iter();
  match values.next() {
    None => true,
    Some(value) => value.as_bytes().eq_ignore_ascii_case(b"chunked") && values.next().is_none(),
  }
}

/// HEAD and 304 can describe a hypothetical GET body without sending it.
pub(crate) fn supported_response_encoding(is_head: bool, response: &Response<Incoming>) -> bool {
  is_head
    || response.status() == StatusCode::NOT_MODIFIED
    || supported_transfer_encoding(response.headers())
}

/// Generate framing for the upstream hop from the decoded body. Hyper otherwise
/// assumes that GET and HEAD have no body when the length is unknown.
pub(crate) fn prepare_upstream_request(request: &mut Request<Incoming>) {
  strip_hop_by_hop_headers(request.headers_mut());
  if request.body().size_hint().exact().is_none() {
    let headers = request.headers_mut();
    headers.remove(hyper::header::CONTENT_LENGTH);
    headers.insert(TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
  }
}

pub(crate) fn incoming_body(body: Incoming) -> GatewayBody {
  body
    .map_err(|error| Box::new(error) as BoxError)
    .boxed_unsync()
}

pub(crate) fn text_response(status: StatusCode, message: &'static str) -> Response<GatewayBody> {
  let body = Full::new(Bytes::from_static(message.as_bytes()))
    .map_err(|error| -> BoxError { match error {} })
    .boxed_unsync();
  Response::builder()
    .status(status)
    .body(body)
    .expect("static HTTP gateway error response is valid")
}

/// A request may offer several upgrade protocols across comma-separated fields.
fn has_header_token(headers: &HeaderMap, name: HeaderName, token: &str) -> bool {
  headers
    .get_all(name)
    .iter()
    .filter_map(|value| value.to_str().ok())
    .flat_map(|value| value.split(','))
    .any(|value| value.trim().eq_ignore_ascii_case(token))
}

/// A response selects the actual protocol, rather than offering alternatives.
/// Reject extra values or repeated fields: rewriting a protocol stack to just
/// WebSocket would misrepresent what the upstream selected.
fn is_websocket_response(headers: &HeaderMap) -> bool {
  let mut values = headers.get_all(UPGRADE).iter();
  values
    .next()
    .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
    && values.next().is_none()
}

pub(crate) fn strip_hop_by_hop_headers(headers: &mut HeaderMap) {
  let nominated = headers
    .get_all(CONNECTION)
    .iter()
    .filter_map(|value| value.to_str().ok())
    .flat_map(|value| value.split(','))
    .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
    .collect::<Vec<_>>();
  for name in nominated {
    headers.remove(name);
  }

  for name in [
    CONNECTION,
    PROXY_AUTHENTICATE,
    PROXY_AUTHORIZATION,
    TE,
    TRAILER,
    TRANSFER_ENCODING,
    UPGRADE,
  ] {
    headers.remove(name);
  }
  headers.remove("keep-alive");
  headers.remove("proxy-connection");
}

#[cfg(test)]
mod tests {
  use super::*;
  use hyper::header::AUTHORIZATION;
  use hyper_util::rt::TokioIo;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  use tokio::net::TcpListener;
  use tokio::sync::{mpsc, oneshot};
  use tokio::task::JoinHandle;

  trait AsyncReadWrite: AsyncRead + AsyncWrite + Unpin + Send {}
  impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncReadWrite for T {}

  type TestClient = hyper::client::conn::http1::SendRequest<Full<Bytes>>;

  #[derive(Debug)]
  struct RecordedRequest {
    method: Method,
    uri: String,
    host: Option<String>,
    authorization: Option<String>,
    connection: Option<String>,
    nominated_header: Option<String>,
    body: Bytes,
  }

  fn test_connector() -> Connector {
    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
    roots
      .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
        include_bytes!("../tests/fixtures/tls/localhost.der").to_vec(),
      ))
      .unwrap();
    let config =
      tokio_rustls::rustls::ClientConfig::builder_with_provider(default_provider().into())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    HttpsConnectorBuilder::new()
      .with_tls_config(config)
      .https_or_http()
      .enable_http1()
      .wrap_connector(upstream::transport())
  }

  fn test_gateway(host: &str, port: u16, scheme: Scheme) -> HttpGateway {
    HttpGateway::with_connector(host, port, scheme, test_connector(), Default::default()).unwrap()
  }

  #[tokio::test]
  async fn session_loads_roots_off_worker_and_reuses_connector_for_distinct_routes() {
    let session = SessionGateways::default();
    let worker = std::thread::current().id();
    session
      .connector(move || {
        assert_ne!(std::thread::current().id(), worker);
        Ok(test_connector())
      })
      .await
      .unwrap();
    session
      .connector(|| panic!("unexpected second load"))
      .await
      .unwrap();
    let first = session
      .gateway("first.invalid", 443, Default::default())
      .await
      .unwrap();
    let second = session
      .gateway("second.invalid", 8443, Default::default())
      .await
      .unwrap();
    assert_eq!(first.host_header, "first.invalid");
    assert_eq!(second.host_header, "second.invalid:8443");
  }

  #[tokio::test]
  async fn cancelling_setup_does_not_block_a_new_session_on_the_old_lookup() {
    let (started, ready) = oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let session = SessionGateways::default();
    let lookup = session.connector(move || {
      started.send(()).unwrap();
      blocked.recv_timeout(Duration::from_secs(5)).unwrap();
      Err("old session".into())
    });
    // As in the SSH worker, selecting another branch drops the setup future.
    tokio::select! {
      result = ready => result.unwrap(),
      _ = lookup => panic!("lookup completed before release"),
    }
    drop(session);
    let next = SessionGateways::default();
    next.connector(|| Ok(test_connector())).await.unwrap();
    release.send(()).unwrap();
    assert!(
      next
        .gateway("localhost", 443, Default::default())
        .await
        .is_ok()
    );
  }

  #[tokio::test]
  async fn failed_root_load_is_scoped_to_one_session() {
    let session = SessionGateways::default();
    assert!(
      session
        .connector(|| Err("missing roots".into()))
        .await
        .is_err()
    );
    assert_eq!(
      session
        .gateway("localhost", 443, Default::default())
        .await
        .err()
        .unwrap(),
      "missing roots"
    );
    let next = SessionGateways::default();
    next.connector(|| Ok(test_connector())).await.unwrap();
    assert!(
      next
        .gateway("localhost", 443, Default::default())
        .await
        .is_ok()
    );
  }

  async fn connect_gateway(port: u16) -> (TestClient, JoinHandle<()>, JoinHandle<()>) {
    connect_to(test_gateway("127.0.0.1", port, Scheme::HTTP)).await
  }

  async fn connect_to(gateway: HttpGateway) -> (TestClient, JoinHandle<()>, JoinHandle<()>) {
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let gateway_task = tokio::spawn(async move {
      let _ = gateway
        .serve_connection(server_stream, "test-gateway".to_string())
        .await;
    });
    let (sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(client_stream))
      .await
      .unwrap();
    let connection_task = tokio::spawn(async move {
      let _ = connection.await;
    });
    (sender, gateway_task, connection_task)
  }

  async fn spawn_upstream() -> (
    u16,
    mpsc::UnboundedReceiver<RecordedRequest>,
    JoinHandle<()>,
  ) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (record_tx, record_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
      loop {
        let (stream, _) = listener.accept().await.unwrap();
        let record_tx = record_tx.clone();
        tokio::spawn(async move {
          let service = service_fn(move |request: Request<Incoming>| {
            let record_tx = record_tx.clone();
            async move {
              let (parts, body) = request.into_parts();
              let body = body.collect().await.unwrap().to_bytes();
              let header = |name: HeaderName| {
                parts
                  .headers
                  .get(name)
                  .and_then(|value| value.to_str().ok())
                  .map(str::to_string)
              };
              record_tx
                .send(RecordedRequest {
                  method: parts.method,
                  uri: parts.uri.to_string(),
                  host: header(HOST),
                  authorization: header(AUTHORIZATION),
                  connection: header(CONNECTION),
                  nominated_header: header(HeaderName::from_static("x-remove-me")),
                  body,
                })
                .unwrap();
              Ok::<_, Infallible>(Response::new(Full::new(Bytes::from_static(b"ok"))))
            }
          });
          let _ = hyper::server::conn::http1::Builder::new()
            .serve_connection(TokioIo::new(stream), service)
            .await;
        });
      }
    });
    (port, record_rx, task)
  }

  #[tokio::test]
  async fn idle_upstream_expires_without_another_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uri = format!("http://{}/", listener.local_addr().unwrap())
      .parse()
      .unwrap();
    let client = upstream_client_builder().build_http::<Full<Bytes>>();
    let (mut server, response) = tokio::join!(
      async {
        let (mut server, _) = listener.accept().await.unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
          headers.push(server.read_u8().await.unwrap());
        }
        server
          .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
          .await
          .unwrap();
        server
      },
      client.get(uri)
    );
    response.unwrap().collect().await.unwrap();
    tokio::task::yield_now().await;
    tokio::time::pause();
    assert!(
      tokio::time::timeout(Duration::from_secs(1), server.read_u8())
        .await
        .is_err()
    );
    // The pool checks periodically. Advance past two sweeps, keeping the client alive.
    tokio::time::advance(POOL_IDLE_TIMEOUT * 2).await;
    tokio::task::yield_now().await;
    tokio::time::resume();
    let mut byte = [0];
    assert_eq!(
      tokio::time::timeout(Duration::from_secs(1), server.read(&mut byte))
        .await
        .unwrap()
        .unwrap(),
      0
    );
    drop(client);
  }

  #[tokio::test]
  async fn rewrites_gateway_requests_and_reuses_connections() {
    let (port, mut records, upstream_task) = spawn_upstream().await;
    let (mut client, gateway_task, connection_task) = connect_gateway(port).await;

    let request = Request::builder()
      .method(Method::POST)
      .uri("/v1/chat/completions?stream=true")
      .header(HOST, "127.0.0.1:5443")
      .header(AUTHORIZATION, "Bearer test-token")
      .header(CONNECTION, "keep-alive, x-remove-me")
      .header("x-remove-me", "must-not-reach-upstream")
      .body(Full::new(Bytes::from_static(b"{\"input\":true}")))
      .unwrap();
    let response = client.send_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
      response.into_body().collect().await.unwrap().to_bytes(),
      Bytes::from_static(b"ok")
    );

    let first = records.recv().await.unwrap();
    assert_eq!(first.method, Method::POST);
    assert_eq!(first.uri, "/v1/chat/completions?stream=true");
    assert_eq!(
      first.host.as_deref(),
      Some(format!("127.0.0.1:{port}").as_str())
    );
    assert_eq!(first.authorization.as_deref(), Some("Bearer test-token"));
    assert!(first.connection.is_none());
    assert!(first.nominated_header.is_none());
    assert_eq!(first.body, Bytes::from_static(b"{\"input\":true}"));

    let request = Request::builder()
      .uri("/v1/models")
      .body(Full::new(Bytes::new()))
      .unwrap();
    let response = client.send_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let second = records.recv().await.unwrap();
    assert_eq!(second.uri, "/v1/models");

    upstream_task.abort();
    gateway_task.abort();
    connection_task.abort();
  }

  #[tokio::test]
  async fn streams_upstream_chunks_before_the_response_completes() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (release_tx, release_rx) = oneshot::channel();
    let upstream_task = tokio::spawn(async move {
      let (mut stream, _) = listener.accept().await.unwrap();
      let mut request = [0; 1024];
      let _ = stream.read(&mut request).await.unwrap();
      stream
        .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nfirst\r\n")
        .await
        .unwrap();
      release_rx.await.unwrap();
      stream.write_all(b"6\r\nsecond\r\n0\r\n\r\n").await.unwrap();
    });

    let (mut client, gateway_task, connection_task) = connect_gateway(port).await;
    let request = Request::builder()
      .uri("/v1/stream")
      .body(Full::new(Bytes::new()))
      .unwrap();
    let response = client.send_request(request).await.unwrap();
    let mut body = response.into_body();
    let first = tokio::time::timeout(Duration::from_secs(1), body.frame())
      .await
      .expect("first chunk must arrive before upstream completes")
      .unwrap()
      .unwrap()
      .into_data()
      .unwrap();
    assert_eq!(first, Bytes::from_static(b"first"));

    release_tx.send(()).unwrap();
    let remainder = body.collect().await.unwrap().to_bytes();
    assert_eq!(remainder, Bytes::from_static(b"second"));

    upstream_task.await.unwrap();
    gateway_task.abort();
    connection_task.abort();
  }

  async fn failure_for(host: &str, port: u16, scheme: Scheme) -> Failure {
    let gateway = test_gateway(host, port, scheme.clone());
    let request = Request::builder()
      .uri(format!("{scheme}://{host}:{port}/"))
      .body(
        Full::new(Bytes::new())
          .map_err(|never| match never {})
          .boxed_unsync(),
      )
      .unwrap();
    let error = gateway.client.request(request).await.unwrap_err();
    Failure::classify(&error)
  }

  #[tokio::test]
  async fn classifies_connection_tls_and_protocol_errors() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
      for _ in 0..2 {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0; 512];
        assert!(socket.read(&mut buf).await.unwrap() > 0);
        socket.write_all(b"invalid protocol\r\n\r\n").await.unwrap();
      }
    });
    assert_eq!(
      failure_for("127.0.0.1", port, Scheme::HTTPS).await,
      Failure::Tls
    );
    assert_eq!(
      failure_for("127.0.0.1", port, Scheme::HTTP).await,
      Failure::Http
    );
    server.await.unwrap();
    assert_eq!(
      failure_for("127.0.0.1", port, Scheme::HTTPS).await,
      Failure::Tcp
    );
  }

  fn capture_warnings() -> (tempfile::NamedTempFile, tracing::subscriber::DefaultGuard) {
    let log = tempfile::NamedTempFile::new().unwrap();
    let subscriber = tracing_subscriber::fmt()
      .with_ansi(false)
      .with_max_level(tracing::Level::WARN)
      .with_writer(log.as_file().try_clone().unwrap())
      .finish();
    (log, tracing::subscriber::set_default(subscriber))
  }

  #[tokio::test]
  async fn cancelling_before_response_headers_leaves_observations_unchanged() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let gateway = test_gateway(
      "127.0.0.1",
      listener.local_addr().unwrap().port(),
      Scheme::HTTP,
    );
    let metrics = gateway.metrics.clone();
    let (mut client, task, connection) = connect_to(gateway).await;
    let request = tokio::spawn(async move {
      client
        .send_request(Request::new(Full::new(Bytes::new())))
        .await
    });
    let _socket = tokio::time::timeout(Duration::from_secs(5), async {
      let (mut socket, _) = listener.accept().await.unwrap();
      assert_eq!(socket.read_u8().await.unwrap(), b'G');
      socket
    })
    .await
    .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(metrics.snapshot().requests, 0);
    request.abort();
    connection.abort();
  }

  #[tokio::test(start_paused = true)]
  async fn each_gateway_applies_the_earlier_deadline_during_tls_setup() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let session = SessionGateways::default();
    session.connector(|| Ok(test_connector())).await.unwrap();
    for (connect, headers, expected, category) in [
      (2, 10, "connection", "connect_timeout"),
      (10, 3, "response headers", "response_timeout"),
    ] {
      let (log, _guard) = capture_warnings();
      let timeouts = GatewayTimeouts {
        connect_secs: std::num::NonZeroU32::new(connect),
        response_header_secs: std::num::NonZeroU32::new(headers),
      };
      let gateway = session
        .gateway("127.0.0.1", listener.local_addr().unwrap().port(), timeouts)
        .await
        .unwrap();
      let metrics = gateway.metrics.clone();
      let (mut client, task, connection) = connect_to(gateway).await;
      let start = tokio::time::Instant::now();
      let response = client
        .send_request(Request::new(Full::new(Bytes::new())))
        .await
        .unwrap();
      assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
      let body = response.into_body().collect().await.unwrap().to_bytes();
      assert!(std::str::from_utf8(&body).unwrap().contains(expected));
      let limit = Duration::from_secs(connect.min(headers).into());
      let warning = std::fs::read_to_string(log.path()).unwrap();
      assert!(warning.contains(&format!("failure={category}")));
      assert_eq!(metrics.snapshot().last_error.as_deref(), Some(category));
      assert_eq!(metrics.snapshot().failures, 1);
      assert!(warning.contains(&format!("timeout_secs={}", limit.as_secs())));
      assert!(start.elapsed() >= limit && start.elapsed() < limit + Duration::from_secs(1));
      task.abort();
      connection.abort();
    }
  }

  #[tokio::test(start_paused = true)]
  async fn unresponsive_upstream_logs_deadline_and_returns_gateway_timeout() {
    let (log, _guard) = capture_warnings();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let (mut client, gateway, connection) =
      connect_gateway(listener.local_addr().unwrap().port()).await;
    let request = Request::builder()
      .uri("/?token=sensitive")
      .body(Full::new(Bytes::new()))
      .unwrap();
    let response = client.send_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    let warning = std::fs::read_to_string(log.path()).unwrap();
    assert!(warning.contains("failure=response_timeout"));
    assert!(warning.contains("timeout_secs=300"));
    assert!(!warning.contains("sensitive"));
    gateway.abort();
    connection.abort();
  }

  #[tokio::test]
  async fn upstream_connection_failure_returns_bad_gateway() {
    let (log, _guard) = capture_warnings();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let (mut client, gateway_task, connection_task) = connect_gateway(port).await;
    let request = Request::builder()
      .uri("/v1/models")
      .body(Full::new(Bytes::new()))
      .unwrap();

    let response = client.send_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(
      std::fs::read_to_string(log.path())
        .unwrap()
        .contains("failure=tcp")
    );

    gateway_task.abort();
    connection_task.abort();
  }

  #[tokio::test]
  async fn rejects_connect_and_unsupported_upgrades() {
    let (mut client, gateway_task, connection_task) = connect_gateway(1).await;
    for (method, uri, upgrade) in [
      (Method::CONNECT, "example.com:443", None),
      (Method::GET, "/", Some("h2c")),
      (Method::GET, "/", Some("websocket")),
    ] {
      let mut request = Request::builder().method(method).uri(uri);
      if let Some(upgrade) = upgrade {
        request = request.header(UPGRADE, upgrade);
      }
      let response = client
        .send_request(request.body(Full::new(Bytes::new())).unwrap())
        .await
        .unwrap();
      assert_eq!(response.status(), StatusCode::BAD_REQUEST);
      response.into_body().collect().await.unwrap();
    }
    gateway_task.abort();
    connection_task.abort();
  }

  #[tokio::test]
  async fn websocket_upgrade_relays_frames_and_buffered_bytes() {
    for upgrade in [
      "Upgrade: websocket",
      "Upgrade: h2c, WebSocket",
      "Upgrade:   WeBsOcKeT  ",
      "Upgrade: h2c\r\nUpgrade: WebSocket",
    ] {
      check_websocket_relay(upgrade, false).await;
    }
  }

  #[tokio::test]
  async fn websocket_upgrade_over_tls_checks_host_and_sni() {
    check_websocket_relay("Upgrade: websocket", true).await;
  }

  #[tokio::test]
  async fn rejects_http10_upgrade_before_contacting_upstream() {
    tokio::time::timeout(Duration::from_secs(5), async {
      let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
      let gateway = test_gateway(
        "127.0.0.1",
        listener.local_addr().unwrap().port(),
        Scheme::HTTP,
      );
      let (mut client, server) = tokio::io::duplex(4096);
      let task = tokio::spawn(async move {
        gateway
          .serve_connection(server, "http10".into())
          .await
          .unwrap()
      });
      client
        .write_all(b"GET / HTTP/1.0\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n")
        .await
        .unwrap();
      let mut response = Vec::new();
      client.read_to_end(&mut response).await.unwrap();
      assert!(
        String::from_utf8(response)
          .unwrap()
          .starts_with("HTTP/1.0 400")
      );
      task.await.unwrap();
      assert!(
        tokio::time::timeout(Duration::from_millis(50), listener.accept())
          .await
          .is_err()
      );
    })
    .await
    .unwrap();
  }

  fn test_server_config() -> tokio_rustls::rustls::ServerConfig {
    let certificate = tokio_rustls::rustls::pki_types::CertificateDer::from(
      include_bytes!("../tests/fixtures/tls/localhost.der").to_vec(),
    );
    tokio_rustls::rustls::ServerConfig::builder_with_provider(default_provider().into())
      .with_safe_default_protocol_versions()
      .unwrap()
      .with_no_client_auth()
      .with_single_cert(
        vec![certificate],
        tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer::from(
          include_bytes!("../tests/fixtures/tls/localhost-key.der").to_vec(),
        )
        .into(),
      )
      .unwrap()
  }

  #[tokio::test]
  async fn tls_probe_verifies_server_without_http_payload() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
      let (stream, _) = listener.accept().await.unwrap();
      let mut tls = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(test_server_config()))
        .accept(stream)
        .await
        .unwrap();
      assert_eq!(tls.get_ref().1.server_name(), Some("localhost"));
      let mut bytes = vec![];
      let _ = tls.read_to_end(&mut bytes).await;
      assert!(bytes.is_empty());
    });
    let session = SessionGateways::default();
    session.connector(|| Ok(test_connector())).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
      session.probe_tls("localhost", port).await.unwrap();
      server.await.unwrap();
    })
    .await
    .unwrap();
  }

  async fn check_websocket_relay(upgrade: &str, use_tls: bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
      let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
      let port = listener.local_addr().unwrap().port();
      let tls_config = test_server_config();
      let upstream_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream: Box<dyn AsyncReadWrite> = if use_tls {
          let stream = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(tls_config)).accept(stream).await.unwrap();
          assert_eq!(stream.get_ref().1.server_name(), Some("localhost"));
          Box::new(stream)
        } else { Box::new(stream) };
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
          request.push(stream.read_u8().await.unwrap());
        }
        let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
        assert!(request.starts_with("get /events?token=1 http/1.1"));
        if use_tls { assert!(request.contains(&format!("host: localhost:{port}\r\n"))); }
        assert!(request.contains("upgrade: websocket"));
        assert!(request.contains(&"sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==".to_ascii_lowercase()));
        assert!(!request.contains("x-remove-me:"));
        // Send a frame with the headers to exercise Hyper's upgrade read buffer.
        stream.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n\x81\x02hi").await.unwrap();
        let mut frame = [0; 8];
        stream.read_exact(&mut frame).await.unwrap();
        assert_eq!(&frame, b"\x81\x82\x01\x02\x03\x04ik");
      });
      let gateway = if use_tls {
        test_gateway("localhost", port, Scheme::HTTPS)
      } else { test_gateway("127.0.0.1", port, Scheme::HTTP) };
      let (mut client, server) = tokio::io::duplex(4096);
      let gateway_task = tokio::spawn(async move {
        gateway.serve_connection(server, "websocket-test".into()).await.unwrap();
      });
      let request = format!("GET /events?token=1 HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive, Upgrade, x-remove-me\r\n{upgrade}\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nX-Remove-Me: secret\r\n\r\n");
      client.write_all(request.as_bytes()).await.unwrap();
      let mut headers = Vec::new();
      while !headers.ends_with(b"\r\n\r\n") {
        headers.push(client.read_u8().await.unwrap());
      }
      let headers = String::from_utf8(headers).unwrap().to_ascii_lowercase();
      assert!(headers.starts_with("http/1.1 101"));
      assert!(headers.contains(&"sec-websocket-accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".to_ascii_lowercase()));
      let mut frame = [0; 4];
      client.read_exact(&mut frame).await.unwrap();
      assert_eq!(&frame, b"\x81\x02hi");
      client.write_all(b"\x81\x82\x01\x02\x03\x04ik").await.unwrap();
      upstream_task.await.unwrap();
      drop(client);
      gateway_task.await.unwrap();
    }).await.expect("WebSocket relay must complete");
  }

  #[tokio::test]
  async fn validates_upstream_upgrade_and_preserves_http_rejections() {
    tokio::time::timeout(Duration::from_secs(5), async {
      for (status, headers, expected) in [
        (
          "101 Switching Protocols",
          "Connection: Upgrade\r\nUpgrade: h2c, websocket\r\n",
          StatusCode::BAD_GATEWAY,
        ),
        (
          "101 Switching Protocols",
          "Connection: Upgrade\r\nUpgrade: websocket\r\nUpgrade: h2c\r\n",
          StatusCode::BAD_GATEWAY,
        ),
        (
          "101 Switching Protocols",
          "Connection: Upgrade\r\n",
          StatusCode::BAD_GATEWAY,
        ),
        (
          "101 Switching Protocols",
          "Upgrade: websocket\r\n",
          StatusCode::BAD_GATEWAY,
        ),
        (
          "403 Forbidden",
          "Content-Length: 6\r\n",
          StatusCode::FORBIDDEN,
        ),
      ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let upstream_task = tokio::spawn(async move {
          let (mut stream, _) = listener.accept().await.unwrap();
          let mut request = Vec::new();
          while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
          }
          stream
            .write_all(format!("HTTP/1.1 {status}\r\n{headers}\r\ndenied").as_bytes())
            .await
            .unwrap();
        });
        let (mut client, gateway_task, connection_task) = connect_gateway(port).await;
        let request = Request::builder()
          .uri("/events")
          .header(CONNECTION, "Upgrade")
          .header(UPGRADE, "websocket")
          .body(Full::new(Bytes::new()))
          .unwrap();
        let response = client.send_request(request).await.unwrap();
        assert_eq!(response.status(), expected);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        if expected == StatusCode::FORBIDDEN {
          assert_eq!(&body[..], b"denied");
        }
        upstream_task.await.unwrap();
        gateway_task.abort();
        connection_task.abort();
      }
    })
    .await
    .expect("upstream response checks must complete");
  }

  #[test]
  fn host_header_omits_only_the_scheme_default_port() {
    let default_https = test_gateway("gateway.internal", 443, Scheme::HTTPS);
    assert_eq!(default_https.host_header, "gateway.internal");
    assert_eq!(default_https.upstream_label, "gateway.internal:443");

    let custom_https = test_gateway("gateway.internal", 8443, Scheme::HTTPS);
    assert_eq!(custom_https.host_header, "gateway.internal:8443");

    let default_https_ipv6 = test_gateway("::1", 443, Scheme::HTTPS);
    assert_eq!(default_https_ipv6.host_header, "[::1]");

    let default_http = test_gateway("gateway.internal", 80, Scheme::HTTP);
    assert_eq!(default_http.host_header, "gateway.internal");
  }
}
