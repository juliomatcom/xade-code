//! Xade Code Remote Relay building blocks: compact pairing payloads, SDP synthesis, the JSON wire
//! protocol, the 16 KiB chunker and the relay worker client. Names no runtime or store.

pub mod chunk;
pub mod host;
pub mod net;
pub mod payload;
pub mod portmap;
pub mod proto;
pub mod sdp;
pub mod stun;
pub mod worker;

pub use chunk::{Chunker, Reassembler, MAX_CHUNK_PAYLOAD, MAX_FRAME_SIZE};
pub use host::{
    AnswerSender, HostEvent, LinkMetrics, LinkStage, NetInfo, NetOptions, PendingHost, RemoteHost,
    SavedPairing, PAIR_TTL, SAVED_PAIRING_VERSION,
};
pub use net::{local_lan_ipv4s, primary_lan_ipv4};
pub use payload::{AnswerPayload, OfferPayload, QR_BASE_URL};
pub use proto::*;
pub use sdp::{answer_to_sdp, offer_to_sdp, parse_sdp_fingerprint};
pub use stun::{discover_srflx, DEFAULT_STUN_SERVER};

use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    #[error("invalid payload: {0}")]
    Payload(&'static str),
    #[error("invalid sdp: {0}")]
    Sdp(&'static str),
    #[error("invalid chunk: {0}")]
    Chunk(&'static str),
    #[error("pairing window expired")]
    Expired,
    #[error("no private LAN IPv4 address found (offline?)")]
    NoLan,
    #[error("webrtc: {0}")]
    Rtc(String),
    #[error("client not approved yet")]
    NotApproved,
    #[error("connection closed")]
    Closed,
    #[error("UDP port {0} is already in use; pick another in settings.json (remote.udp_port)")]
    PortInUse(u16),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// 4-digit short authentication code both peers derive from the two DTLS fingerprints.
pub fn sas_code(offer_fp: &[u8; 32], answer_fp: &[u8; 32]) -> u16 {
    let mut h = Sha256::new();
    h.update(offer_fp);
    h.update(answer_fp);
    let d = h.finalize();
    let n = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
    (n % 10_000) as u16
}

pub fn format_sas_code(code: u16) -> String {
    format!("{code:04}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sas_is_deterministic_ordered_and_four_digits() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        assert_eq!(sas_code(&a, &b), sas_code(&a, &b));
        assert!(sas_code(&a, &b) < 10_000);
        assert_ne!(sas_code(&a, &b), sas_code(&b, &a));
        assert_eq!(format_sas_code(482), "0482");
        assert_eq!(format_sas_code(0), "0000");
    }

    #[test]
    fn sas_matches_manual_hash() {
        let a = [0u8; 32];
        let b = [0xffu8; 32];
        let mut h = Sha256::new();
        h.update(a);
        h.update(b);
        let d = h.finalize();
        let want = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % 10_000;
        assert_eq!(u32::from(sas_code(&a, &b)), want);
    }
}
