//! SOCKS5 CONNECT over an SSH forwarded stream (RFC 1928).
use std::{
  io,
  net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
  time::Duration,
};
use tokio::{
  io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
  net::TcpStream,
  time::timeout,
};

const HANDSHAKE: Duration = Duration::from_secs(10);
const DIAL: Duration = Duration::from_secs(30);

/// Read exactly one request so pipelined application bytes remain in the stream.
async fn request<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S) -> io::Result<(String, u16)> {
  if s.read_u8().await? != 5 {
    return Err(io::ErrorKind::InvalidData.into());
  }
  let count = s.read_u8().await?;
  let mut buf = [0; 255];
  let methods = &mut buf[..count as usize];
  s.read_exact(methods).await?;
  if !methods.contains(&0) {
    s.write_all(&[5, 255]).await?;
    return Err(io::ErrorKind::PermissionDenied.into());
  }
  s.write_all(&[5, 0]).await?;
  let mut header = [0; 4];
  s.read_exact(&mut header).await?;
  let host = match header {
    [5, 1, 0, 1] => Ipv4Addr::from(s.read_u32().await?).to_string(),
    [5, 1, 0, 4] => Ipv6Addr::from(s.read_u128().await?).to_string(),
    [5, 1, 0, 3] => {
      let len = s.read_u8().await?;
      let name = &mut buf[..len as usize];
      s.read_exact(name).await?;
      match std::str::from_utf8(name) {
        Ok(name) if !name.is_empty() && !name.contains('\0') => name.to_owned(),
        _ => return reject(s, 8).await,
      }
    }
    [5, 1, 0, _] => return reject(s, 8).await,
    [5, _, 0, _] => return reject(s, 7).await,
    _ => return reject(s, 1).await,
  };
  Ok((host, s.read_u16().await?))
}

async fn reject<S: AsyncWrite + Unpin>(s: &mut S, code: u8) -> io::Result<(String, u16)> {
  reply(s, code, SocketAddr::from(([0; 4], 0))).await?;
  Err(io::ErrorKind::InvalidData.into())
}

async fn reply<S: AsyncWrite + Unpin>(s: &mut S, code: u8, addr: SocketAddr) -> io::Result<()> {
  let mut bytes = vec![5, code, 0];
  match addr.ip() {
    IpAddr::V4(ip) => {
      bytes.push(1);
      bytes.extend(ip.octets());
    }
    IpAddr::V6(ip) => {
      bytes.push(4);
      bytes.extend(ip.octets());
    }
  }
  bytes.extend(addr.port().to_be_bytes());
  s.write_all(&bytes).await
}

/// Resolve domain names on this machine and report the outbound socket's bound address.
pub(super) async fn connect<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S) -> io::Result<TcpStream> {
  let (host, port) = timeout(HANDSHAKE, request(s)).await??;
  dial(s, TcpStream::connect((host.as_str(), port))).await
}

async fn dial(
  s: &mut (impl AsyncWrite + Unpin),
  connection: impl Future<Output = io::Result<TcpStream>>,
) -> io::Result<TcpStream> {
  match timeout(DIAL, connection)
    .await
    .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
  {
    Ok(stream) => {
      timeout(HANDSHAKE, reply(s, 0, stream.local_addr()?)).await??;
      Ok(stream)
    }
    Err(error) => {
      let code = match error.kind() {
        io::ErrorKind::PermissionDenied => 2,
        io::ErrorKind::NetworkUnreachable => 3,
        io::ErrorKind::ConnectionRefused => 5,
        _ => 4,
      };
      timeout(HANDSHAKE, reply(s, code, SocketAddr::from(([0; 4], 0)))).await??;
      Err(error)
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::{io::duplex, net::TcpListener};

  #[tokio::test(start_paused = true)]
  async fn stalled_handshake_times_out() {
    let (mut s, _peer) = duplex(64);
    assert_eq!(
      connect(&mut s).await.unwrap_err().kind(),
      io::ErrorKind::TimedOut
    );
  }

  #[tokio::test(start_paused = true)]
  async fn failed_dials_reply_without_external_network_access() {
    use io::ErrorKind;
    let (mut s, mut peer) = duplex(64);
    for (kind, code) in [
      (ErrorKind::ConnectionRefused, 5),
      (ErrorKind::NotFound, 4),
      (ErrorKind::NetworkUnreachable, 3),
    ] {
      let error = dial(&mut s, std::future::ready(Err(kind.into())))
        .await
        .unwrap_err();
      assert_eq!(error.kind(), kind);
      let mut response = [0; 10];
      peer.read_exact(&mut response).await.unwrap();
      assert_eq!(&response[..2], &[5, code]);
    }
    assert_eq!(
      dial(&mut s, std::future::pending())
        .await
        .unwrap_err()
        .kind(),
      ErrorKind::TimedOut
    );
  }

  #[tokio::test]
  async fn rejects_unsupported_requests() {
    for (packet, expected) in [
      (&[5, 1, 2][..], &[5, 255][..]),
      (&[5, 1, 0, 5, 2, 0, 1], &[5, 0, 5, 7]),
      (&[5, 1, 0, 5, 3, 0, 1], &[5, 0, 5, 7]),
      (&[5, 1, 0, 5, 1, 0, 9], &[5, 0, 5, 8]),
      (&[5, 1, 0, 5, 1, 0, 3, 0], &[5, 0, 5, 8]),
      (&[5, 1, 0, 5, 1, 0, 3, 1, 255], &[5, 0, 5, 8]),
    ] {
      let (mut s, mut peer) = duplex(64);
      peer.write_all(packet).await.unwrap();
      peer.shutdown().await.unwrap();
      assert!(connect(&mut s).await.is_err());
      drop(s);
      let mut reply = Vec::new();
      peer.read_to_end(&mut reply).await.unwrap();
      assert!(reply.starts_with(expected));
    }
  }

  #[tokio::test]
  async fn reads_ipv6() {
    let (mut s, mut peer) = duplex(64);
    peer.write_all(&[5, 1, 0, 5, 1, 0, 4]).await.unwrap();
    peer.write_u128(1).await.unwrap();
    peer.write_u16(443).await.unwrap();
    assert_eq!(request(&mut s).await.unwrap(), ("::1".into(), 443));
  }

  async fn round_trip(address: &[u8]) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (mut s, mut client) = duplex(128);
    client.write_all(&[5, 2, 2, 0, 5, 1, 0]).await.unwrap();
    client.write_all(address).await.unwrap();
    client
      .write_u16(listener.local_addr().unwrap().port())
      .await
      .unwrap();
    client.write_all(b"ping").await.unwrap();
    client.shutdown().await.unwrap();
    let mut remote = connect(&mut s).await.unwrap();
    let (mut target, _) = listener.accept().await.unwrap();
    target.write_all(b"pong").await.unwrap();
    target.shutdown().await.unwrap();
    tokio::io::copy_bidirectional(&mut s, &mut remote)
      .await
      .unwrap();
    let mut buf = [0; 16];
    client.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf[..6], &[5, 0, 5, 0, 0, 1]);
    assert_eq!(&buf[12..], b"pong");
    target.read_exact(&mut buf[..4]).await.unwrap();
    assert_eq!(&buf[..4], b"ping");
  }

  #[tokio::test]
  async fn concurrent_domain_and_ipv4_requests_preserve_pipelined_data() {
    tokio::join!(
      round_trip(b"\x03\x09localhost"),
      round_trip(&[1, 127, 0, 0, 1])
    );
  }
}
