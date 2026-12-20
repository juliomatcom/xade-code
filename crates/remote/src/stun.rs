//! A minimal STUN client (RFC 5389): one Binding Request from the WebRTC socket to learn the
//! public address a NAT maps it to. Best effort: offline or blocked, it yields `None` and
//! pairing stays LAN-only.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::time::{timeout, Instant};
use uuid::Uuid;

pub const DEFAULT_STUN_SERVER: &str = "stun.cloudflare.com:3478";

const MAGIC_COOKIE: u32 = 0x2112_A442;
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
const FAMILY_IPV4: u8 = 0x01;
const HEADER_LEN: usize = 20;

pub(crate) type Txn = [u8; 12];

pub(crate) fn random_txn() -> Txn {
    let mut txn = [0u8; 12];
    txn.copy_from_slice(&Uuid::new_v4().as_bytes()[..12]);
    txn
}

/// A Binding Request with no attributes.
pub(crate) fn binding_request(txn: &Txn) -> [u8; HEADER_LEN] {
    let mut out = [0u8; HEADER_LEN];
    out[0..2].copy_from_slice(&BINDING_REQUEST.to_be_bytes());
    // Message length stays 0: no attributes.
    out[4..8].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());
    out[8..20].copy_from_slice(txn);
    out
}

/// The mapped IPv4 address of a Binding Success Response for `txn`, or `None` for anything
/// else (other message types, another transaction, malformed or IPv6-only answers).
pub(crate) fn parse_binding_response(buf: &[u8], txn: &Txn) -> Option<SocketAddrV4> {
    if buf.len() < HEADER_LEN {
        return None;
    }
    if u16::from_be_bytes([buf[0], buf[1]]) != BINDING_SUCCESS {
        return None;
    }
    let len = usize::from(u16::from_be_bytes([buf[2], buf[3]]));
    if u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]) != MAGIC_COOKIE || buf[8..20] != txn[..]
    {
        return None;
    }
    let body = buf.get(HEADER_LEN..HEADER_LEN.checked_add(len)?)?;
    let (mut xored, mut plain) = (None, None);
    let mut rest = body;
    while rest.len() >= 4 {
        let kind = u16::from_be_bytes([rest[0], rest[1]]);
        let alen = usize::from(u16::from_be_bytes([rest[2], rest[3]]));
        let value = rest.get(4..4 + alen)?;
        // Values are padded to a multiple of four.
        let next = 4 + alen.div_ceil(4) * 4;
        match kind {
            ATTR_XOR_MAPPED_ADDRESS => xored = address(value, true),
            ATTR_MAPPED_ADDRESS => plain = address(value, false),
            _ => {}
        }
        rest = rest.get(next..).unwrap_or(&[]);
    }
    xored.or(plain)
}

fn address(value: &[u8], xored: bool) -> Option<SocketAddrV4> {
    if value.len() < 8 || value[1] != FAMILY_IPV4 {
        return None;
    }
    let mut port = u16::from_be_bytes([value[2], value[3]]);
    let mut ip = u32::from_be_bytes([value[4], value[5], value[6], value[7]]);
    if xored {
        port ^= (MAGIC_COOKIE >> 16) as u16;
        ip ^= MAGIC_COOKIE;
    }
    Some(SocketAddrV4::new(Ipv4Addr::from(ip), port))
}

/// Whether `ip` can be a routable public address; a STUN answer that is not one is bogus.
pub(crate) fn is_public(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    let cgnat = a == 100 && (64..128).contains(&b);
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || cgnat)
}

/// The public address `sock` is seen from by `server`, or `None` if it does not answer
/// within `wait` (offline, blocked, no IPv4 for the name) or reports a non-public address.
pub async fn discover_srflx(
    sock: &UdpSocket,
    server: &str,
    wait: Duration,
) -> Option<SocketAddrV4> {
    let deadline = Instant::now() + wait;
    let work = async {
        let target = tokio::net::lookup_host(server)
            .await
            .ok()?
            .find(SocketAddr::is_ipv4)?;
        let txn = random_txn();
        sock.send_to(&binding_request(&txn), target).await.ok()?;
        let mut buf = [0u8; 576];
        loop {
            let (n, from) = sock.recv_from(&mut buf).await.ok()?;
            if from == target {
                if let Some(addr) = parse_binding_response(&buf[..n], &txn) {
                    return is_public(*addr.ip()).then_some(addr);
                }
            }
        }
    };
    timeout(deadline.saturating_duration_since(Instant::now()), work)
        .await
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TXN: Txn = [7; 12];

    fn response(attrs: &[(u16, Vec<u8>)], txn: &Txn) -> Vec<u8> {
        let mut body = Vec::new();
        for (kind, value) in attrs {
            body.extend_from_slice(&kind.to_be_bytes());
            body.extend_from_slice(&(value.len() as u16).to_be_bytes());
            body.extend_from_slice(value);
            body.resize(body.len().div_ceil(4) * 4, 0);
        }
        let mut out = Vec::new();
        out.extend_from_slice(&BINDING_SUCCESS.to_be_bytes());
        out.extend_from_slice(&(body.len() as u16).to_be_bytes());
        out.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        out.extend_from_slice(txn);
        out.extend_from_slice(&body);
        out
    }

    fn xor_value(ip: Ipv4Addr, port: u16) -> Vec<u8> {
        let mut v = vec![0, FAMILY_IPV4];
        v.extend_from_slice(&(port ^ (MAGIC_COOKIE >> 16) as u16).to_be_bytes());
        v.extend_from_slice(&(u32::from(ip) ^ MAGIC_COOKIE).to_be_bytes());
        v
    }

    fn plain_value(ip: Ipv4Addr, port: u16) -> Vec<u8> {
        let mut v = vec![0, FAMILY_IPV4];
        v.extend_from_slice(&port.to_be_bytes());
        v.extend_from_slice(&ip.octets());
        v
    }

    #[test]
    fn the_request_is_a_bare_binding_request() {
        let r = binding_request(&TXN);
        assert_eq!(&r[0..2], &[0x00, 0x01]);
        assert_eq!(&r[2..4], &[0, 0]);
        assert_eq!(&r[4..8], &[0x21, 0x12, 0xA4, 0x42]);
        assert_eq!(&r[8..20], &TXN);
    }

    #[test]
    fn parses_xor_mapped_address() {
        let ip = Ipv4Addr::new(203, 0, 113, 42);
        let buf = response(&[(ATTR_XOR_MAPPED_ADDRESS, xor_value(ip, 51234))], &TXN);
        assert_eq!(
            parse_binding_response(&buf, &TXN),
            Some(SocketAddrV4::new(ip, 51234))
        );
    }

    #[test]
    fn falls_back_to_mapped_address_and_prefers_the_xor_one() {
        let ip = Ipv4Addr::new(198, 51, 100, 9);
        let plain = response(&[(ATTR_MAPPED_ADDRESS, plain_value(ip, 4000))], &TXN);
        assert_eq!(
            parse_binding_response(&plain, &TXN),
            Some(SocketAddrV4::new(ip, 4000))
        );
        let both = response(
            &[
                (
                    ATTR_MAPPED_ADDRESS,
                    plain_value(Ipv4Addr::new(1, 1, 1, 1), 1),
                ),
                (ATTR_XOR_MAPPED_ADDRESS, xor_value(ip, 4000)),
            ],
            &TXN,
        );
        assert_eq!(
            parse_binding_response(&both, &TXN),
            Some(SocketAddrV4::new(ip, 4000))
        );
    }

    #[test]
    fn skips_unknown_attributes_and_padding() {
        let ip = Ipv4Addr::new(203, 0, 113, 1);
        let buf = response(
            &[
                (0x8022, b"xade".to_vec()),
                (0x8028, vec![1, 2, 3]),
                (ATTR_XOR_MAPPED_ADDRESS, xor_value(ip, 9)),
            ],
            &TXN,
        );
        assert_eq!(
            parse_binding_response(&buf, &TXN),
            Some(SocketAddrV4::new(ip, 9))
        );
    }

    #[test]
    fn ignores_a_mismatched_transaction_and_junk() {
        let ip = Ipv4Addr::new(203, 0, 113, 42);
        let attrs = [(ATTR_XOR_MAPPED_ADDRESS, xor_value(ip, 1))];
        assert_eq!(
            parse_binding_response(&response(&attrs, &[9; 12]), &TXN),
            None
        );
        assert_eq!(parse_binding_response(&[], &TXN), None);
        assert_eq!(parse_binding_response(&[0u8; 19], &TXN), None);
        let mut error = response(&attrs, &TXN);
        error[0..2].copy_from_slice(&0x0111u16.to_be_bytes());
        assert_eq!(parse_binding_response(&error, &TXN), None);
        let mut cookie = response(&attrs, &TXN);
        cookie[4] ^= 1;
        assert_eq!(parse_binding_response(&cookie, &TXN), None);
        let mut short = response(&attrs, &TXN);
        short.truncate(short.len() - 3);
        assert_eq!(parse_binding_response(&short, &TXN), None);
        let v6 = response(
            &[(ATTR_XOR_MAPPED_ADDRESS, vec![0, 2, 0, 0, 0, 0, 0, 0])],
            &TXN,
        );
        assert_eq!(parse_binding_response(&v6, &TXN), None);
    }

    /// A STUN server on loopback that first sends a wrong-transaction answer, then the real one.
    async fn mock_server(reply: SocketAddrV4) -> SocketAddr {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let Ok((n, from)) = server.recv_from(&mut buf).await else {
                return;
            };
            assert_eq!(n, HEADER_LEN);
            let mut txn = [0u8; 12];
            txn.copy_from_slice(&buf[8..20]);
            let value = xor_value(*reply.ip(), reply.port());
            let wrong = response(&[(ATTR_XOR_MAPPED_ADDRESS, value.clone())], &[0xEE; 12]);
            let _ = server.send_to(&wrong, from).await;
            let right = response(&[(ATTR_XOR_MAPPED_ADDRESS, value)], &txn);
            let _ = server.send_to(&right, from).await;
        });
        addr
    }

    #[tokio::test]
    async fn discovers_the_mapped_address_from_a_loopback_server() {
        let public = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 42), 51234);
        let server = mock_server(public).await;
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let found = discover_srflx(&sock, &server.to_string(), Duration::from_secs(2)).await;
        assert_eq!(found, Some(public));
    }

    #[test]
    fn only_public_addresses_pass_the_sanity_filter() {
        for ip in [
            [10, 0, 0, 1],
            [172, 16, 5, 5],
            [192, 168, 1, 20],
            [127, 0, 0, 1],
            [0, 0, 0, 0],
            [169, 254, 1, 1],
            [100, 64, 0, 1],
            [100, 127, 255, 1],
            [255, 255, 255, 255],
            [224, 0, 0, 1],
        ] {
            assert!(!is_public(Ipv4Addr::from(ip)), "{ip:?}");
        }
        for ip in [
            [203, 0, 113, 42],
            [8, 8, 8, 8],
            [100, 63, 0, 1],
            [100, 128, 0, 1],
        ] {
            assert!(is_public(Ipv4Addr::from(ip)), "{ip:?}");
        }
    }

    #[tokio::test]
    async fn a_private_mapped_address_is_rejected() {
        let server = mock_server(SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 20), 4000)).await;
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let found = discover_srflx(&sock, &server.to_string(), Duration::from_secs(2)).await;
        assert_eq!(found, None);
    }

    #[tokio::test]
    async fn a_silent_server_yields_none_within_the_timeout() {
        let silent = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let start = std::time::Instant::now();
        let found = discover_srflx(
            &sock,
            &silent.local_addr().unwrap().to_string(),
            Duration::from_millis(150),
        )
        .await;
        assert_eq!(found, None);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
