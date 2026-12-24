//! Dynamic proxies run on the local end of a forwarded SSH channel.
use crate::{
  config::ChannelMode,
  http_gateway::{
    GatewayBody, UPSTREAM_HEADER_TIMEOUT, incoming_body, prepare_upstream_request,
    strip_hop_by_hop_headers, supported_response_encoding, supported_transfer_encoding,
    text_response, upstream_client_builder,
  },
};
use hyper::{
  Method, Request, Response, StatusCode, Uri,
  body::Incoming,
  header::{HOST, UPGRADE},
  service::service_fn,
};
use hyper_util::{
  client::legacy::{Client, connect::HttpConnector},
  rt::{TokioIo, TokioTimer},
};
use std::{convert::Infallible, io, time::Duration};
use tokio::{
  io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
  net::TcpStream,
  sync::Mutex,
  time::timeout,
};

const HANDSHAKE: Duration = Duration::from_secs(10);
const DIAL: Duration = Duration::from_secs(30);

pub(crate) async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
  stream: S,
  mode: ChannelMode,
) -> io::Result<()> {
  // Peek without consuming the greeting or any pipelined bytes.
  let mut stream = BufReader::new(stream);
  let socks = match mode {
    ChannelMode::Mixed => timeout(HANDSHAKE, stream.fill_buf()).await??.first() == Some(&5),
    ChannelMode::Socks5 => true,
    ChannelMode::Http => false,
    _ => return Err(io::ErrorKind::InvalidInput.into()),
  };
  if socks {
    let mut outgoing = crate::socks5::connect(&mut stream).await?;
    tokio::io::copy_bidirectional(&mut stream, &mut outgoing).await?;
    return Ok(());
  }

  let mut connector = HttpConnector::new();
  connector.set_connect_timeout(Some(DIAL));
  let client = upstream_client_builder().build(connector);
  let tunnel = Mutex::new(None);
  // Keep the relay in this task so SSH cancellation also drops the TCP socket.
  let read_buf = hyper::server::conn::http1::Builder::new()
    .half_close(true)
    .timer(TokioTimer::new())
    .header_read_timeout(HANDSHAKE)
    .serve_connection(
      TokioIo::new(&mut stream),
      service_fn(|request| handle(request, &client, &tunnel)),
    )
    .without_shutdown()
    .await
    .map_err(io::Error::other)?
    .read_buf;
  if let Some(mut upstream) = tunnel.into_inner() {
    upstream.write_all(&read_buf).await?;
    tokio::io::copy_bidirectional(&mut stream, &mut upstream).await?;
  }
  Ok(())
}

/// Normalize an empty HTTP port before Hyper derives Host and the pool key.
/// CONNECT uses authority-form and still requires an explicit nonzero port.
fn normalize_target(uri: &mut Uri) -> Option<()> {
  let authority = uri.authority()?;
  let host = authority.host();
  if authority.as_str().contains('@') || host.is_empty() {
    return None;
  }
  // host() retains IPv6 brackets. An unparseable port is not an omitted one.
  match authority.as_str().strip_prefix(host)? {
    "" => Some(()),
    ":" if uri.scheme_str() == Some("http") => {
      let mut parts = uri.clone().into_parts();
      parts.authority = Some(host.parse().ok()?);
      *uri = Uri::from_parts(parts).ok()?;
      Some(())
    }
    suffix => {
      let digits = suffix.strip_prefix(':')?;
      // Rust's unsigned integer parser also accepts a leading '+'.
      if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
      }
      authority.port_u16().filter(|port| *port != 0).map(|_| ())
    }
  }
}

async fn handle(
  mut request: Request<Incoming>,
  client: &Client<HttpConnector, Incoming>,
  tunnel: &Mutex<Option<TcpStream>>,
) -> Result<Response<GatewayBody>, Infallible> {
  let invalid = || text_response(StatusCode::BAD_REQUEST, "Invalid proxy request target\n");
  let failed = || text_response(StatusCode::BAD_GATEWAY, "Upstream connection failed\n");
  let expired = || text_response(StatusCode::GATEWAY_TIMEOUT, "Upstream timed out\n");
  if !supported_transfer_encoding(request.headers()) {
    return Ok(text_response(
      StatusCode::NOT_IMPLEMENTED,
      "Unsupported transfer encoding\n",
    ));
  }
  if normalize_target(request.uri_mut()).is_none() {
    return Ok(invalid());
  }
  let uri = request.uri();
  if request.method() == Method::CONNECT {
    let Some(authority) = uri.authority() else {
      return Ok(invalid());
    };
    let Some(port) = authority.port_u16() else {
      return Ok(invalid());
    };
    if uri.scheme().is_some() || uri.path_and_query().is_some() {
      return Ok(invalid());
    }
    let host = authority
      .host()
      .trim_start_matches('[')
      .trim_end_matches(']');
    return Ok(
      match timeout(DIAL, TcpStream::connect((host, port))).await {
        Ok(Ok(socket)) => {
          *tunnel.lock().await = Some(socket);
          text_response(StatusCode::OK, "")
        }
        Ok(Err(_)) => failed(),
        Err(_) => expired(),
      },
    );
  }
  if uri.scheme_str() != Some("http") || request.headers().contains_key(UPGRADE) {
    return Ok(invalid());
  }
  // The absolute request URI determines both the destination and Host.
  let is_head = request.method() == Method::HEAD;
  prepare_upstream_request(&mut request);
  request.headers_mut().remove(HOST);
  Ok(
    match timeout(UPSTREAM_HEADER_TIMEOUT, client.request(request)).await {
      Ok(Ok(mut response))
        if response.status() != StatusCode::SWITCHING_PROTOCOLS
          && supported_response_encoding(is_head, &response) =>
      {
        strip_hop_by_hop_headers(response.headers_mut());
        response.map(incoming_body)
      }
      Ok(_) => failed(),
      Err(_) => expired(),
    },
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::{
    io::{AsyncReadExt, duplex},
    net::TcpListener,
  };

  async fn read_request_headers(server: &mut TcpStream) {
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
      headers.push(server.read_u8().await.unwrap());
    }
  }

  #[test]
  fn accepts_ipv6_with_optional_port_but_rejects_invalid_ports() {
    for (value, expected) in [
      ("[::1]", "[::1]"),
      ("[::1]:8080", "[::1]:8080"),
      ("[::1]:", "[::1]"),
      ("localhost:", "localhost"),
      ("localhost", "localhost"),
    ] {
      let mut uri = format!("http://{value}/p?q=1").parse().unwrap();
      normalize_target(&mut uri).unwrap();
      assert_eq!(uri.to_string(), format!("http://{expected}/p?q=1"));
    }
    for value in [
      "[::1]:0",
      "[::1]:65536",
      "localhost:bad",
      "localhost:+8080",
      "[::1]:+80",
    ] {
      let mut uri = format!("http://{value}/").parse().unwrap();
      assert!(normalize_target(&mut uri).is_none(), "{value}");
    }
  }

  #[tokio::test]
  async fn response_survives_client_half_close() {
    timeout(Duration::from_secs(5), async {
      let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      let (mut client, stream) = duplex(4096);
      let task = tokio::spawn(serve(stream, ChannelMode::Mixed));
      let request = format!("GET http://{addr}/ HTTP/1.1\r\nHost: {addr}\r\n\r\n");
      client.write_all(request.as_bytes()).await.unwrap();
      let (mut server, _) = listener.accept().await.unwrap();
      read_request_headers(&mut server).await;
      client.shutdown().await.unwrap();
      tokio::time::sleep(Duration::from_millis(20)).await;
      server
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nlate")
        .await
        .unwrap();
      let mut response = String::new();
      client.read_to_string(&mut response).await.unwrap();
      assert!(response.ends_with("\r\n\r\nlate"), "{response}");
      task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
  }

  #[tokio::test]
  async fn preserves_bodyless_status_with_transfer_metadata() {
    for (method, status) in [("HEAD", "200 OK"), ("GET", "304 Not Modified")] {
      timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (mut client, stream) = duplex(4096);
        let task = tokio::spawn(serve(stream, ChannelMode::Http));
        let request =
          format!("{method} http://{addr}/ HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        client.write_all(request.as_bytes()).await.unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        read_request_headers(&mut server).await;
        let reply = format!("HTTP/1.1 {status}\r\nTransfer-Encoding: gzip, chunked\r\n\r\n");
        server.write_all(reply.as_bytes()).await.unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).await.unwrap();
        assert!(
          response.starts_with(&format!("HTTP/1.1 {status}")),
          "{response}"
        );
        assert!(!response.to_lowercase().contains("transfer-encoding"));
        task.await.unwrap().unwrap();
      })
      .await
      .unwrap();
    }
  }

  #[tokio::test]
  async fn rejects_unsupported_transfer_codings_on_both_hops() {
    timeout(Duration::from_secs(5), async {
      let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      for coding in ["gzip, chunked", "gzip\r\nTransfer-Encoding: chunked"] {
        let (mut client, stream) = duplex(4096);
        let task = tokio::spawn(serve(stream, ChannelMode::Http));
        let request = format!(
          "POST http://{addr}/ HTTP/1.1\r\nHost: {addr}\r\n\
           Transfer-Encoding: {coding}\r\nConnection: close\r\n\r\n3\r\nabc\r\n0\r\n\r\n"
        );
        client.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 501"), "{response}");
        task.await.unwrap().unwrap();
      }

      let (mut client, stream) = duplex(4096);
      let task = tokio::spawn(serve(stream, ChannelMode::Mixed));
      let request =
        format!("GET http://{addr}/ HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
      client.write_all(request.as_bytes()).await.unwrap();
      let (mut server, _) = listener.accept().await.unwrap();
      read_request_headers(&mut server).await;
      server
        .write_all(
          b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
        )
        .await
        .unwrap();
      let mut response = String::new();
      client.read_to_string(&mut response).await.unwrap();
      assert!(response.starts_with("HTTP/1.1 502"), "{response}");
      assert!(!response.contains("abc"));
      task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
  }

  #[tokio::test]
  async fn forwards_chunked_request_bodies() {
    use http_body_util::{BodyExt, Empty};
    for method in ["GET", "HEAD", "POST"] {
      timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (mut client, stream) = duplex(4096);
        let task = tokio::spawn(serve(stream, ChannelMode::Http));
        let request = format!(
          "{method} http://{addr}/ HTTP/1.1\r\n\
          Host: {addr}\r\nTransfer-Encoding: chunked\r\n\
          Connection: close\r\n\r\n2\r\nda\r\n2\r\nta\r\n0\r\n\r\n"
        );
        client.write_all(request.as_bytes()).await.unwrap();
        let (server, _) = listener.accept().await.unwrap();
        let upstream = service_fn(|request: Request<Incoming>| async move {
          assert_eq!(request.method(), method);
          assert_eq!(
            request.collect().await.unwrap().to_bytes(),
            "data",
            "{method}"
          );
          Ok::<_, Infallible>(Response::new(Empty::<bytes::Bytes>::new()))
        });
        hyper::server::conn::http1::Builder::new()
          .keep_alive(false)
          .serve_connection(TokioIo::new(server), upstream)
          .await
          .unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        task.await.unwrap().unwrap();
      })
      .await
      .unwrap();
    }
  }

  #[tokio::test]
  async fn http_routes_by_absolute_uri_and_strips_proxy_headers() {
    timeout(Duration::from_secs(5), async {
      let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
      let addr = listener.local_addr().unwrap();
      let (mut client, stream) = duplex(4096);
      let task = tokio::spawn(serve(stream, ChannelMode::Http));
      client
        .write_all(
          format!(
            "POST http://{addr}/p?q=1 HTTP/1.1\r\n\
        Host: wrong\r\nProxy-Authorization: secret\r\n\
        Connection: close, x-private\r\nX-Private: secret\r\n\
        Content-Length: 4\r\n\r\ndata"
          )
          .as_bytes(),
        )
        .await
        .unwrap();
      let (mut server, _) = listener.accept().await.unwrap();
      let mut received = Vec::new();
      while !received.ends_with(b"\r\n\r\ndata") {
        received.push(server.read_u8().await.unwrap());
      }
      let headers = String::from_utf8(received).unwrap().to_lowercase();
      assert!(headers.starts_with("post /p?q=1 http/1.1"));
      assert!(headers.contains(&format!("host: {addr}\r\n")));
      assert!(!headers.contains("secret"));
      server
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
        .await
        .unwrap();
      let mut response = String::new();
      client.read_to_string(&mut response).await.unwrap();
      assert!(response.ends_with("\r\n\r\nok"));
      task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
  }

  #[tokio::test]
  async fn rejects_origin_form_and_invalid_proxy_ports() {
    for line in [
      "GET /",
      "CONNECT localhost",
      "CONNECT localhost:",
      "CONNECT localhost:+8080",
      "GET http://localhost:+8080/",
      "GET http://localhost:65536/",
    ] {
      let (mut client, stream) = duplex(4096);
      let task = tokio::spawn(serve(stream, ChannelMode::Http));
      client
        .write_all(
          format!("{line} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
      let mut response = String::new();
      client.read_to_string(&mut response).await.unwrap();
      assert!(response.starts_with("HTTP/1.1 400"), "{response}");
      task.await.unwrap().unwrap();
    }
  }
}
