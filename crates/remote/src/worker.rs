//! Relay worker: the phone posts its sealed answer over HTTPS and the desktop hears it on a
//! WebSocket, so a phone on mobile data reaches the computer without a router port forward. The
//! worker only ever relays ciphertext keyed by the pairing or reconnect token, which it never sees.
//!
//! On a reconnect the desktop answers with its own current public addresses, on a second channel
//! derived from the same token, so a phone holding an old QR learns where the desktop is now.

use std::net::SocketAddrV4;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use hkdf::Hkdf;
use sha2::Sha256;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

use crate::host::ReconnectTokens;
use crate::payload::AnswerPayload;

/// The worker Xade Code uses unless `remote.worker_url` names another.
pub const DEFAULT_URL: &str = "https://relay.xadecode.workers.dev";
/// A sealed answer older or newer than this is dropped (clock skew allowance included).
const MAX_AGE_MS: u64 = 5 * 60 * 1000;
/// The largest body the worker relays.
const MAX_BODY: usize = 1024;
/// A wire constant: changing it breaks pairing with pages that use the old one.
const SALT: &[u8] = b"xade-mailbox-v1";
const NONCE_LEN: usize = 12;
/// AAD suffix for the phone-to-desktop direction.
const TO_DESKTOP: u8 = 0x01;
/// AAD suffix for the desktop-to-phone direction.
const TO_PHONE: u8 = 0x02;
/// Keeps the WebSocket and the routers in front of it from timing out an idle link. The worker
/// answers each ping, so a link silent for a whole interval after one is dead.
const PING_EVERY: Duration = Duration::from_secs(20);
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(20);
/// How long opening the WebSocket or posting a body may take.
const NET_TIMEOUT: Duration = Duration::from_secs(10);
/// The addresses are posted again this long after an answer: by then the lookup the answer
/// triggered is back, and a phone whose socket was not open yet has opened it.
const REPOST_AFTER: Duration = Duration::from_secs(3);
/// The most addresses a reply carries.
const MAX_ADDRS: usize = 4;

/// One worker channel: its public id and the key only the phone and this computer hold.
pub struct Channel {
    pub id: String,
    /// Where the desktop's replies go. Its own channel, so a listening phone never takes an
    /// answer the worker is holding for the desktop.
    pub reply_id: String,
    key: [u8; 32],
}

impl Channel {
    pub fn new(token: &[u8; 16]) -> Self {
        let hk = Hkdf::<Sha256>::new(Some(SALT), token);
        let mut id = [0u8; 32];
        let mut reply_id = [0u8; 32];
        let mut key = [0u8; 32];
        // 32 bytes is far below HKDF-SHA256's output limit.
        let _ = hk.expand(b"channel", &mut id);
        let _ = hk.expand(b"reply", &mut reply_id);
        let _ = hk.expand(b"key", &mut key);
        let hex = |id: [u8; 32]| id.iter().map(|b| format!("{b:02x}")).collect();
        Self {
            id: hex(id),
            reply_id: hex(reply_id),
            key,
        }
    }

    fn aad(&self) -> Vec<u8> {
        let mut aad = self.id.as_bytes().to_vec();
        aad.push(TO_DESKTOP);
        aad
    }

    fn reply_aad(&self) -> Vec<u8> {
        let mut aad = self.reply_id.as_bytes().to_vec();
        aad.push(TO_PHONE);
        aad
    }

    /// The answer in a body the phone posted, if it is ours, intact and fresh.
    pub fn open(&self, body: &str, now_ms: u64) -> Option<AnswerPayload> {
        AnswerPayload::unpack_bytes(&self.open_bytes(body, &self.aad(), now_ms)?).ok()
    }

    /// What the phone reads from a reply: the desktop never opens one, the tests do.
    pub fn open_addrs(&self, body: &str, now_ms: u64) -> Option<Vec<SocketAddrV4>> {
        let plain = self.open_bytes(body, &self.reply_aad(), now_ms)?;
        let (count, rest) = plain.split_first()?;
        if rest.len() != usize::from(*count) * 6 {
            return None;
        }
        Some(
            rest.as_chunks::<6>()
                .0
                .iter()
                .map(|&[a, b, c, d, hi, lo]| {
                    SocketAddrV4::new([a, b, c, d].into(), u16::from_be_bytes([hi, lo]))
                })
                .collect(),
        )
    }

    fn open_bytes(&self, body: &str, aad: &[u8], now_ms: u64) -> Option<Vec<u8>> {
        if body.len() > MAX_BODY {
            return None;
        }
        let sealed = URL_SAFE_NO_PAD.decode(body.trim()).ok()?;
        if sealed.len() <= NONCE_LEN {
            return None;
        }
        let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
        let cipher = Aes256Gcm::new_from_slice(&self.key).ok()?;
        let plain = cipher
            .decrypt(
                &Nonce::try_from(nonce).ok()?,
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .ok()?;
        if plain.len() < 8 {
            return None;
        }
        let (ts, body) = plain.split_at(8);
        let ts = u64::from_be_bytes(ts.try_into().ok()?);
        if ts.abs_diff(now_ms) > MAX_AGE_MS {
            return None;
        }
        Some(body.to_vec())
    }

    /// What the phone sends: the desktop never seals, the tests do, as the phone would.
    pub fn seal(
        &self,
        answer: &AnswerPayload,
        ts_ms: u64,
        nonce: [u8; NONCE_LEN],
    ) -> Option<String> {
        self.seal_bytes(&answer.pack_bytes().ok()?, &self.aad(), ts_ms, nonce)
    }

    /// The desktop's public addresses for the phone: a count, then each IPv4 and port.
    pub fn seal_addrs(
        &self,
        addrs: &[SocketAddrV4],
        ts_ms: u64,
        nonce: [u8; NONCE_LEN],
    ) -> Option<String> {
        let addrs = &addrs[..addrs.len().min(MAX_ADDRS)];
        let mut body = vec![u8::try_from(addrs.len()).ok()?];
        for a in addrs {
            body.extend_from_slice(&a.ip().octets());
            body.extend_from_slice(&a.port().to_be_bytes());
        }
        self.seal_bytes(&body, &self.reply_aad(), ts_ms, nonce)
    }

    fn seal_bytes(
        &self,
        body: &[u8],
        aad: &[u8],
        ts_ms: u64,
        nonce: [u8; NONCE_LEN],
    ) -> Option<String> {
        let mut plain = ts_ms.to_be_bytes().to_vec();
        plain.extend_from_slice(body);
        let cipher = Aes256Gcm::new_from_slice(&self.key).ok()?;
        let ct = cipher
            .encrypt(
                &Nonce::try_from(&nonce[..]).ok()?,
                Payload { msg: &plain, aad },
            )
            .ok()?;
        let mut sealed = nonce.to_vec();
        sealed.extend_from_slice(&ct);
        Some(URL_SAFE_NO_PAD.encode(sealed))
    }
}

/// Milliseconds since the Unix epoch, the clock sealed answers are stamped with.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// An explicit TLS setup, so it never depends on which rustls crypto backend other crates in the
/// build happen to enable.
fn tls_config() -> Result<Arc<rustls::ClientConfig>, rustls::Error> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Ok(Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth(),
    ))
}

async fn connect(
    url: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio_tungstenite::tungstenite::Error,
> {
    let tls = tls_config().map_err(|e| tokio_tungstenite::tungstenite::Error::Tls(e.into()))?;
    let connector = tokio_tungstenite::Connector::Rustls(tls);
    let (ws, _) =
        tokio_tungstenite::connect_async_tls_with_config(url, None, false, Some(connector)).await?;
    Ok(ws)
}

/// The WebSocket address of a channel on the worker at `base` (`https` becomes `wss`).
pub fn ws_url(base: &str, channel: &str) -> Option<String> {
    let base = base.trim_end_matches('/');
    let rest = base
        .strip_prefix("https://")
        .map(|r| ("wss://", r))
        .or_else(|| base.strip_prefix("http://").map(|r| ("ws://", r)))?;
    Some(format!("{}{}/m/{channel}", rest.0, rest.1))
}

/// Posts `body` to `channel` on the worker at `base`.
async fn post(base: &str, channel: &str, body: &str) -> std::io::Result<()> {
    let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidInput, m.to_string());
    let (tls, rest) = match (base.strip_prefix("https://"), base.strip_prefix("http://")) {
        (Some(r), _) => (true, r),
        (_, Some(r)) => (false, r),
        _ => return Err(bad("worker url is not http(s)")),
    };
    let (authority, prefix) = rest.split_once('/').unwrap_or((rest, ""));
    let prefix = prefix.trim_end_matches('/');
    let path = if prefix.is_empty() {
        format!("/m/{channel}")
    } else {
        format!("/{prefix}/m/{channel}")
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().map_err(|_| bad("worker url port"))?),
        None => (authority, if tls { 443 } else { 80 }),
    };
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let tcp = TcpStream::connect((host, port)).await?;
    if !tls {
        return send_request(tcp, &request).await;
    }
    let config = tls_config().map_err(std::io::Error::other)?;
    let name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|_| bad("worker url host"))?;
    let stream = tokio_rustls::TlsConnector::from(config)
        .connect(name, tcp)
        .await?;
    send_request(stream, &request).await
}

/// Writes the request and reads the status line; only 202 is a delivery.
async fn send_request(
    mut s: impl AsyncRead + AsyncWrite + Unpin,
    request: &str,
) -> std::io::Result<()> {
    s.write_all(request.as_bytes()).await?;
    s.flush().await?;
    // "HTTP/1.1 202"
    let mut head = [0u8; 12];
    s.read_exact(&mut head).await?;
    if head[9..] == *b"202" {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "worker answered {}",
            String::from_utf8_lossy(&head)
        )))
    }
}

/// Tells the phone that just answered where this computer is now, twice (see [`REPOST_AFTER`]).
async fn reply_addrs(
    base: String,
    channel: Arc<Channel>,
    addrs: watch::Receiver<Vec<SocketAddrV4>>,
) {
    for wait in [Duration::ZERO, REPOST_AFTER] {
        tokio::time::sleep(wait).await;
        let now = addrs.borrow().clone();
        if now.is_empty() {
            continue;
        }
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&uuid::Uuid::new_v4().as_bytes()[..NONCE_LEN]);
        let Some(body) = channel.seal_addrs(&now, now_ms(), nonce) else {
            continue;
        };
        match tokio::time::timeout(NET_TIMEOUT, post(&base, &channel.reply_id, &body)).await {
            Ok(Ok(())) => tracing::debug!("remote: current address sent to the phone"),
            Ok(Err(e)) => tracing::info!("remote: current address not sent to the phone: {e}"),
            Err(_) => tracing::info!("remote: current address not sent to the phone: timeout"),
        }
    }
}

/// Hears `channel` on the worker until `tx` closes, passing on answers `accept` lets through.
/// With `addrs`, each of those is answered with this computer's current public addresses.
/// The worker is a convenience: when it is unreachable this keeps retrying quietly while the
/// pasted answer and the direct dial-back keep working.
pub async fn listen(
    base: String,
    channel: Channel,
    tx: mpsc::Sender<AnswerPayload>,
    accept: impl Fn(&AnswerPayload) -> bool,
    addrs: Option<watch::Receiver<Vec<SocketAddrV4>>>,
) {
    let channel = Arc::new(channel);
    let Some(url) = ws_url(&base, &channel.id) else {
        tracing::warn!("remote: worker url {base:?} is not http(s); not using it");
        return;
    };
    let mut retry = RETRY_MIN;
    while !tx.is_closed() {
        match tokio::time::timeout(NET_TIMEOUT, connect(&url)).await {
            Ok(Ok(ws)) => {
                tracing::debug!("remote: listening on the worker");
                retry = RETRY_MIN;
                let (mut sink, mut stream) = ws.split();
                let mut ping =
                    tokio::time::interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY);
                // False from a ping until anything is heard.
                let mut heard = true;
                loop {
                    tokio::select! {
                        _ = ping.tick() => {
                            if !std::mem::take(&mut heard) {
                                // The computer slept or changed network: the socket looks open
                                // but answers posted to it are lost.
                                tracing::info!("remote: worker link went silent; opening it again");
                                break;
                            }
                            if sink.send(Message::text("ping")).await.is_err() {
                                break;
                            }
                        }
                        m = stream.next() => { heard = true; match m {
                            Some(Ok(Message::Text(body))) => {
                                match channel.open(body.as_str(), now_ms()) {
                                    Some(a) if accept(&a) => {
                                        if let Some(addrs) = &addrs {
                                            tokio::spawn(reply_addrs(base.clone(), channel.clone(), addrs.clone()));
                                        }
                                        if tx.send(a).await.is_err() {
                                            return;
                                        }
                                    }
                                    Some(_) => tracing::debug!("remote: worker answer from another phone ignored"),
                                    None => {
                                        if body.as_str() != "pong" {
                                            tracing::debug!("remote: worker message dropped");
                                        }
                                    }
                                }
                            }
                            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                            Some(Ok(_)) => {}
                        } },
                        _ = tx.closed() => return,
                    }
                }
            }
            Ok(Err(e)) => tracing::info!("remote: worker not reachable: {e}"),
            Err(_) => tracing::info!("remote: worker not reachable: timeout"),
        }
        tokio::select! {
            _ = tokio::time::sleep(retry) => {}
            _ = tx.closed() => return,
        }
        retry = (retry * 2).min(RETRY_MAX);
    }
}

/// Spawns [`listen`] for a first pairing on the offer's token; aborted when dropped.
pub(crate) fn spawn_pairing(
    base: String,
    token: [u8; 16],
    tx: mpsc::Sender<AnswerPayload>,
) -> Guard {
    Guard(vec![tokio::spawn(listen(
        base,
        Channel::new(&token),
        tx,
        |_| true,
        None,
    ))])
}

/// Hears the current and previous reconnect tokens, following rotations, and passes on answers
/// from the approved phone only (its pinned DTLS fingerprint).
pub(crate) fn spawn_reconnect(
    base: String,
    mut tokens: watch::Receiver<ReconnectTokens>,
    fingerprint: [u8; 32],
    tx: mpsc::Sender<AnswerPayload>,
    addrs: watch::Receiver<Vec<SocketAddrV4>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let current = *tokens.borrow_and_update();
            let listeners: Vec<JoinHandle<()>> = std::iter::once(current.current)
                .chain(current.previous)
                .map(|token| {
                    tokio::spawn(listen(
                        base.clone(),
                        Channel::new(&token),
                        tx.clone(),
                        move |a| a.fingerprint == fingerprint,
                        Some(addrs.clone()),
                    ))
                })
                .collect();
            let _guard = Guard(listeners);
            tokio::select! {
                r = tokens.changed() => if r.is_err() { return },
                _ = tx.closed() => return,
            }
        }
    })
}

/// Aborts its listeners when dropped.
pub(crate) struct Guard(Vec<JoinHandle<()>>);

impl Drop for Guard {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::payload::fixtures::sample_answer;

    const NOW: u64 = 1_800_000_000_000;

    #[test]
    fn opens_what_the_phone_sealed() {
        let ch = Channel::new(&[7; 16]);
        assert_eq!(ch.id.len(), 64);
        let body = ch.seal(&sample_answer(), NOW, [1; 12]).unwrap();
        assert!(body.len() <= MAX_BODY);
        assert_eq!(ch.open(&body, NOW + 1000), Some(sample_answer()));
    }

    #[test]
    fn rejects_other_tokens_tampering_and_stale_answers() {
        let ch = Channel::new(&[7; 16]);
        let body = ch.seal(&sample_answer(), NOW, [1; 12]).unwrap();
        assert_eq!(Channel::new(&[8; 16]).open(&body, NOW), None);
        let mut bytes = URL_SAFE_NO_PAD.decode(&body).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        assert_eq!(ch.open(&URL_SAFE_NO_PAD.encode(bytes), NOW), None);
        assert_eq!(ch.open(&body, NOW + MAX_AGE_MS + 1), None);
        assert_eq!(ch.open(&body, NOW - MAX_AGE_MS - 1), None);
        assert_eq!(ch.open("not base64!", NOW), None);
        assert_eq!(ch.open("", NOW), None);
        assert_eq!(ch.open(&"A".repeat(MAX_BODY + 1), NOW), None);
    }

    /// The page derives and seals with WebCrypto; its test pins the same vector
    /// (`site/src/web/worker.test.mjs`), so both sides agree byte for byte.
    #[test]
    fn known_answer_vector() {
        let token: [u8; 16] = core::array::from_fn(|i| i as u8);
        let ch = Channel::new(&token);
        assert_eq!(
            ch.id,
            "f078a3836a24299521c5e4745dfa8ec39490b26a9cbf7841115d449774d48dc0"
        );
        let body = "ERERERERERERERERfjNVj1eYlp9tauh7Y5O5eG2KpxPmfeqOq1M4QX3l82qnFnozOKLJMvaDMcjjvJt02GAX9lgwD8zoIeqxEGEg2BNqgLHADPmRZH3pUuEbQ1BzxvP2bRXeAWX0o-dQMg";
        assert_eq!(
            ch.seal(&sample_answer(), NOW, [0x11; 12]).as_deref(),
            Some(body)
        );
        assert_eq!(ch.open(body, NOW), Some(sample_answer()));
    }

    /// Pinned by the page's test too, like the answer's vector.
    #[test]
    fn known_address_vector() {
        let token: [u8; 16] = core::array::from_fn(|i| i as u8);
        let ch = Channel::new(&token);
        assert_ne!(ch.id, ch.reply_id);
        let addrs = [
            SocketAddrV4::new([203, 0, 113, 7].into(), 56077),
            SocketAddrV4::new([203, 0, 113, 7].into(), 41000),
        ];
        assert_eq!(
            ch.reply_id,
            "c10cddba7cb2da3ad9d37f9179216fec7275eb7ed05dd20c4a3dac00c2e05ca4"
        );
        assert_eq!(
            ch.seal_addrs(&addrs, NOW, [0x22; 12]).as_deref(),
            Some("IiIiIiIiIiIiIiIiMt45qXrrdItJYYgazJx72w42qUSsp4u4YMA2zBTwRuH3kJBUQA")
        );
    }

    /// A phone's answer is passed on and answered, on the reply channel, with the address the
    /// computer has at that moment.
    #[tokio::test]
    async fn an_answer_is_replied_to_with_the_current_address() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let token = [7; 16];
        let ch = Channel::new(&token);
        let (tx, mut rx) = mpsc::channel(1);
        let (_addr_tx, addr_rx) =
            watch::channel(vec![SocketAddrV4::new([203, 0, 113, 7].into(), 56077)]);
        let task = tokio::spawn(listen(
            base,
            Channel::new(&token),
            tx,
            |_| true,
            Some(addr_rx),
        ));
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let body = ch.seal(&sample_answer(), now_ms(), [1; 12]).unwrap();
        ws.send(Message::text(body)).await.unwrap();
        assert_eq!(rx.recv().await, Some(sample_answer()));

        let (mut http, _) = listener.accept().await.unwrap();
        let mut got = vec![0u8; 2048];
        let n = http.read(&mut got).await.unwrap();
        let request = String::from_utf8(got[..n].to_vec()).unwrap();
        http.write_all(b"HTTP/1.1 202 Accepted\r\n\r\n")
            .await
            .unwrap();
        assert!(request.starts_with(&format!("POST /m/{} HTTP/1.1\r\n", ch.reply_id)));
        let sealed = request.split("\r\n\r\n").nth(1).unwrap();
        // Not readable as an answer: the direction is part of what is authenticated.
        assert_eq!(ch.open(sealed, now_ms()), None);
        assert_eq!(
            ch.open_addrs(sealed, now_ms()),
            Some(vec![SocketAddrV4::new([203, 0, 113, 7].into(), 56077)])
        );
        task.abort();
    }

    /// A socket that stops answering pings is replaced, so it cannot swallow reconnects.
    #[tokio::test]
    async fn a_silent_worker_link_is_reopened() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tx, _rx) = mpsc::channel(1);
        let task = tokio::spawn(listen(base, Channel::new(&[7; 16]), tx, |_| true, None));
        let (stream, _) = listener.accept().await.unwrap();
        let _silent = tokio_tungstenite::accept_async(stream).await.unwrap();
        // Only now: a paused clock would run out the connect timeout during the handshake.
        tokio::time::pause();
        tokio::time::timeout(PING_EVERY * 4, listener.accept())
            .await
            .expect("a second connection")
            .unwrap();
        task.abort();
    }

    #[test]
    fn ws_urls() {
        assert_eq!(
            ws_url("https://relay.xadecode.workers.dev/", "ab").as_deref(),
            Some("wss://relay.xadecode.workers.dev/m/ab")
        );
        assert_eq!(
            ws_url("http://127.0.0.1:8787", "ab").as_deref(),
            Some("ws://127.0.0.1:8787/m/ab")
        );
        assert_eq!(ws_url("ftp://x", "ab"), None);
    }
}
