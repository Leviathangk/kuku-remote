//! End-to-End Encrypted KRP Tunnel (`X25519` + `HKDF-SHA256` + `ChaCha20-Poly1305`).
//!
//! Ensures relay servers (both Official Managed Edge Nodes and Customer Self-Hosted Nodes) act as
//! strictly zero-knowledge blind packet forwarders:
//! 1. **Zero Screen / Input / Clipboard Exposure**: Every KRP RPC (`Hello`, `Welcome`, clipboard,
//!    file chunks) and every binary video/input packet is sealed end-to-end with `ChaCha20-Poly1305`.
//! 2. **Strict Monotonic Replay & Drop Protection**: Directional 64-bit sequence numbers prevent a
//!    compromised relay from replaying, reordering, injecting, or silently dropping frames.
//! 3. **Anti-Rogue-Relay MITM Channel Binding**: `Hello` never transmits plaintext `security_pin`
//!    over a relay; instead it sends `HMAC-SHA256(transcript_id, secret)`. Because an active X25519
//!    MITM relay produces two distinct `transcript_id` values on its two legs and does not know the
//!    user's security code/token, any MITM attempt deterministically fails authentication!

use kuku_proto::{hex_encode, hmac_sha256_hex};
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{self, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::SystemRandom;

pub const E2EE_HANDSHAKE_MAGIC: u8 = 0x7E;
pub const E2EE_HANDSHAKE_CLIENT_INIT: u8 = 0x01;
pub const E2EE_HANDSHAKE_HOST_ACCEPT: u8 = 0x02;
pub const E2EE_MEDIA_CLIENT_BIND: u8 = 0x11;
pub const E2EE_MEDIA_HOST_BIND: u8 = 0x12;
pub const E2EE_HANDSHAKE_LEN: usize = 34;

pub const E2EE_SEALED_FRAME_MAGIC: u8 = 0x7F;
/// Direct-only selective prefix AEAD frame (`14B` header + `<= 256B` encrypted prefix + `16B` Poly1305 tag + raw tail).
/// Strictly forbidden on all Relay and proxy-tunneled links (`Close 4403`).
pub const KRP_WEAK_FRAME_MAGIC: u8 = 0x7D;
/// Direct-only unencrypted bulk-media frame (`10B` header + raw payload, `0B` tag).
/// Strictly forbidden on all Relay and proxy-tunneled links (`Close 4403`).
pub const KRP_CLEAR_FRAME_MAGIC: u8 = 0x7C;
pub const E2EE_INNER_TEXT: u8 = 0x01;
pub const E2EE_INNER_BINARY: u8 = 0x02;
const E2EE_HEADER_LEN: usize = 10;
const WEAK_E2EE_HEADER_LEN: usize = 14;
pub const WEAK_WS_PREFIX_MAX: usize = 256;
const E2EE_TAG_LEN: usize = 16;
/// Stack buffer capacity (`14 + 256 + 16 = 286` bytes) for zero-copy split `0x7D` / `0x7C` framing.
pub const WEAK_SPLIT_HEAD_BUF_LEN: usize =
    WEAK_E2EE_HEADER_LEN + WEAK_WS_PREFIX_MAX + E2EE_TAG_LEN;

/// Stateless `O(1)` relay edge wire check: returns `true` iff `frame` begins with an allowed
/// Relay E2EE magic byte (`0x7E` X25519/media-bind handshake or `0x7F` full `ChaCha20-Poly1305`).
/// Immediately rejects `0x7D` (`Weak`), `0x7C` (`None`), and plaintext JSON/binary frames.
#[inline]
pub fn is_relay_allowed_krp_ws_frame(frame: &[u8]) -> bool {
    matches!(
        frame.first().copied(),
        Some(E2EE_HANDSHAKE_MAGIC | E2EE_SEALED_FRAME_MAGIC)
    )
}

/// Returns `true` strictly for high-throughput server->client media binary frames (`OP_VIDEO_FRAME`,
/// `OP_CURSOR_SHAPE`, `OP_AUDIO_FRAME`) eligible for `Weak` (`0x7D`) or `None` (`0x7C`) direct offload.
/// Input (`OP_INPUT_*`), microphone uplink (`OP_AUDIO_UPLINK_FRAME`, `docs/29` §2.5), PTY terminal
/// (`OP_TERM_*`), and TCP port mapping (`OP_TUNNEL_*`) return `false` and ALWAYS remain inside
/// `0x7F` Full AEAD.
#[inline]
pub fn is_direct_bulk_media_binary(payload: &[u8]) -> bool {
    matches!(
        payload.first().copied(),
        Some(
            kuku_proto::OP_VIDEO_FRAME
                | kuku_proto::OP_CURSOR_SHAPE_SYNC
                | kuku_proto::OP_AUDIO_FRAME
        )
    )
}

struct HkdfLen32;
impl KeyType for HkdfLen32 {
    fn len(&self) -> usize {
        32
    }
}

/// Unidirectional `ChaCha20-Poly1305` stream cipher with monotonic 64-bit sequence numbers.
/// Owned exclusively by a single reader or writer task (zero mutex lock overhead on the hot path).
pub struct KrpE2eeHalfCipher {
    key: LessSafeKey,
    seq: u64,
    mode: kuku_proto::DirectCipherMode,
    relay_locked: bool,
}

impl KrpE2eeHalfCipher {
    fn from_raw_key(raw: &[u8; 32]) -> Result<Self, String> {
        let unbound = UnboundKey::new(&CHACHA20_POLY1305, raw)
            .map_err(|_| "failed to initialize ChaCha20-Poly1305 key".to_owned())?;
        Ok(Self {
            key: LessSafeKey::new(unbound),
            seq: 0,
            mode: kuku_proto::DirectCipherMode::Full,
            relay_locked: false,
        })
    }

    /// Irreversibly locks this cipher half to [`kuku_proto::DirectCipherMode::Full`] (`0x7F` only).
    /// Must be called on all Relay and proxy-tunneled sockets before any handshake or data I/O.
    pub fn lock_relay_full_only(&mut self) {
        self.relay_locked = true;
        self.mode = kuku_proto::DirectCipherMode::Full;
    }

    #[inline]
    pub fn is_relay_locked(&self) -> bool {
        self.relay_locked
    }

    #[inline]
    pub fn direct_cipher_mode(&self) -> kuku_proto::DirectCipherMode {
        if self.relay_locked {
            kuku_proto::DirectCipherMode::Full
        } else {
            self.mode
        }
    }

    /// Activates the post-`Welcome` negotiated direct cipher tier on verified physical Direct sockets.
    /// Fails if `self.relay_locked` is set and `mode != DirectCipherMode::Full`.
    pub fn set_direct_cipher_mode(
        &mut self,
        mode: kuku_proto::DirectCipherMode,
    ) -> Result<(), String> {
        if self.relay_locked && mode != kuku_proto::DirectCipherMode::Full {
            return Err(
                "SECURITY_VIOLATION: relay cipher is locked to Full E2EE and cannot downgrade"
                    .to_owned(),
            );
        }
        self.mode = mode;
        Ok(())
    }

    #[cfg(test)]
    fn set_seq_for_test(&mut self, seq: u64) {
        self.seq = seq;
    }

    /// Seals `plaintext` into a reusable `out` buffer (zero per-frame heap allocation on hot video loops):
    /// `[0x7F, seq_le(8B), inner_opcode(1B), ciphertext..., tag(16B)]`.
    pub fn seal_into(
        &mut self,
        inner_opcode: u8,
        plaintext: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        let next_seq = self
            .seq
            .checked_add(1)
            .ok_or_else(|| "E2EE sequence counter exhausted".to_owned())?;
        let seq = self.seq;
        self.seq = next_seq;

        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());

        let mut aad = [0u8; E2EE_HEADER_LEN];
        aad[0] = E2EE_SEALED_FRAME_MAGIC;
        aad[1..9].copy_from_slice(&seq.to_le_bytes());
        aad[9] = inner_opcode;

        out.clear();
        out.reserve(E2EE_HEADER_LEN + plaintext.len() + E2EE_TAG_LEN);
        out.extend_from_slice(&aad);
        out.extend_from_slice(plaintext);

        let tag = self
            .key
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(&aad),
                &mut out[E2EE_HEADER_LEN..],
            )
            .map_err(|_| "E2EE ChaCha20-Poly1305 seal failed".to_owned())?;
        out.extend_from_slice(tag.as_ref());
        Ok(())
    }

    /// Seals `plaintext` in a single allocation: `[0x7F, seq_le(8B), inner_opcode(1B), ciphertext..., tag(16B)]`.
    pub fn seal(&mut self, inner_opcode: u8, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(E2EE_HEADER_LEN + plaintext.len() + E2EE_TAG_LEN);
        self.seal_into(inner_opcode, plaintext, &mut out)?;
        Ok(out)
    }

    /// Encodes a bulk media or file-chunk frame into `[head, tail]` slices according to the active
    /// [`kuku_proto::DirectCipherMode`]:
    /// - `Full` (or `relay_locked`): seals the entire payload into `full_scratch` (`0x7F`) and returns `(&full_scratch, &[])`.
    /// - `Weak`: seals ONLY the first `<= 256` bytes on the stack `head_buf` (`0x7D` + `14B` AAD + `16B` tag)
    ///   and returns `(&head_buf[..], &plaintext[prefix_len..])` with **zero heap allocation and zero tail copy**.
    /// - `None`: writes the `10B` `0x7C` header into `head_buf` and returns `(&head_buf[..10], plaintext)`
    ///   with **zero encryption, zero tag, and zero copy**.
    pub fn seal_bulk_split<'a>(
        &mut self,
        inner_opcode: u8,
        plaintext: &'a [u8],
        head_buf: &'a mut [u8; WEAK_SPLIT_HEAD_BUF_LEN],
        full_scratch: &'a mut Vec<u8>,
    ) -> Result<(&'a [u8], &'a [u8]), String> {
        match self.direct_cipher_mode() {
            kuku_proto::DirectCipherMode::Full => {
                self.seal_into(inner_opcode, plaintext, full_scratch)?;
                Ok((full_scratch.as_slice(), &[]))
            }
            kuku_proto::DirectCipherMode::Weak => {
                // Small bulk payloads (<= 256B) already encrypt 100% of bytes under 0x7D; emitting
                // 0x7F avoids the extra 4B total_len header with identical cryptographic cost.
                if plaintext.len() <= WEAK_WS_PREFIX_MAX {
                    self.seal_into(inner_opcode, plaintext, full_scratch)?;
                    return Ok((full_scratch.as_slice(), &[]));
                }
                let total_len_u32 = u32::try_from(plaintext.len())
                    .map_err(|_| "KRP Weak frame exceeds u32 max length".to_owned())?;
                let next_seq = self
                    .seq
                    .checked_add(1)
                    .ok_or_else(|| "E2EE sequence counter exhausted".to_owned())?;
                let seq = self.seq;
                self.seq = next_seq;

                let prefix_len = plaintext.len().min(WEAK_WS_PREFIX_MAX);
                let mut nonce_bytes = [0u8; 12];
                nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());

                head_buf[0] = KRP_WEAK_FRAME_MAGIC;
                head_buf[1..9].copy_from_slice(&seq.to_le_bytes());
                head_buf[9] = inner_opcode;
                head_buf[10..14].copy_from_slice(&total_len_u32.to_le_bytes());
                let aad: [u8; WEAK_E2EE_HEADER_LEN] =
                    head_buf[..WEAK_E2EE_HEADER_LEN].try_into().unwrap();

                let ct_end = WEAK_E2EE_HEADER_LEN + prefix_len;
                head_buf[WEAK_E2EE_HEADER_LEN..ct_end].copy_from_slice(&plaintext[..prefix_len]);
                let tag = self
                    .key
                    .seal_in_place_separate_tag(
                        Nonce::assume_unique_for_key(nonce_bytes),
                        Aad::from(&aad),
                        &mut head_buf[WEAK_E2EE_HEADER_LEN..ct_end],
                    )
                    .map_err(|_| "KRP Weak prefix ChaCha20-Poly1305 seal failed".to_owned())?;
                let head_end = ct_end + E2EE_TAG_LEN;
                head_buf[ct_end..head_end].copy_from_slice(tag.as_ref());
                Ok((&head_buf[..head_end], &plaintext[prefix_len..]))
            }
            kuku_proto::DirectCipherMode::None => {
                let next_seq = self
                    .seq
                    .checked_add(1)
                    .ok_or_else(|| "E2EE sequence counter exhausted".to_owned())?;
                let seq = self.seq;
                self.seq = next_seq;

                head_buf[0] = KRP_CLEAR_FRAME_MAGIC;
                head_buf[1..9].copy_from_slice(&seq.to_le_bytes());
                head_buf[9] = inner_opcode;
                Ok((&head_buf[..E2EE_HEADER_LEN], plaintext))
            }
        }
    }

    /// Convenience bulk sealer returning a single contiguous `Vec<u8>` (used by client C2H masked
    /// bulk file-chunk uploads and unit tests).
    pub fn seal_bulk(&mut self, inner_opcode: u8, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        if self.direct_cipher_mode() == kuku_proto::DirectCipherMode::Full {
            return self.seal(inner_opcode, plaintext);
        }
        let mut head_buf = [0u8; WEAK_SPLIT_HEAD_BUF_LEN];
        let mut scratch = Vec::new();
        let (head, tail) =
            self.seal_bulk_split(inner_opcode, plaintext, &mut head_buf, &mut scratch)?;
        let mut out = Vec::with_capacity(head.len() + tail.len());
        out.extend_from_slice(head);
        out.extend_from_slice(tail);
        Ok(out)
    }

    /// Zero-copy in-place opener strictly requiring full AEAD (`0x7F` magic).
    /// Rejects `0x7D` (`Weak`), `0x7C` (`None`), and malformed frames with zero heap allocations
    /// and without mutating `frame` or advancing `self.seq`.
    pub fn open_full_in_place<'a>(
        &mut self,
        frame: &'a mut [u8],
    ) -> Result<(u8, &'a [u8]), String> {
        let Some(&magic) = frame.first() else {
            return Err("empty KRP frame".into());
        };
        if magic != E2EE_SEALED_FRAME_MAGIC {
            return Err("SECURITY_VIOLATION: expected 0x7F full AEAD frame".into());
        }
        let (inner_opcode, plain, is_full_aead) = self.open_in_place_with_auth_tier(frame)?;
        if !is_full_aead {
            return Err("SECURITY_VIOLATION: expected 0x7F full AEAD frame".into());
        }
        Ok((inner_opcode, plain))
    }

    /// Zero-copy in-place frame opener: verifies sequence monotonicity, inner opcode allowlist,
    /// and allowed direct cipher tier, decrypting `frame` in place and returning
    /// `(inner_opcode, plaintext_slice, is_full_aead)`.
    ///
    /// Security & Zero-Copy behavior:
    /// - `0x7F` (`Full`): AEAD opens payload in place (0 allocs).
    /// - `0x7D` (`Weak`): validates `total_len`, `inner_opcode` in `{TEXT, BINARY}`, AEAD-verifies
    ///   & decrypts the `<= 256B` prefix in place, and shifts that small prefix forward by `16B`
    ///   (rather than allocating or memmoving multi-hundred-KB tails).
    /// - `0x7C` (`None`): validates `inner_opcode` and sequence, returning raw tail slice directly.
    pub fn open_in_place_with_auth_tier<'a>(
        &mut self,
        frame: &'a mut [u8],
    ) -> Result<(u8, &'a [u8], bool), String> {
        let Some(&magic) = frame.first() else {
            return Err("empty KRP frame".into());
        };
        match magic {
            E2EE_SEALED_FRAME_MAGIC => {
                if frame.len() < E2EE_HEADER_LEN + E2EE_TAG_LEN {
                    return Err("malformed E2EE frame envelope".into());
                }
                let mut seq_bytes = [0u8; 8];
                seq_bytes.copy_from_slice(&frame[1..9]);
                let wire_seq = u64::from_le_bytes(seq_bytes);
                if wire_seq != self.seq {
                    return Err(format!(
                        "E2EE sequence mismatch (expected {}, got {wire_seq})",
                        self.seq
                    ));
                }
                let next_seq = self
                    .seq
                    .checked_add(1)
                    .ok_or_else(|| "E2EE sequence counter exhausted".to_owned())?;

                let inner_opcode = frame[9];
                let mut aad = [0u8; E2EE_HEADER_LEN];
                aad.copy_from_slice(&frame[..E2EE_HEADER_LEN]);

                let mut nonce_bytes = [0u8; 12];
                nonce_bytes[4..12].copy_from_slice(&wire_seq.to_le_bytes());

                let plain_len = self
                    .key
                    .open_in_place(
                        Nonce::assume_unique_for_key(nonce_bytes),
                        Aad::from(&aad),
                        &mut frame[E2EE_HEADER_LEN..],
                    )
                    .map_err(|_| {
                        "E2EE authentication tag mismatch (tampered relay packet)".to_owned()
                    })?
                    .len();
                self.seq = next_seq;
                Ok((
                    inner_opcode,
                    &frame[E2EE_HEADER_LEN..E2EE_HEADER_LEN + plain_len],
                    true,
                ))
            }
            KRP_WEAK_FRAME_MAGIC => {
                if self.relay_locked || self.mode != kuku_proto::DirectCipherMode::Weak {
                    return Err(
                        "SECURITY_VIOLATION: KRP Weak frame (0x7D) rejected on Full/Relay or mismatched session"
                            .into(),
                    );
                }
                if frame.len() < WEAK_E2EE_HEADER_LEN + E2EE_TAG_LEN {
                    return Err("malformed KRP Weak (0x7D) frame envelope".into());
                }
                let mut seq_bytes = [0u8; 8];
                seq_bytes.copy_from_slice(&frame[1..9]);
                let wire_seq = u64::from_le_bytes(seq_bytes);
                if wire_seq != self.seq {
                    return Err(format!(
                        "KRP Weak sequence mismatch (expected {}, got {wire_seq})",
                        self.seq
                    ));
                }
                let next_seq = self
                    .seq
                    .checked_add(1)
                    .ok_or_else(|| "E2EE sequence counter exhausted".to_owned())?;
                let inner_opcode = frame[9];
                if inner_opcode != E2EE_INNER_TEXT && inner_opcode != E2EE_INNER_BINARY {
                    return Err("SECURITY_VIOLATION: unknown inner opcode in KRP Weak (0x7D) frame".into());
                }
                let total_len =
                    u32::from_le_bytes([frame[10], frame[11], frame[12], frame[13]]) as usize;
                let expected_wire_len = WEAK_E2EE_HEADER_LEN
                    .checked_add(total_len)
                    .and_then(|v| v.checked_add(E2EE_TAG_LEN))
                    .ok_or_else(|| "KRP Weak frame length overflow".to_owned())?;
                if frame.len() != expected_wire_len {
                    return Err("KRP Weak frame length mismatch against authenticated header".into());
                }
                let prefix_len = total_len.min(WEAK_WS_PREFIX_MAX);
                let aad: [u8; WEAK_E2EE_HEADER_LEN] =
                    frame[..WEAK_E2EE_HEADER_LEN].try_into().unwrap();
                let mut nonce_bytes = [0u8; 12];
                nonce_bytes[4..12].copy_from_slice(&wire_seq.to_le_bytes());

                let sealed_prefix_end = WEAK_E2EE_HEADER_LEN + prefix_len + E2EE_TAG_LEN;
                let opened_len = self
                    .key
                    .open_in_place(
                        Nonce::assume_unique_for_key(nonce_bytes),
                        Aad::from(&aad),
                        &mut frame[WEAK_E2EE_HEADER_LEN..sealed_prefix_end],
                    )
                    .map_err(|_| "KRP Weak prefix Poly1305 authentication tag mismatch".to_owned())?
                    .len();
                if opened_len != prefix_len {
                    return Err("KRP Weak prefix length mismatch".into());
                }
                let plain_start = if total_len > prefix_len {
                    frame.copy_within(
                        WEAK_E2EE_HEADER_LEN..WEAK_E2EE_HEADER_LEN + prefix_len,
                        WEAK_E2EE_HEADER_LEN + E2EE_TAG_LEN,
                    );
                    WEAK_E2EE_HEADER_LEN + E2EE_TAG_LEN
                } else {
                    WEAK_E2EE_HEADER_LEN
                };
                if inner_opcode == E2EE_INNER_BINARY
                    && !is_direct_bulk_media_binary(&frame[plain_start..plain_start + total_len])
                {
                    return Err(
                        "SECURITY_VIOLATION: non-media binary opcode forbidden in KRP Weak (0x7D) frame"
                            .into(),
                    );
                }
                self.seq = next_seq;
                Ok((inner_opcode, &frame[plain_start..plain_start + total_len], false))
            }
            KRP_CLEAR_FRAME_MAGIC => {
                if self.relay_locked || self.mode != kuku_proto::DirectCipherMode::None {
                    return Err(
                        "SECURITY_VIOLATION: KRP Clear frame (0x7C) rejected on Full/Weak/Relay session"
                            .into(),
                    );
                }
                if frame.len() < E2EE_HEADER_LEN {
                    return Err("malformed KRP Clear (0x7C) frame envelope".into());
                }
                let mut seq_bytes = [0u8; 8];
                seq_bytes.copy_from_slice(&frame[1..9]);
                let wire_seq = u64::from_le_bytes(seq_bytes);
                if wire_seq != self.seq {
                    return Err(format!(
                        "KRP Clear sequence mismatch (expected {}, got {wire_seq})",
                        self.seq
                    ));
                }
                let next_seq = self
                    .seq
                    .checked_add(1)
                    .ok_or_else(|| "E2EE sequence counter exhausted".to_owned())?;
                let inner_opcode = frame[9];
                if inner_opcode != E2EE_INNER_TEXT && inner_opcode != E2EE_INNER_BINARY {
                    return Err("SECURITY_VIOLATION: unknown inner opcode in KRP Clear (0x7C) frame".into());
                }
                let plain = &frame[E2EE_HEADER_LEN..];
                if inner_opcode == E2EE_INNER_BINARY && !is_direct_bulk_media_binary(plain) {
                    return Err(
                        "SECURITY_VIOLATION: non-media binary opcode forbidden in KRP Clear (0x7C) frame"
                            .into(),
                    );
                }
                self.seq = next_seq;
                Ok((inner_opcode, plain, false))
            }
            _ => Err("malformed E2EE frame envelope".into()),
        }
    }

    /// Verifies sequence monotonicity + allowed direct cipher tier and opens `frame`, returning
    /// `(inner_opcode, plaintext, is_full_aead)` where `is_full_aead == true` iff `frame[0] == 0x7F`.
    ///
    /// Security enforcement:
    /// - `0x7F` (`Full` AEAD) is valid in all modes.
    /// - `0x7D` (`Weak`) is accepted ONLY when `!self.relay_locked && self.mode == DirectCipherMode::Weak`.
    /// - `0x7C` (`None`) is accepted ONLY when `!self.relay_locked && self.mode == DirectCipherMode::None`.
    /// - Binary payloads inside `0x7D`/`0x7C` MUST pass [`is_direct_bulk_media_binary`] (`OP_VIDEO_FRAME`,
    ///   `OP_CURSOR_SHAPE`, `OP_AUDIO_FRAME`), blocking any unauthenticated `OP_INPUT_*`, `OP_TERM_*`,
    ///   or `OP_TUNNEL_*` injection at the wire layer.
    pub fn open_with_auth_tier(&mut self, frame: &[u8]) -> Result<(u8, Vec<u8>, bool), String> {
        let Some(&magic) = frame.first() else {
            return Err("empty KRP frame".into());
        };
        match magic {
            E2EE_SEALED_FRAME_MAGIC => {
                if frame.len() < E2EE_HEADER_LEN + E2EE_TAG_LEN {
                    return Err("malformed E2EE frame envelope".into());
                }
                let mut seq_bytes = [0u8; 8];
                seq_bytes.copy_from_slice(&frame[1..9]);
                let wire_seq = u64::from_le_bytes(seq_bytes);
                if wire_seq != self.seq {
                    return Err(format!(
                        "E2EE sequence mismatch (expected {}, got {wire_seq})",
                        self.seq
                    ));
                }
                let next_seq = self
                    .seq
                    .checked_add(1)
                    .ok_or_else(|| "E2EE sequence counter exhausted".to_owned())?;

                let inner_opcode = frame[9];
                let mut aad = [0u8; E2EE_HEADER_LEN];
                aad.copy_from_slice(&frame[..E2EE_HEADER_LEN]);

                let mut nonce_bytes = [0u8; 12];
                nonce_bytes[4..12].copy_from_slice(&wire_seq.to_le_bytes());

                let mut buf = frame[E2EE_HEADER_LEN..].to_vec();
                let plain_len = self
                    .key
                    .open_in_place(
                        Nonce::assume_unique_for_key(nonce_bytes),
                        Aad::from(&aad),
                        &mut buf,
                    )
                    .map_err(|_| {
                        "E2EE authentication tag mismatch (tampered relay packet)".to_owned()
                    })?
                    .len();
                buf.truncate(plain_len);
                self.seq = next_seq;
                Ok((inner_opcode, buf, true))
            }
            KRP_WEAK_FRAME_MAGIC => {
                if self.relay_locked || self.mode != kuku_proto::DirectCipherMode::Weak {
                    return Err(
                        "SECURITY_VIOLATION: KRP Weak frame (0x7D) rejected on Full/Relay or mismatched session"
                            .into(),
                    );
                }
                if frame.len() < WEAK_E2EE_HEADER_LEN + E2EE_TAG_LEN {
                    return Err("malformed KRP Weak (0x7D) frame envelope".into());
                }
                let mut seq_bytes = [0u8; 8];
                seq_bytes.copy_from_slice(&frame[1..9]);
                let wire_seq = u64::from_le_bytes(seq_bytes);
                if wire_seq != self.seq {
                    return Err(format!(
                        "KRP Weak sequence mismatch (expected {}, got {wire_seq})",
                        self.seq
                    ));
                }
                let next_seq = self
                    .seq
                    .checked_add(1)
                    .ok_or_else(|| "E2EE sequence counter exhausted".to_owned())?;
                let inner_opcode = frame[9];
                if inner_opcode != E2EE_INNER_TEXT && inner_opcode != E2EE_INNER_BINARY {
                    return Err("SECURITY_VIOLATION: unknown inner opcode in KRP Weak (0x7D) frame".into());
                }
                let total_len =
                    u32::from_le_bytes([frame[10], frame[11], frame[12], frame[13]]) as usize;
                let expected_wire_len = WEAK_E2EE_HEADER_LEN
                    .checked_add(total_len)
                    .and_then(|v| v.checked_add(E2EE_TAG_LEN))
                    .ok_or_else(|| "KRP Weak frame length overflow".to_owned())?;
                if frame.len() != expected_wire_len {
                    return Err("KRP Weak frame length mismatch against authenticated header".into());
                }
                let prefix_len = total_len.min(WEAK_WS_PREFIX_MAX);
                let aad: [u8; WEAK_E2EE_HEADER_LEN] =
                    frame[..WEAK_E2EE_HEADER_LEN].try_into().unwrap();
                let mut nonce_bytes = [0u8; 12];
                nonce_bytes[4..12].copy_from_slice(&wire_seq.to_le_bytes());

                let sealed_prefix_end = WEAK_E2EE_HEADER_LEN + prefix_len + E2EE_TAG_LEN;
                let mut prefix_stack = [0u8; WEAK_WS_PREFIX_MAX + E2EE_TAG_LEN];
                let sealed_slice_len = prefix_len + E2EE_TAG_LEN;
                prefix_stack[..sealed_slice_len]
                    .copy_from_slice(&frame[WEAK_E2EE_HEADER_LEN..sealed_prefix_end]);
                let opened_prefix = self
                    .key
                    .open_in_place(
                        Nonce::assume_unique_for_key(nonce_bytes),
                        Aad::from(&aad),
                        &mut prefix_stack[..sealed_slice_len],
                    )
                    .map_err(|_| "KRP Weak prefix Poly1305 authentication tag mismatch".to_owned())?;

                let mut out = Vec::with_capacity(total_len);
                out.extend_from_slice(opened_prefix);
                out.extend_from_slice(&frame[sealed_prefix_end..]);
                if inner_opcode == E2EE_INNER_BINARY && !is_direct_bulk_media_binary(&out) {
                    return Err(
                        "SECURITY_VIOLATION: non-media binary opcode forbidden in KRP Weak (0x7D) frame"
                            .into(),
                    );
                }
                self.seq = next_seq;
                Ok((inner_opcode, out, false))
            }
            KRP_CLEAR_FRAME_MAGIC => {
                if self.relay_locked || self.mode != kuku_proto::DirectCipherMode::None {
                    return Err(
                        "SECURITY_VIOLATION: KRP Clear frame (0x7C) rejected on Full/Weak/Relay session"
                            .into(),
                    );
                }
                if frame.len() < E2EE_HEADER_LEN {
                    return Err("malformed KRP Clear (0x7C) frame envelope".into());
                }
                let mut seq_bytes = [0u8; 8];
                seq_bytes.copy_from_slice(&frame[1..9]);
                let wire_seq = u64::from_le_bytes(seq_bytes);
                if wire_seq != self.seq {
                    return Err(format!(
                        "KRP Clear sequence mismatch (expected {}, got {wire_seq})",
                        self.seq
                    ));
                }
                let next_seq = self
                    .seq
                    .checked_add(1)
                    .ok_or_else(|| "E2EE sequence counter exhausted".to_owned())?;
                let inner_opcode = frame[9];
                if inner_opcode != E2EE_INNER_TEXT && inner_opcode != E2EE_INNER_BINARY {
                    return Err("SECURITY_VIOLATION: unknown inner opcode in KRP Clear (0x7C) frame".into());
                }
                let plain = &frame[E2EE_HEADER_LEN..];
                if inner_opcode == E2EE_INNER_BINARY && !is_direct_bulk_media_binary(plain) {
                    return Err(
                        "SECURITY_VIOLATION: non-media binary opcode forbidden in KRP Clear (0x7C) frame"
                            .into(),
                    );
                }
                self.seq = next_seq;
                Ok((inner_opcode, plain.to_vec(), false))
            }
            _ => Err("malformed E2EE frame envelope".into()),
        }
    }

    /// Verifies sequence monotonicity + AEAD tag and decrypts `(inner_opcode, plaintext)`.
    /// Rejects non-`0x7F` `E2EE_INNER_TEXT` frames unless opened via [`Self::open_with_auth_tier`]
    /// with explicit AST-level bulk file-chunk verification.
    pub fn open(&mut self, frame: &[u8]) -> Result<(u8, Vec<u8>), String> {
        let (inner_opcode, plain, is_full_aead) = self.open_with_auth_tier(frame)?;
        if !is_full_aead && inner_opcode != E2EE_INNER_BINARY {
            return Err(
                "SECURITY_VIOLATION: control text frame requires 0x7F full AEAD".into(),
            );
        }
        Ok((inner_opcode, plain))
    }
}

fn constant_time_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_all_zero_32(buf: &[u8; 32]) -> bool {
    constant_time_eq_32(buf, &[0u8; 32])
}

#[allow(clippy::type_complexity)]
fn derive_directional_keys(
    shared_secret: &[u8],
    client_pub: &[u8; 32],
    host_pub: &[u8; 32],
) -> Result<([u8; 32], [u8; 32], [u8; 32]), String> {
    if constant_time_eq_32(client_pub, host_pub) {
        return Err("E2EE key reflection detected (client_pub == host_pub)".to_owned());
    }
    let mut salt_material = Vec::with_capacity(24 + 64);
    salt_material.extend_from_slice(b"kuku-krp-e2ee-v1-salt:");
    salt_material.extend_from_slice(client_pub);
    salt_material.extend_from_slice(host_pub);
    let prk = Salt::new(HKDF_SHA256, &salt_material).extract(shared_secret);

    let expand_32 = |label: &[u8]| -> Result<[u8; 32], String> {
        let info = [label];
        let okm = prk
            .expand(&info, HkdfLen32)
            .map_err(|_| "HKDF expand failed".to_owned())?;
        let mut out = [0u8; 32];
        okm.fill(&mut out)
            .map_err(|_| "HKDF fill failed".to_owned())?;
        Ok(out)
    };

    let c2h = expand_32(b"kuku-krp-e2ee-v1-c2h")?;
    let h2c = expand_32(b"kuku-krp-e2ee-v1-h2c")?;
    let transcript_id = expand_32(b"kuku-krp-e2ee-v1-transcript")?;
    Ok((c2h, h2c, transcript_id))
}

/// Ephemeral X25519 initiator state held by `KrpRemoteClient` during handshake.
pub struct E2eeClientHandshake {
    priv_key: EphemeralPrivateKey,
    client_pub: [u8; 32],
}

impl E2eeClientHandshake {
    /// Generates an ephemeral X25519 keypair and returns `(Self, 34-byte client_init_frame)`.
    pub fn start() -> Result<(Self, [u8; E2EE_HANDSHAKE_LEN]), String> {
        let rng = SystemRandom::new();
        let priv_key = EphemeralPrivateKey::generate(&X25519, &rng)
            .map_err(|_| "X25519 key generation failed".to_owned())?;
        let pub_key = priv_key
            .compute_public_key()
            .map_err(|_| "X25519 public key computation failed".to_owned())?;
        let mut client_pub = [0u8; 32];
        client_pub.copy_from_slice(pub_key.as_ref());

        let mut frame = [0u8; E2EE_HANDSHAKE_LEN];
        frame[0] = E2EE_HANDSHAKE_MAGIC;
        frame[1] = E2EE_HANDSHAKE_CLIENT_INIT;
        frame[2..34].copy_from_slice(&client_pub);
        Ok((Self { priv_key, client_pub }, frame))
    }

    /// Consumes the host's 34-byte `[0x7E, 0x02, host_pub(32B)]` reply and returns
    /// `(tx_cipher, rx_cipher, transcript_id)`.
    pub fn finish(
        self,
        host_accept_frame: &[u8],
    ) -> Result<(KrpE2eeHalfCipher, KrpE2eeHalfCipher, [u8; 32]), String> {
        if host_accept_frame.len() != E2EE_HANDSHAKE_LEN
            || host_accept_frame[0] != E2EE_HANDSHAKE_MAGIC
            || host_accept_frame[1] != E2EE_HANDSHAKE_HOST_ACCEPT
        {
            return Err("invalid E2EE host handshake response".into());
        }
        let mut host_pub = [0u8; 32];
        host_pub.copy_from_slice(&host_accept_frame[2..34]);
        let client_pub = self.client_pub;
        let peer_pub = UnparsedPublicKey::new(&X25519, &host_pub);
        let derived = agreement::agree_ephemeral(self.priv_key, &peer_pub, |shared| {
            derive_directional_keys(shared, &client_pub, &host_pub)
        })
        .map_err(|_| "X25519 key agreement failed (invalid peer public key)".to_owned())??;

        let (c2h, h2c, transcript_id) = derived;
        let tx_cipher = KrpE2eeHalfCipher::from_raw_key(&c2h)?;
        let rx_cipher = KrpE2eeHalfCipher::from_raw_key(&h2c)?;
        Ok((tx_cipher, rx_cipher, transcript_id))
    }
}

/// Returns `true` if `frame` is a 34-byte `[0x7E, 0x01, client_pub(32B)]` client E2EE init packet.
pub fn is_client_e2ee_init_frame(frame: &[u8]) -> bool {
    frame.len() == E2EE_HANDSHAKE_LEN
        && frame[0] == E2EE_HANDSHAKE_MAGIC
        && frame[1] == E2EE_HANDSHAKE_CLIENT_INIT
}

/// Responder handshake executed by `serve_krp_ws_stream` upon receiving `client_init_frame`.
/// Returns `(host_accept_frame(34B), rx_cipher, tx_cipher, transcript_id)`.
pub fn accept_client_e2ee_init(
    client_init_frame: &[u8],
) -> Result<
    (
        [u8; E2EE_HANDSHAKE_LEN],
        KrpE2eeHalfCipher,
        KrpE2eeHalfCipher,
        [u8; 32],
    ),
    String,
> {
    if !is_client_e2ee_init_frame(client_init_frame) {
        return Err("invalid E2EE client init frame".into());
    }
    let mut client_pub = [0u8; 32];
    client_pub.copy_from_slice(&client_init_frame[2..34]);

    let rng = SystemRandom::new();
    let priv_key = EphemeralPrivateKey::generate(&X25519, &rng)
        .map_err(|_| "X25519 host key generation failed".to_owned())?;
    let pub_key = priv_key
        .compute_public_key()
        .map_err(|_| "X25519 host pubkey failed".to_owned())?;
    let mut host_pub = [0u8; 32];
    host_pub.copy_from_slice(pub_key.as_ref());

    let peer_pub = UnparsedPublicKey::new(&X25519, &client_pub);
    let derived = agreement::agree_ephemeral(priv_key, &peer_pub, |shared| {
        derive_directional_keys(shared, &client_pub, &host_pub)
    })
    .map_err(|_| "X25519 host key agreement failed".to_owned())??;

    let (c2h, h2c, transcript_id) = derived;
    let rx_cipher = KrpE2eeHalfCipher::from_raw_key(&c2h)?;
    let tx_cipher = KrpE2eeHalfCipher::from_raw_key(&h2c)?;

    let mut reply = [0u8; E2EE_HANDSHAKE_LEN];
    reply[0] = E2EE_HANDSHAKE_MAGIC;
    reply[1] = E2EE_HANDSHAKE_HOST_ACCEPT;
    reply[2..34].copy_from_slice(&host_pub);
    Ok((reply, rx_cipher, tx_cipher, transcript_id))
}

/// Short 6-char uppercase hex Short Authentication String (`#A1B2C3`) for manual approval UI.
pub fn transcript_sas_code(transcript_id: &[u8; 32]) -> String {
    hex_encode(&transcript_id[..3]).to_ascii_uppercase()
}

fn normalize_dynamic_token_secret(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn constant_time_eq_str(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Computes a transcript-bound proof (`<exact_hmac>[:<normalized_token_hmac>]`) from a user-entered
/// static Security Code (`安全码`) or 5-minute dynamic token (`安全令牌`) without ever sending the
/// raw secret on the wire.
pub fn compute_pin_channel_binding(transcript_id: &[u8; 32], raw_secret: &str) -> String {
    let exact = raw_secret.trim();
    if exact.is_empty() || is_all_zero_32(transcript_id) {
        return String::new();
    }
    let mac_exact = hmac_sha256_hex(transcript_id, exact.as_bytes());
    let norm = normalize_dynamic_token_secret(exact);
    if !norm.is_empty() && norm != exact {
        let mac_norm = hmac_sha256_hex(transcript_id, norm.as_bytes());
        format!("{mac_exact}:{mac_norm}")
    } else {
        mac_exact
    }
}

/// Computes a domain-separated transcript-bound proof (`HMAC-SHA256(transcript_id, "kuku-host-totp-v1:<NORMALIZED>")`)
/// for per-host offline local Authenticator TOTP or recovery codes (`docs/32` §4).
pub fn compute_host_totp_channel_binding(transcript_id: &[u8; 32], raw_code: &str) -> String {
    let norm = crate::host_totp::normalize_host_totp_input(raw_code);
    if norm.is_empty() || is_all_zero_32(transcript_id) {
        return String::new();
    }
    compute_pin_channel_binding(transcript_id, &format!("kuku-host-totp-v1:{norm}"))
}

/// Verifies `proof` against an exact static Security Code (`expected_pin`).
pub fn verify_exact_pin_channel_binding(
    transcript_id: &[u8; 32],
    proof: &str,
    expected_pin: &str,
) -> bool {
    let clean_expected = expected_pin.trim();
    let clean_proof = proof.trim();
    if clean_expected.is_empty()
        || clean_proof.is_empty()
        || clean_proof.len() > 256
        || is_all_zero_32(transcript_id)
    {
        return false;
    }
    let first = clean_proof.split(':').next().unwrap_or("");
    if first.len() != 64 || !first.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let expected_mac = hmac_sha256_hex(transcript_id, clean_expected.as_bytes());
    constant_time_eq_str(&first.to_ascii_lowercase(), &expected_mac)
}

/// Verifies `proof` against an active 5-minute dynamic token (`expected_upper_alnum_token`).
pub fn verify_dynamic_token_channel_binding(
    transcript_id: &[u8; 32],
    proof: &str,
    expected_token: &str,
) -> bool {
    let clean_tok = normalize_dynamic_token_secret(expected_token);
    let clean_proof = proof.trim();
    if clean_tok.is_empty()
        || clean_proof.is_empty()
        || clean_proof.len() > 256
        || is_all_zero_32(transcript_id)
    {
        return false;
    }
    let expected_mac = hmac_sha256_hex(transcript_id, clean_tok.as_bytes());
    let mut matched = false;
    for candidate in clean_proof.split(':').take(2) {
        if candidate.len() == 64
            && candidate.bytes().all(|b| b.is_ascii_hexdigit())
            && constant_time_eq_str(&candidate.to_ascii_lowercase(), &expected_mac)
        {
            matched = true;
        }
    }
    matched
}

/// Derives the companion dedicated video-stream WebSocket URL (`/v1/relay/{sid}__media?...`) from
/// a primary control relay WebSocket URL so video frames and mouse/keyboard input traverse
/// physically separate TCP sockets with zero head-of-line blocking.
pub fn derive_media_relay_ws_url(relay_ws_url: &str) -> Option<String> {
    derive_media_relay_lane_ws_url(relay_ws_url, 0)
}

/// Derives lane `lane_idx` (`0..16`) of the parallel striped video WebSocket pool:
/// - `lane_idx == 0` -> `/v1/relay/{sid}__media?...` (100% compatible with v0.1.8 relays & peers)
/// - `lane_idx >= 1` -> `/v1/relay/{sid}__media_{lane_idx}?...` (v0.1.9+ striped multi-lane)
pub fn derive_media_relay_lane_ws_url(relay_ws_url: &str, lane_idx: u8) -> Option<String> {
    if lane_idx >= 16 {
        return None;
    }
    let trimmed = relay_ws_url.trim();
    let (path_part, query_opt) = match trimmed.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (trimmed, None),
    };
    let clean_path = path_part.trim_end_matches('/');
    let (_, sid) = clean_path.rsplit_once("/v1/relay/")?;
    let (_, existing_sub) = kuku_proto::split_relay_substream_sid(sid);
    if sid.is_empty() || existing_sub.is_some() || sid.contains('/') {
        return None;
    }
    let suffix = if lane_idx == 0 {
        "__media".to_owned()
    } else {
        format!("__media_{lane_idx}")
    };
    match query_opt {
        Some(q) if !q.is_empty() => Some(format!("{clean_path}{suffix}?{q}")),
        _ => Some(format!("{clean_path}{suffix}")),
    }
}

/// Constant-time 34-byte proof comparison for dedicated media channel binding frames.
pub fn constant_time_eq_34(actual: &[u8], expected: &[u8; E2EE_HANDSHAKE_LEN]) -> bool {
    if actual.len() != E2EE_HANDSHAKE_LEN {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in actual.iter().zip(expected.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Deterministically derives `(client_bind_34B, host_bind_34B, host_tx_cipher, client_rx_cipher)`
/// from an authenticated primary channel's `transcript_id` (`0` extra X25519 keygen, `0.5` RTT bind,
/// cryptographic MITM binding to the primary E2EE session).
pub fn derive_media_channel_ciphers(
    transcript_id: &[u8; 32],
) -> Result<
    (
        [u8; E2EE_HANDSHAKE_LEN],
        [u8; E2EE_HANDSHAKE_LEN],
        KrpE2eeHalfCipher,
        KrpE2eeHalfCipher,
    ),
    String,
> {
    derive_media_lane_ciphers(transcript_id, 0)
}

/// Derives independent HKDF-SHA256 E2EE keys & mutual bind proofs for striped media lane `lane_idx` (`0..16`).
/// Lane `0` uses the exact v1 labels so cross-version interoperability is preserved seamlessly.
pub fn derive_media_lane_ciphers(
    transcript_id: &[u8; 32],
    lane_idx: u8,
) -> Result<
    (
        [u8; E2EE_HANDSHAKE_LEN],
        [u8; E2EE_HANDSHAKE_LEN],
        KrpE2eeHalfCipher,
        KrpE2eeHalfCipher,
    ),
    String,
> {
    if lane_idx >= 16 {
        return Err(format!("invalid E2EE media lane index {lane_idx} (max 15)"));
    }
    if is_all_zero_32(transcript_id) {
        return Err("refusing to derive media lane keys from all-zero transcript_id".to_owned());
    }
    let prk = Salt::new(HKDF_SHA256, b"kuku-krp-e2ee-v1-media-salt").extract(transcript_id);
    let expand_32 = |label: &[u8]| -> Result<[u8; 32], String> {
        let info = [label];
        let okm = prk
            .expand(&info, HkdfLen32)
            .map_err(|_| "HKDF media expand failed".to_owned())?;
        let mut out = [0u8; 32];
        okm.fill(&mut out)
            .map_err(|_| "HKDF media fill failed".to_owned())?;
        Ok(out)
    };
    let (media_h2c_key, c_mac, h_mac) = if lane_idx == 0 {
        (
            expand_32(b"kuku-krp-e2ee-v1-media-h2c")?,
            expand_32(b"kuku-krp-e2ee-v1-media-cbind")?,
            expand_32(b"kuku-krp-e2ee-v1-media-hbind")?,
        )
    } else {
        (
            expand_32(format!("kuku-krp-e2ee-v2-media-h2c-{lane_idx}").as_bytes())?,
            expand_32(format!("kuku-krp-e2ee-v2-media-cbind-{lane_idx}").as_bytes())?,
            expand_32(format!("kuku-krp-e2ee-v2-media-hbind-{lane_idx}").as_bytes())?,
        )
    };

    let mut client_bind = [0u8; E2EE_HANDSHAKE_LEN];
    client_bind[0] = E2EE_HANDSHAKE_MAGIC;
    client_bind[1] = E2EE_MEDIA_CLIENT_BIND;
    client_bind[2..34].copy_from_slice(&c_mac);

    let mut host_bind = [0u8; E2EE_HANDSHAKE_LEN];
    host_bind[0] = E2EE_HANDSHAKE_MAGIC;
    host_bind[1] = E2EE_MEDIA_HOST_BIND;
    host_bind[2..34].copy_from_slice(&h_mac);

    let mut host_tx = KrpE2eeHalfCipher::from_raw_key(&media_h2c_key)?;
    let mut client_rx = KrpE2eeHalfCipher::from_raw_key(&media_h2c_key)?;
    host_tx.lock_relay_full_only();
    client_rx.lock_relay_full_only();
    Ok((client_bind, host_bind, host_tx, client_rx))
}

/// Compiler-fence protected memory zeroization (`docs/11` §9.2).
pub fn zeroize_bytes(buf: &mut [u8]) {
    use zeroize::Zeroize;
    buf.zeroize();
}

/// Compiler-fence protected `String` zeroization (`docs/11` §9.2).
pub fn zeroize_string(s: &mut String) {
    use zeroize::Zeroize;
    s.zeroize();
}

const HOST_TRANSCRIPT_SIG_DOMAIN: &[u8] = b"kuku-host-id-v1:";

/// Persistent `Ed25519` host identity keypair stored with `0600` permissions (`docs/11` §4.1).
///
/// Signs `e2ee_transcript_id` during `Welcome` so controllers can cryptographically verify the
/// physical host's identity even over untrusted LANs or self-hosted relays.
#[derive(Clone)]
pub struct HostIdentityKeypair {
    signing_key: ed25519_dalek::SigningKey,
}

impl HostIdentityKeypair {
    /// Generates a fresh in-memory `Ed25519` host identity keypair (used for ephemeral test hosts
    /// or before persistent storage is initialized).
    pub fn generate_ephemeral() -> Self {
        let mut seed = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rng(), &mut seed);
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
        zeroize_bytes(&mut seed);
        Self { signing_key }
    }

    /// Loads `<data_dir>/host_ed25519.key` or atomically generates and persists it with `0600` mode.
    pub fn load_or_generate(data_dir: &std::path::Path) -> Result<Self, String> {
        let key_path = data_dir.join("host_ed25519.key");
        if let Ok(mut existing) = std::fs::read(&key_path) {
            if existing.len() == 32 {
                let mut seed = [0u8; 32];
                seed.copy_from_slice(&existing);
                zeroize_bytes(&mut existing);
                let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
                zeroize_bytes(&mut seed);
                return Ok(Self { signing_key });
            }
            if let Ok(txt) = std::str::from_utf8(&existing)
                && let Ok(mut decoded) = kuku_proto::hex_decode_vec(txt.trim()) {
                    if decoded.len() == 32 {
                        let mut seed = [0u8; 32];
                        seed.copy_from_slice(&decoded);
                        zeroize_bytes(&mut decoded);
                        zeroize_bytes(&mut existing);
                        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
                        zeroize_bytes(&mut seed);
                        return Ok(Self { signing_key });
                    }
                    zeroize_bytes(&mut decoded);
                }
            zeroize_bytes(&mut existing);
        }

        std::fs::create_dir_all(data_dir)
            .map_err(|e| format!("unable to create host key directory: {e}"))?;
        // Adopt existing GUI `device-ed25519.key` if present so `MeshDeviceRegistration.public_key_hex`
        // and `Welcome.host_identity_pubkey_hex` share a single unified Ed25519 identity key!
        let mut seed = [0u8; 32];
        let legacy_device_key = data_dir.join("device-ed25519.key");
        let adopted = std::fs::read(&legacy_device_key)
            .ok()
            .filter(|b| b.len() == 32)
            .map(|mut b| {
                seed.copy_from_slice(&b);
                zeroize_bytes(&mut b);
            })
            .is_some();
        if !adopted {
            rand::RngCore::fill_bytes(&mut rand::rng(), &mut seed);
        }
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);

        let tmp_path = data_dir.join(format!(
            ".host_ed25519.key.tmp.{}",
            uuid::Uuid::new_v4().simple()
        ));
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)
                .map_err(|e| {
                    zeroize_bytes(&mut seed);
                    format!("unable to create host_ed25519.key: {e}")
                })?;
            if let Err(e) = f.write_all(&seed).and_then(|_| f.sync_all()) {
                zeroize_bytes(&mut seed);
                let _ = std::fs::remove_file(&tmp_path);
                return Err(format!("unable to write host_ed25519.key: {e}"));
            }
        }
        #[cfg(not(unix))]
        {
            if let Err(e) = std::fs::write(&tmp_path, seed) {
                zeroize_bytes(&mut seed);
                let _ = std::fs::remove_file(&tmp_path);
                return Err(format!("unable to write host_ed25519.key: {e}"));
            }
        }
        zeroize_bytes(&mut seed);
        std::fs::rename(&tmp_path, &key_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            format!("unable to finalize host_ed25519.key: {e}")
        })?;
        Ok(Self { signing_key })
    }

    pub fn pubkey_hex(&self) -> String {
        hex_encode(self.signing_key.verifying_key().as_bytes())
    }

    /// Signs `"kuku-host-id-v1:" || transcript_id` and returns the 128-char hex signature.
    pub fn sign_transcript(&self, transcript_id: &[u8; 32]) -> String {
        use ed25519_dalek::Signer;
        let mut msg = [0u8; HOST_TRANSCRIPT_SIG_DOMAIN.len() + 32];
        msg[..HOST_TRANSCRIPT_SIG_DOMAIN.len()].copy_from_slice(HOST_TRANSCRIPT_SIG_DOMAIN);
        msg[HOST_TRANSCRIPT_SIG_DOMAIN.len()..].copy_from_slice(transcript_id);
        let sig = self.signing_key.sign(&msg);
        hex_encode(&sig.to_bytes())
    }
}

/// Verifies `host_transcript_sig_hex` against `host_identity_pubkey_hex` and the active session's
/// `e2ee_transcript_id` (`docs/11` §4.1).
pub fn verify_host_transcript_signature(
    pubkey_hex: &str,
    transcript_id: &[u8; 32],
    sig_hex: &str,
) -> bool {
    use ed25519_dalek::Verifier;
    if is_all_zero_32(transcript_id) {
        return false;
    }
    let Ok(pk_vec) = kuku_proto::hex_decode_vec(pubkey_hex.trim()) else {
        return false;
    };
    let Ok(sig_vec) = kuku_proto::hex_decode_vec(sig_hex.trim()) else {
        return false;
    };
    let Ok(pk_arr): Result<[u8; 32], _> = pk_vec.try_into() else {
        return false;
    };
    let Ok(sig_arr): Result<[u8; 64], _> = sig_vec.try_into() else {
        return false;
    };
    let Ok(verifying_key) = ed25519_dalek::VerifyingKey::from_bytes(&pk_arr) else {
        return false;
    };
    let sig = ed25519_dalek::Signature::from_bytes(&sig_arr);
    let mut msg = [0u8; HOST_TRANSCRIPT_SIG_DOMAIN.len() + 32];
    msg[..HOST_TRANSCRIPT_SIG_DOMAIN.len()].copy_from_slice(HOST_TRANSCRIPT_SIG_DOMAIN);
    msg[HOST_TRANSCRIPT_SIG_DOMAIN.len()..].copy_from_slice(transcript_id);
    verifying_key.verify(&msg, &sig).is_ok()
}

const PIN_VAULT_PREFIX: &str = "enc:v1:";
const PIN_VAULT_AAD: &[u8] = b"kuku-pin-vault-v1";

/// Returns `true` if `stored` is already sealed by `seal_secret_at_rest` (`"enc:v1:<nonce>:<ct>"`).
pub fn is_sealed_secret_at_rest(stored: &str) -> bool {
    stored.trim().starts_with(PIN_VAULT_PREFIX)
}

/// Seals a UTF-8 secret (`security_pin`) with ChaCha20-Poly1305 AEAD using a 32-byte machine-local
/// master key, encoding as `"enc:v1:<hex_nonce_24>:<hex_ct_and_tag>"`.
pub fn seal_secret_at_rest(key_32: &[u8; 32], plaintext: &str) -> Result<String, String> {
    use ring::rand::SecureRandom;
    if is_sealed_secret_at_rest(plaintext) {
        return Ok(plaintext.trim().to_owned());
    }
    let rng = SystemRandom::new();
    let mut nonce_bytes = [0u8; 12];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| "failed to generate AEAD nonce".to_owned())?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key_32)
        .map_err(|_| "failed to initialize ChaCha20-Poly1305 vault key".to_owned())?;
    let key = LessSafeKey::new(unbound);
    let mut in_out = plaintext.as_bytes().to_vec();
    let tag = key
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(PIN_VAULT_AAD),
            &mut in_out,
        )
        .map_err(|_| "ChaCha20-Poly1305 vault seal failed".to_owned())?;
    in_out.extend_from_slice(tag.as_ref());
    Ok(format!(
        "{PIN_VAULT_PREFIX}{}:{}",
        hex_encode(&nonce_bytes),
        hex_encode(&in_out)
    ))
}

/// Opens a secret previously sealed by `seal_secret_at_rest`.
pub fn open_secret_at_rest(key_32: &[u8; 32], encoded: &str) -> Result<String, String> {
    let trimmed = encoded.trim();
    let Some(rest) = trimmed.strip_prefix(PIN_VAULT_PREFIX) else {
        return Err("secret is not in enc:v1 format".to_owned());
    };
    let Some((nonce_hex, ct_hex)) = rest.split_once(':') else {
        return Err("malformed enc:v1 secret envelope".to_owned());
    };
    let nonce_vec = kuku_proto::hex_decode_vec(nonce_hex)
        .map_err(|_| "invalid hex nonce in enc:v1 secret".to_owned())?;
    let nonce_arr: [u8; 12] = nonce_vec
        .try_into()
        .map_err(|_| "invalid nonce length in enc:v1 secret".to_owned())?;
    let mut ct_and_tag = kuku_proto::hex_decode_vec(ct_hex)
        .map_err(|_| "invalid hex ciphertext in enc:v1 secret".to_owned())?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key_32)
        .map_err(|_| "failed to initialize ChaCha20-Poly1305 vault key".to_owned())?;
    let key = LessSafeKey::new(unbound);
    let plain = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_arr),
            Aad::from(PIN_VAULT_AAD),
            &mut ct_and_tag,
        )
        .map_err(|_| "ChaCha20-Poly1305 vault authentication failed".to_owned())?;
    let out = String::from_utf8(plain.to_vec())
        .map_err(|_| "decrypted vault secret is not valid UTF-8".to_owned())?;
    zeroize_bytes(&mut ct_and_tag);
    Ok(out)
}

const CTRL_TRANSCRIPT_SIG_DOMAIN: &[u8] = b"kuku-ctrl-auth-v2:";
pub const DEFAULT_TRUSTED_CONTROLLER_IDLE_TTL_MS: u64 = 90 * 24 * 60 * 60 * 1000;

/// Returns a human-verifiable 14-char uppercase fingerprint (`A1B2-C3D4-E5F6`) of a 32-byte Ed25519 pubkey.
pub fn ed25519_pubkey_fingerprint(pubkey_hex: &str) -> String {
    use sha2::{Digest, Sha256};
    let Ok(raw) = kuku_proto::hex_decode_vec(pubkey_hex.trim()) else {
        return "INVALID-KEY".to_owned();
    };
    if raw.len() != 32 {
        return "INVALID-KEY".to_owned();
    }
    let digest = Sha256::digest(&raw);
    let h = hex_encode(&digest[..6]).to_ascii_uppercase();
    format!("{}-{}-{}", &h[0..4], &h[4..8], &h[8..12])
}

/// Persistent `Ed25519` controller identity keypair stored strictly on the local controller device
/// (`<data_dir>/controller_ed25519.key`, mode `0600`).
///
/// Zero Server-Trust Invariant: The private key NEVER leaves the local device and is NEVER uploaded
/// to `KuKu Cloud`. Even if Signaling Server is completely compromised, an attacker cannot forge a valid
/// controller transcript signature to bypass host authentication.
#[derive(Clone)]
pub struct ControllerIdentityKeypair {
    signing_key: ed25519_dalek::SigningKey,
}

impl ControllerIdentityKeypair {
    pub fn generate_ephemeral() -> Self {
        let mut seed = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rng(), &mut seed);
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
        zeroize_bytes(&mut seed);
        Self { signing_key }
    }

    pub fn load_or_generate(data_dir: &std::path::Path) -> Result<Self, String> {
        let key_path = data_dir.join("controller_ed25519.key");
        if let Ok(mut existing) = std::fs::read(&key_path) {
            if existing.len() == 32 {
                let mut seed = [0u8; 32];
                seed.copy_from_slice(&existing);
                zeroize_bytes(&mut existing);
                let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
                zeroize_bytes(&mut seed);
                return Ok(Self { signing_key });
            }
            if let Ok(txt) = std::str::from_utf8(&existing)
                && let Ok(mut decoded) = kuku_proto::hex_decode_vec(txt.trim())
            {
                if decoded.len() == 32 {
                    let mut seed = [0u8; 32];
                    seed.copy_from_slice(&decoded);
                    zeroize_bytes(&mut decoded);
                    zeroize_bytes(&mut existing);
                    let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
                    zeroize_bytes(&mut seed);
                    return Ok(Self { signing_key });
                }
                zeroize_bytes(&mut decoded);
            }
            zeroize_bytes(&mut existing);
        }

        std::fs::create_dir_all(data_dir)
            .map_err(|e| format!("unable to create controller key directory: {e}"))?;
        let mut seed = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rng(), &mut seed);
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);

        let tmp_path = data_dir.join(format!(
            ".controller_ed25519.key.tmp.{}",
            uuid::Uuid::new_v4().simple()
        ));
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)
                .map_err(|e| {
                    zeroize_bytes(&mut seed);
                    format!("unable to create controller_ed25519.key: {e}")
                })?;
            if let Err(e) = f.write_all(&seed).and_then(|_| f.sync_all()) {
                zeroize_bytes(&mut seed);
                let _ = std::fs::remove_file(&tmp_path);
                return Err(format!("unable to write controller_ed25519.key: {e}"));
            }
        }
        #[cfg(not(unix))]
        {
            if let Err(e) = std::fs::write(&tmp_path, seed) {
                zeroize_bytes(&mut seed);
                let _ = std::fs::remove_file(&tmp_path);
                return Err(format!("unable to write controller_ed25519.key: {e}"));
            }
        }
        zeroize_bytes(&mut seed);
        std::fs::rename(&tmp_path, &key_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            format!("unable to finalize controller_ed25519.key: {e}")
        })?;
        Ok(Self { signing_key })
    }

    pub fn pubkey_hex(&self) -> String {
        hex_encode(self.signing_key.verifying_key().as_bytes())
    }

    /// Signs `"kuku-ctrl-auth-v2:" || transcript_id || ":" || client_id`.
    pub fn sign_transcript(&self, transcript_id: &[u8; 32], client_id: &str) -> String {
        use ed25519_dalek::Signer;
        let clean_cid = client_id.trim();
        let mut msg = Vec::with_capacity(CTRL_TRANSCRIPT_SIG_DOMAIN.len() + 32 + 1 + clean_cid.len());
        msg.extend_from_slice(CTRL_TRANSCRIPT_SIG_DOMAIN);
        msg.extend_from_slice(transcript_id);
        msg.push(b':');
        msg.extend_from_slice(clean_cid.as_bytes());
        let sig = self.signing_key.sign(&msg);
        hex_encode(&sig.to_bytes())
    }
}

static GLOBAL_CONTROLLER_ID: std::sync::OnceLock<std::sync::RwLock<ControllerIdentityKeypair>> =
    std::sync::OnceLock::new();

tokio::task_local! {
    static SCOPED_CONTROLLER_ID: ControllerIdentityKeypair;
}

#[cfg(test)]
tokio::task_local! {
    static SCOPED_PINNED_HOSTS: std::sync::Arc<std::sync::RwLock<PinnedHostsSlot>>;
}

/// Runs `fut` with a task-local `ControllerIdentityKeypair`, isolating multi-connection tests
/// from concurrent `init_global_controller_identity` calls on sibling test threads.
pub async fn with_controller_identity_scope<F>(
    kp: ControllerIdentityKeypair,
    fut: F,
) -> F::Output
where
    F: std::future::Future,
{
    SCOPED_CONTROLLER_ID.scope(kp, fut).await
}

/// Initializes the process-wide persistent `ControllerIdentityKeypair` from `data_dir` at startup.
pub fn init_global_controller_identity(data_dir: &std::path::Path) -> ControllerIdentityKeypair {
    let kp = ControllerIdentityKeypair::load_or_generate(data_dir)
        .unwrap_or_else(|_| ControllerIdentityKeypair::generate_ephemeral());
    let lock = GLOBAL_CONTROLLER_ID
        .get_or_init(|| std::sync::RwLock::new(kp.clone()));
    if let Ok(mut g) = lock.write() {
        *g = kp.clone();
    }
    kp
}

/// Returns the active local `ControllerIdentityKeypair` (persistent after `init_global_controller_identity`,
/// or process-consistent ephemeral in pure library unit tests).
pub fn active_controller_identity() -> ControllerIdentityKeypair {
    if let Ok(scoped) = SCOPED_CONTROLLER_ID.try_with(Clone::clone) {
        return scoped;
    }
    let lock = GLOBAL_CONTROLLER_ID
        .get_or_init(|| std::sync::RwLock::new(ControllerIdentityKeypair::generate_ephemeral()));
    lock.read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| ControllerIdentityKeypair::generate_ephemeral())
}

/// Verifies `controller_transcript_sig_hex` against `controller_pubkey_hex`, `e2ee_transcript_id`, and `client_id`.
pub fn verify_controller_transcript_signature(
    pubkey_hex: &str,
    transcript_id: &[u8; 32],
    client_id: &str,
    sig_hex: &str,
) -> bool {
    use ed25519_dalek::Verifier;
    let clean_cid = client_id.trim();
    if is_all_zero_32(transcript_id) || clean_cid.is_empty() || clean_cid.len() > 256 {
        return false;
    }
    let Ok(pk_vec) = kuku_proto::hex_decode_vec(pubkey_hex.trim()) else {
        return false;
    };
    let Ok(sig_vec) = kuku_proto::hex_decode_vec(sig_hex.trim()) else {
        return false;
    };
    let Ok(pk_arr): Result<[u8; 32], _> = pk_vec.try_into() else {
        return false;
    };
    let Ok(sig_arr): Result<[u8; 64], _> = sig_vec.try_into() else {
        return false;
    };
    let Ok(verifying_key) = ed25519_dalek::VerifyingKey::from_bytes(&pk_arr) else {
        return false;
    };
    let sig = ed25519_dalek::Signature::from_bytes(&sig_arr);
    let mut msg = Vec::with_capacity(CTRL_TRANSCRIPT_SIG_DOMAIN.len() + 32 + 1 + clean_cid.len());
    msg.extend_from_slice(CTRL_TRANSCRIPT_SIG_DOMAIN);
    msg.extend_from_slice(transcript_id);
    msg.push(b':');
    msg.extend_from_slice(clean_cid.as_bytes());
    verifying_key.verify(&msg, &sig).is_ok()
}

pub(crate) fn load_or_create_local_vault_key(data_dir: &std::path::Path) -> Result<[u8; 32], String> {
    let _ = std::fs::create_dir_all(data_dir);
    let key_path = data_dir.join(".host_pin_master.key");
    if let Ok(mut raw) = std::fs::read(&key_path) {
        if raw.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&raw);
            zeroize_bytes(&mut raw);
            return Ok(key);
        }
        if let Ok(txt) = std::str::from_utf8(&raw)
            && let Ok(mut dec) = kuku_proto::hex_decode_vec(txt.trim())
        {
            if dec.len() == 32 {
                let mut key = [0u8; 32];
                key.copy_from_slice(&dec);
                zeroize_bytes(&mut dec);
                zeroize_bytes(&mut raw);
                return Ok(key);
            }
            zeroize_bytes(&mut dec);
        }
        zeroize_bytes(&mut raw);
    }
    let mut key = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut key);
    let tmp = data_dir.join(format!(
        ".host_pin_master.key.tmp.{}",
        uuid::Uuid::new_v4().simple()
    ));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("create vault key failed: {e}"))?;
        f.write_all(&key)
            .and_then(|_| f.sync_all())
            .map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                format!("write vault key failed: {e}")
            })?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&tmp, key).map_err(|e| format!("write vault key failed: {e}"))?;
    }
    std::fs::rename(&tmp, &key_path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("finalize vault key failed: {e}")
    })?;
    Ok(key)
}

fn write_atomic_private_text(dest: &std::path::Path, text: &str) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = dest.with_file_name(format!(
        ".{}.tmp.{}",
        dest.file_name().and_then(|n| n.to_str()).unwrap_or("vault"),
        uuid::Uuid::new_v4().simple()
    ));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        f.write_all(text.as_bytes())
            .and_then(|_| f.sync_all())
            .map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                e.to_string()
            })?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&tmp, text.as_bytes()).map_err(|e| e.to_string())?;
    }
    if std::fs::rename(&tmp, dest).is_err() {
        let _ = std::fs::remove_file(dest);
        std::fs::rename(&tmp, dest).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })?;
    }
    Ok(())
}

/// Default full capability scope set granted to a personally paired trusted controller.
pub fn default_trusted_controller_scopes() -> Vec<String> {
    vec![
        "desktop_view".to_owned(),
        "desktop_control".to_owned(),
        "terminal_exec".to_owned(),
        "file_transfer".to_owned(),
    ]
}

struct TrustedVaultInner {
    entries: Vec<kuku_proto::TrustedControllerEntry>,
    last_persist_ms: u64,
}

/// ChaCha20-Poly1305 AEAD-sealed whitelist of authorized `Ed25519` controller public keys on a host
/// (`<data_dir>/trusted_controllers.json`).
pub struct TrustedControllerVault {
    file_path: Option<std::path::PathBuf>,
    master_key: [u8; 32],
    inner: std::sync::Mutex<TrustedVaultInner>,
}

impl Drop for TrustedControllerVault {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.master_key);
    }
}

impl TrustedControllerVault {
    pub fn in_memory() -> Self {
        let mut master_key = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rng(), &mut master_key);
        Self {
            file_path: None,
            master_key,
            inner: std::sync::Mutex::new(TrustedVaultInner {
                entries: Vec::new(),
                last_persist_ms: 0,
            }),
        }
    }

    pub fn load_or_create(data_dir: &std::path::Path) -> Result<Self, String> {
        let master_key = load_or_create_local_vault_key(data_dir)?;
        let file_path = data_dir.join("trusted_controllers.json");
        let entries = if let Ok(raw) = std::fs::read_to_string(&file_path) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Vec::new()
            } else if is_sealed_secret_at_rest(trimmed) {
                open_secret_at_rest(&master_key, trimmed)
                    .ok()
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .unwrap_or_default()
            } else {
                serde_json::from_str(trimmed).unwrap_or_default()
            }
        } else {
            Vec::new()
        };
        Ok(Self {
            file_path: Some(file_path),
            master_key,
            inner: std::sync::Mutex::new(TrustedVaultInner {
                entries,
                last_persist_ms: 0,
            }),
        })
    }

    fn persist_locked(&self, st: &mut TrustedVaultInner, now_ms: u64) {
        let Some(ref path) = self.file_path else {
            return;
        };
        if let Ok(json) = serde_json::to_string(&st.entries)
            && let Ok(sealed) = seal_secret_at_rest(&self.master_key, &json)
        {
            let _ = write_atomic_private_text(path, &sealed);
            st.last_persist_ms = now_ms;
        }
    }

    /// Checks whether `pubkey_hex` is actively trusted (`now_ms < expires_at_ms`), refreshing its
    /// 90-day sliding idle window on match.
    pub fn verify_and_touch(
        &self,
        pubkey_hex: &str,
        now_ms: u64,
    ) -> Option<kuku_proto::TrustedControllerEntry> {
        let clean_pk = pubkey_hex.trim().to_ascii_lowercase();
        if clean_pk.len() != 64 || !clean_pk.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let mut guard = self.inner.lock().ok()?;
        let prev_len = guard.entries.len();
        guard.entries.retain(|e| now_ms < e.expires_at_ms);
        let pruned = guard.entries.len() != prev_len;

        let mut matched: Option<kuku_proto::TrustedControllerEntry> = None;
        for entry in &mut guard.entries {
            if constant_time_eq_str(&entry.pubkey_hex, &clean_pk) {
                entry.last_used_at_ms = now_ms;
                entry.expires_at_ms = now_ms.saturating_add(DEFAULT_TRUSTED_CONTROLLER_IDLE_TTL_MS);
                matched = Some(entry.clone());
                break;
            }
        }
        if pruned
            || (matched.is_some() && now_ms.saturating_sub(guard.last_persist_ms) >= 60_000)
        {
            self.persist_locked(&mut guard, now_ms);
        }
        matched
    }

    /// Enrolls or refreshes a verified controller public key in the host's AEAD whitelist.
    pub fn enroll(
        &self,
        controller_id: &str,
        pubkey_hex: &str,
        display_name: &str,
        platform: &str,
        allowed_scopes: Vec<String>,
        now_ms: u64,
    ) -> Option<kuku_proto::TrustedControllerEntry> {
        let clean_pk = pubkey_hex.trim().to_ascii_lowercase();
        if clean_pk.len() != 64 || !clean_pk.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let Ok(pk_bytes) = kuku_proto::hex_decode_vec(&clean_pk) else {
            return None;
        };
        let Ok(pk_arr): Result<[u8; 32], _> = pk_bytes.try_into() else {
            return None;
        };
        if ed25519_dalek::VerifyingKey::from_bytes(&pk_arr).is_err() {
            return None;
        }
        let fp = ed25519_pubkey_fingerprint(&clean_pk);
        let clean_name: String = display_name.trim().chars().take(64).collect();
        let eff_name = if clean_name.is_empty() {
            "KuKu Controller".to_owned()
        } else {
            clean_name
        };
        let scopes = if allowed_scopes.is_empty() {
            default_trusted_controller_scopes()
        } else {
            allowed_scopes
        };
        let mut guard = self.inner.lock().ok()?;
        guard.entries.retain(|e| now_ms < e.expires_at_ms);
        if let Some(existing) = guard
            .entries
            .iter_mut()
            .find(|e| constant_time_eq_str(&e.pubkey_hex, &clean_pk))
        {
            if !controller_id.trim().is_empty() {
                existing.controller_id = controller_id.trim().to_owned();
            }
            existing.display_name = eff_name;
            existing.platform = platform.trim().to_ascii_lowercase();
            existing.allowed_scopes = scopes;
            existing.last_used_at_ms = now_ms;
            existing.expires_at_ms = now_ms.saturating_add(DEFAULT_TRUSTED_CONTROLLER_IDLE_TTL_MS);
            let out = existing.clone();
            self.persist_locked(&mut guard, now_ms);
            return Some(out);
        }

        if guard.entries.len() >= 64 {
            guard.entries.sort_by_key(|e| e.last_used_at_ms);
            guard.entries.remove(0);
        }
        let entry = kuku_proto::TrustedControllerEntry {
            controller_id: controller_id.trim().to_owned(),
            pubkey_hex: clean_pk,
            pubkey_fingerprint: fp,
            display_name: eff_name,
            platform: platform.trim().to_ascii_lowercase(),
            allowed_scopes: scopes,
            created_at_ms: now_ms,
            last_used_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(DEFAULT_TRUSTED_CONTROLLER_IDLE_TTL_MS),
        };
        guard.entries.push(entry.clone());
        self.persist_locked(&mut guard, now_ms);
        Some(entry)
    }

    pub fn list_active(&self, now_ms: u64) -> Vec<kuku_proto::TrustedControllerEntry> {
        let Ok(mut guard) = self.inner.lock() else {
            return Vec::new();
        };
        let prev = guard.entries.len();
        guard.entries.retain(|e| now_ms < e.expires_at_ms);
        if guard.entries.len() != prev {
            self.persist_locked(&mut guard, now_ms);
        }
        let mut out = guard.entries.clone();
        out.sort_by_key(|a| std::cmp::Reverse(a.last_used_at_ms));
        out
    }

    pub fn revoke(&self, id_or_pubkey: &str, now_ms: u64) -> bool {
        let target = id_or_pubkey.trim().to_ascii_lowercase();
        if target.is_empty() {
            return false;
        }
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        let prev = guard.entries.len();
        guard.entries.retain(|e| {
            e.pubkey_hex.to_ascii_lowercase() != target
                && e.controller_id.to_ascii_lowercase() != target
        });
        let removed = guard.entries.len() != prev;
        if removed {
            self.persist_locked(&mut guard, now_ms);
        }
        removed
    }

    /// Merges extra trusted entries without losing keys enrolled in another data directory
    /// (e.g. Linux `SystemHost` pre-login enrollments vs user GUI profile).
    pub fn merge_entries(&self, extra: &[kuku_proto::TrustedControllerEntry], now_ms: u64) -> bool {
        if extra.is_empty() {
            return false;
        }
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        let prev_len = guard.entries.len();
        guard.entries.retain(|e| now_ms < e.expires_at_ms);
        let mut changed = guard.entries.len() != prev_len;

        for candidate in extra {
            if now_ms >= candidate.expires_at_ms {
                continue;
            }
            let clean_pk = candidate.pubkey_hex.trim().to_ascii_lowercase();
            if clean_pk.len() != 64 || !clean_pk.chars().all(|c| c.is_ascii_hexdigit()) {
                continue;
            }
            if let Some(existing) = guard
                .entries
                .iter_mut()
                .find(|e| constant_time_eq_str(&e.pubkey_hex, &clean_pk))
            {
                if candidate.last_used_at_ms > existing.last_used_at_ms {
                    *existing = candidate.clone();
                    existing.pubkey_hex = clean_pk;
                    changed = true;
                }
            } else {
                if guard.entries.len() >= 64 {
                    guard.entries.sort_by_key(|e| e.last_used_at_ms);
                    guard.entries.remove(0);
                }
                let mut inserted = candidate.clone();
                inserted.pubkey_hex = clean_pk;
                guard.entries.push(inserted);
                changed = true;
            }
        }
        if changed {
            self.persist_locked(&mut guard, now_ms);
        }
        changed
    }

    pub fn clear_all(&self, now_ms: u64) -> usize {
        let Ok(mut guard) = self.inner.lock() else {
            return 0;
        };
        let n = guard.entries.len();
        if n > 0 {
            guard.entries.clear();
            self.persist_locked(&mut guard, now_ms);
        }
        n
    }
}

struct PinnedHostsSlot {
    initialized: bool,
    file_path: Option<std::path::PathBuf>,
    master_key: Option<[u8; 32]>,
    map: std::collections::HashMap<String, String>,
}

static GLOBAL_PINNED_HOSTS: std::sync::OnceLock<std::sync::RwLock<PinnedHostsSlot>> =
    std::sync::OnceLock::new();

fn pinned_hosts_slot() -> &'static std::sync::RwLock<PinnedHostsSlot> {
    GLOBAL_PINNED_HOSTS.get_or_init(|| {
        std::sync::RwLock::new(PinnedHostsSlot {
            initialized: false,
            file_path: None,
            master_key: None,
            map: std::collections::HashMap::new(),
        })
    })
}

fn with_active_pinned_hosts_slot<R>(
    f: impl FnOnce(&std::sync::RwLock<PinnedHostsSlot>) -> R,
) -> R {
    #[cfg(test)]
    if let Ok(scoped) = SCOPED_PINNED_HOSTS.try_with(std::sync::Arc::clone) {
        return f(&scoped);
    }
    f(pinned_hosts_slot())
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct ScopedControllerSandbox {
    pinned: std::sync::Arc<std::sync::RwLock<PinnedHostsSlot>>,
    keypair: ControllerIdentityKeypair,
}

#[cfg(test)]
impl ScopedControllerSandbox {
    pub(crate) fn from_dir(data_dir: &std::path::Path) -> Self {
        let keypair = ControllerIdentityKeypair::load_or_generate(data_dir)
            .unwrap_or_else(|_| ControllerIdentityKeypair::generate_ephemeral());
        let key_opt = load_or_create_local_vault_key(data_dir).ok();
        let file_path = data_dir.join("pinned_hosts.json");
        let loaded: std::collections::HashMap<String, String> = std::fs::read_to_string(&file_path)
            .ok()
            .and_then(|raw| {
                let t = raw.trim();
                if t.is_empty() {
                    None
                } else if is_sealed_secret_at_rest(t) {
                    let k = key_opt.as_ref()?;
                    let plain = open_secret_at_rest(k, t).ok()?;
                    serde_json::from_str(&plain).ok()
                } else {
                    serde_json::from_str(t).ok()
                }
            })
            .unwrap_or_default();
        let mut map = std::collections::HashMap::new();
        for (k, v) in loaded {
            if !k.trim().is_empty() && v.trim().len() == 64 {
                map.insert(k.trim().to_owned(), v.trim().to_ascii_lowercase());
            }
        }
        Self {
            keypair,
            pinned: std::sync::Arc::new(std::sync::RwLock::new(PinnedHostsSlot {
                initialized: true,
                file_path: Some(file_path),
                master_key: key_opt,
                map,
            })),
        }
    }

    pub(crate) async fn run<F: std::future::Future>(&self, fut: F) -> F::Output {
        SCOPED_CONTROLLER_ID
            .scope(
                self.keypair.clone(),
                SCOPED_PINNED_HOSTS.scope(std::sync::Arc::clone(&self.pinned), fut),
            )
            .await
    }
}

/// Initializes the persistent TOFU `Ed25519` host public-key pinning table (`<data_dir>/pinned_hosts.json`).
pub fn init_global_pinned_hosts(data_dir: &std::path::Path) {
    let key_opt = load_or_create_local_vault_key(data_dir).ok();
    let file_path = data_dir.join("pinned_hosts.json");
    let loaded: std::collections::HashMap<String, String> = std::fs::read_to_string(&file_path)
        .ok()
        .and_then(|raw| {
            let t = raw.trim();
            if t.is_empty() {
                None
            } else if is_sealed_secret_at_rest(t) {
                let k = key_opt.as_ref()?;
                let plain = open_secret_at_rest(k, t).ok()?;
                serde_json::from_str(&plain).ok()
            } else {
                serde_json::from_str(t).ok()
            }
        })
        .unwrap_or_default();
    if let Ok(mut g) = pinned_hosts_slot().write() {
        g.initialized = true;
        g.file_path = Some(file_path);
        g.master_key = key_opt;
        for (k, v) in loaded {
            if !k.trim().is_empty() && v.trim().len() == 64 {
                g.map.insert(k.trim().to_owned(), v.trim().to_ascii_lowercase());
            }
        }
    }
}

fn persist_pinned_hosts_locked(g: &PinnedHostsSlot) {
    let Some(ref path) = g.file_path else {
        return;
    };
    let Ok(json) = serde_json::to_string(&g.map) else {
        return;
    };
    if let Some(ref key) = g.master_key
        && let Ok(sealed) = seal_secret_at_rest(key, &json)
    {
        let _ = write_atomic_private_text(path, &sealed);
        return;
    }
    let _ = write_atomic_private_text(path, &json);
}

/// Machine-readable marker appended to TOFU key-change errors so controller UIs can offer an explicit,
/// user-confirmed "re-trust this host" action (`[HOST_KEY_CHANGED host=<id> old=<fp> new=<fp>]`).
pub const HOST_KEY_CHANGED_TAG: &str = "HOST_KEY_CHANGED";

/// Verifies `presented_pubkey_hex` against `expected_hint` (if any) AND against the local TOFU
/// `pinned_hosts.json` store (when initialized), pinning on first trust.
pub fn verify_or_pin_global_host_key(
    host_id: &str,
    presented_pubkey_hex: &str,
    expected_hint: Option<&str>,
) -> Result<(), String> {
    let clean_hid = host_id.trim();
    let clean_presented = presented_pubkey_hex.trim().to_ascii_lowercase();
    if clean_presented.len() != 64 || !clean_presented.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("HOST_IDENTITY_MISMATCH: 被控端未返回有效的 Ed25519 主机身份公钥".into());
    }
    if let Some(hint) = expected_hint.map(str::trim).filter(|s| !s.is_empty()) {
        let clean_hint = hint.to_ascii_lowercase();
        if clean_hint.len() == 64 && !constant_time_eq_str(&clean_presented, &clean_hint) {
            return Err(format!(
                "HOST_IDENTITY_MISMATCH: 被控设备公钥指纹不匹配（期望 {}，实际 {}），已自动阻断疑似中间人劫持连接！",
                ed25519_pubkey_fingerprint(&clean_hint),
                ed25519_pubkey_fingerprint(&clean_presented),
            ));
        }
    }
    if clean_hid.is_empty() {
        return Ok(());
    }
    with_active_pinned_hosts_slot(|slot| {
        if let Ok(g) = slot.read() {
            if !g.initialized {
                return Ok(());
            }
            if let Some(existing) = g.map.get(clean_hid) {
                if constant_time_eq_str(existing, &clean_presented) {
                    return Ok(());
                }
                let old_fp = ed25519_pubkey_fingerprint(existing);
                let new_fp = ed25519_pubkey_fingerprint(&clean_presented);
                return Err(format!(
                    "HOST_IDENTITY_MISMATCH: 设备 [{clean_hid}] 的本机公钥已发生异常变更（原指纹 {old_fp} -> 现指纹 {new_fp}），疑似遭受中间人攻击或重装系统！如需重新信任请先移除旧保存设备。 [{HOST_KEY_CHANGED_TAG} host={clean_hid} old={old_fp} new={new_fp}]",
                ));
            }
        }
        if let Ok(mut g) = slot.write()
            && g.initialized
        {
            if let Some(existing) = g.map.get(clean_hid) {
                if !constant_time_eq_str(existing, &clean_presented) {
                    return Err("HOST_IDENTITY_MISMATCH: 被控设备公钥指纹冲突，已阻断连接".into());
                }
                return Ok(());
            }
            g.map.insert(clean_hid.to_owned(), clean_presented);
            persist_pinned_hosts_locked(&g);
        }
        Ok(())
    })
}

/// Returns the locally pinned `Ed25519` public key hex for `host_id` if `init_global_pinned_hosts`
/// has been initialized and `host_id` is already pinned.
pub fn get_global_pinned_host_key(host_id: &str) -> Option<String> {
    let clean = host_id.trim();
    if clean.is_empty() {
        return None;
    }
    with_active_pinned_hosts_slot(|slot| {
        let g = slot.read().ok()?;
        if !g.initialized {
            return None;
        }
        g.map.get(clean).cloned()
    })
}

/// Removes a pinned host public key (invoked when the user explicitly deletes a saved bookmark or resets trust).
pub fn remove_global_pinned_host_key(host_id: &str) {
    let clean = host_id.trim();
    if clean.is_empty() {
        return;
    }
    with_active_pinned_hosts_slot(|slot| {
        if let Ok(mut g) = slot.write()
            && g.map.remove(clean).is_some()
        {
            persist_pinned_hosts_locked(&g);
        }
    });
}

/// Appends a scrubbed JSON-Lines security event to `<data_dir>/security_audit.jsonl` (`0600` on Unix,
/// rotating automatically at `2 MiB`).
pub fn append_security_audit_record(
    data_dir: &std::path::Path,
    event: &str,
    session_id: &str,
    detail: Option<&str>,
) {
    use std::io::Write;
    let ts_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let clean_detail = detail.map(|d| {
        let mut s: String = d.chars().filter(|c| !c.is_control()).take(260).collect();
        for marker in ["pin=", "password=", "token=", "secret=", "Bearer "] {
            if let Some(pos) = s.find(marker) {
                s.replace_range(pos + marker.len().., "[REDACTED]");
            }
        }
        s
    });
    let rec = kuku_proto::SecurityAuditRecord {
        ts_ms,
        event: event.trim().to_owned(),
        session_id: session_id.trim().to_owned(),
        detail: clean_detail,
    };
    let Ok(mut line) = serde_json::to_string(&rec) else {
        return;
    };
    line.push('\n');
    let _ = std::fs::create_dir_all(data_dir);
    let audit_path = data_dir.join("security_audit.jsonl");
    if let Ok(meta) = std::fs::metadata(&audit_path)
        && meta.len() >= 2 * 1024 * 1024
    {
        let _ = std::fs::rename(&audit_path, data_dir.join("security_audit.jsonl.1"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&audit_path)
        {
            let _ = f.write_all(line.as_bytes());
        }
    }
    #[cfg(not(unix))]
    {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&audit_path)
        {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

/// Reads the newest `limit` records (newest first) from `<data_dir>/security_audit.jsonl`.
pub fn read_recent_security_audit_records(
    data_dir: &std::path::Path,
    limit: usize,
) -> Vec<kuku_proto::SecurityAuditRecord> {
    let cap = limit.clamp(1, 500);
    let Ok(raw) = std::fs::read_to_string(data_dir.join("security_audit.jsonl")) else {
        return Vec::new();
    };
    let mut out: Vec<kuku_proto::SecurityAuditRecord> = raw
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<kuku_proto::SecurityAuditRecord>(l.trim()).ok())
        .take(cap)
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.ts_ms));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x25519_chacha20_e2ee_roundtrip_and_mitm_pin_binding_defense() {
        let (c_hs, c_init) = E2eeClientHandshake::start().unwrap();
        let (h_reply, mut h_rx, mut h_tx, h_tid) = accept_client_e2ee_init(&c_init).unwrap();
        let (mut c_tx, mut c_rx, c_tid) = c_hs.finish(&h_reply).unwrap();
        assert_eq!(c_tid, h_tid);

        let sealed = c_tx.seal(E2EE_INNER_TEXT, b"{\"method\":\"hello\"}").unwrap();
        assert_eq!(sealed[0], E2EE_SEALED_FRAME_MAGIC);
        let (op, plain) = h_rx.open(&sealed).unwrap();
        assert_eq!(op, E2EE_INNER_TEXT);
        assert_eq!(plain, b"{\"method\":\"hello\"}");

        // Replay of the exact same frame must be rejected by monotonic seq check
        assert!(h_rx.open(&sealed).is_err());

        // Tampered byte must be rejected by Poly1305 tag check
        let mut sealed2 = h_tx.seal(E2EE_INNER_BINARY, &[1, 2, 3, 4]).unwrap();
        let last = sealed2.len() - 1;
        sealed2[last] ^= 0x55;
        assert!(c_rx.open(&sealed2).is_err());

        // Valid PIN & formatted dynamic token proofs verify cleanly on the authentic transcript
        let pin_proof = compute_pin_channel_binding(&c_tid, "My-Pin-8899");
        assert!(verify_exact_pin_channel_binding(&h_tid, &pin_proof, "My-Pin-8899"));
        assert!(!verify_exact_pin_channel_binding(&h_tid, &pin_proof, "Wrong-Pin"));

        let tok_proof = compute_pin_channel_binding(&c_tid, "7f3-k9a");
        assert!(verify_dynamic_token_channel_binding(&h_tid, &tok_proof, "7F3K9A"));

        // Simulated active X25519 MITM relay: client<->mitm has tid_1, mitm<->host has tid_2 != tid_1.
        let (mitm_hs, mitm_init) = E2eeClientHandshake::start().unwrap();
        let (h2_reply, _, _, h2_tid) = accept_client_e2ee_init(&mitm_init).unwrap();
        let (_, _, mitm_tid) = mitm_hs.finish(&h2_reply).unwrap();
        assert_eq!(mitm_tid, h2_tid);
        assert_ne!(c_tid, h2_tid);
        assert!(
            !verify_exact_pin_channel_binding(&h2_tid, &pin_proof, "My-Pin-8899"),
            "active MITM relay forwarding client's proof onto second X25519 leg MUST fail!"
        );

        assert_eq!(
            derive_media_relay_ws_url("ws://198.51.100.42:17690/v1/relay/sess-123?role=controller&token=abc"),
            Some("ws://198.51.100.42:17690/v1/relay/sess-123__media?role=controller&token=abc".into())
        );
        assert_eq!(
            derive_media_relay_ws_url("ws://198.51.100.42:17690/v1/relay/sess-123__media?role=host"),
            None
        );
        let (cb, hb, mut m_tx, mut m_rx) = derive_media_channel_ciphers(&c_tid).unwrap();
        assert!(constant_time_eq_34(&cb, &cb));
        assert!(!constant_time_eq_34(&cb, &hb));
        let m_sealed = m_tx.seal(E2EE_INNER_BINARY, &[0x01, 0xaa, 0xbb]).unwrap();
        let (m_op, m_plain) = m_rx.open(&m_sealed).unwrap();
        assert_eq!(m_op, E2EE_INNER_BINARY);
        assert_eq!(m_plain, vec![0x01, 0xaa, 0xbb]);
    }

    #[test]
    fn e2ee_guards_nonce_exhaustion_key_reflection_zero_transcript_and_lane_bounds() {
        let (c_hs, c_init) = E2eeClientHandshake::start().unwrap();
        // Reflected client public key as host response (`[0x7E, 0x02, client_pub]`) must fail!
        let mut reflected = c_init;
        reflected[1] = E2EE_HANDSHAKE_HOST_ACCEPT;
        assert!(c_hs.finish(&reflected).is_err());

        // Sequence counter at `u64::MAX - 1` seals & opens its final frame, then exhausts cleanly at `u64::MAX`
        let (c_hs2, c_init2) = E2eeClientHandshake::start().unwrap();
        let (h_reply2, mut h_rx2, _, tid2) = accept_client_e2ee_init(&c_init2).unwrap();
        let (mut c_tx2, _, _) = c_hs2.finish(&h_reply2).unwrap();
        c_tx2.set_seq_for_test(u64::MAX - 1);
        h_rx2.set_seq_for_test(u64::MAX - 1);
        let last_frame = c_tx2.seal(E2EE_INNER_BINARY, &[0x42]).unwrap();
        let (_, opened) = h_rx2.open(&last_frame).unwrap();
        assert_eq!(opened, vec![0x42]);
        assert!(c_tx2.seal(E2EE_INNER_BINARY, &[0x43]).is_err());

        // All-zero transcript ID and out-of-range media lane (`>= 16`) must be rejected
        let zero_tid = [0u8; 32];
        assert!(compute_pin_channel_binding(&zero_tid, "123456").is_empty());
        assert!(!verify_exact_pin_channel_binding(
            &zero_tid,
            &"a".repeat(64),
            "123456",
        ));
        assert!(derive_media_lane_ciphers(&zero_tid, 0).is_err());
        assert!(derive_media_lane_ciphers(&tid2, 16).is_err());
        assert!(derive_media_lane_ciphers(&tid2, 15).is_ok());
    }

    #[test]
    fn weak_and_clear_direct_framing_interleaves_with_full_and_blocks_relay_or_input_injection() {
        let (c_hs, c_init) = E2eeClientHandshake::start().unwrap();
        let (h_reply, mut h_rx, mut h_tx, _) = accept_client_e2ee_init(&c_init).unwrap();
        let (mut c_tx, mut c_rx, _) = c_hs.finish(&h_reply).unwrap();

        // Relay-locked ciphers refuse to downgrade and reject 0x7D / 0x7C frames.
        c_tx.lock_relay_full_only();
        h_rx.lock_relay_full_only();
        assert!(c_tx
            .set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .is_err());
        assert!(is_relay_allowed_krp_ws_frame(&[E2EE_HANDSHAKE_MAGIC, 0x01]));
        assert!(is_relay_allowed_krp_ws_frame(&[E2EE_SEALED_FRAME_MAGIC, 0x00]));
        assert!(!is_relay_allowed_krp_ws_frame(&[KRP_WEAK_FRAME_MAGIC, 0x00]));
        assert!(!is_relay_allowed_krp_ws_frame(&[KRP_CLEAR_FRAME_MAGIC, 0x00]));

        // Direct H2C switched to Weak: 1500B video frame encrypts first 256B + raw tail, while
        // interleaved 0x7F control/tunnel frames share the monotonic sequence counter cleanly.
        h_tx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .unwrap();
        c_rx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .unwrap();

        let mut video_frame = vec![0xABu8; 1500];
        video_frame[0] = kuku_proto::OP_VIDEO_FRAME;
        video_frame[1..25].copy_from_slice(&[0x11; 24]);
        let weak_wire = h_tx.seal_bulk(E2EE_INNER_BINARY, &video_frame).unwrap();
        assert_eq!(weak_wire[0], KRP_WEAK_FRAME_MAGIC);
        // Prefix bytes [14..270] must be encrypted (not equal to plaintext), tail must be zero-copy clear.
        assert_ne!(&weak_wire[14..38], &video_frame[..24]);
        assert_eq!(&weak_wire[14 + 256 + 16..], &video_frame[256..]);

        let (op, opened, is_full) = c_rx.open_with_auth_tier(&weak_wire).unwrap();
        assert_eq!(op, E2EE_INNER_BINARY);
        assert!(!is_full);
        assert_eq!(opened, video_frame);

        // Interleaved Full 0x7F PTY terminal frame on the exact same stream advances seq cleanly!
        let pty_pkt = vec![kuku_proto::OP_TERM_DATA, 1, 2, 3, 4];
        let full_pty = h_tx.seal(E2EE_INNER_BINARY, &pty_pkt).unwrap();
        assert_eq!(full_pty[0], E2EE_SEALED_FRAME_MAGIC);
        let (_, opened_pty, pty_full) = c_rx.open_with_auth_tier(&full_pty).unwrap();
        assert!(pty_full);
        assert_eq!(opened_pty, pty_pkt);

        // Forging a non-media binary opcode (e.g., OP_TERM_DATA) inside >256B 0x7D or 0x7C MUST fail!
        let bad_pty_pkt = vec![kuku_proto::OP_TERM_DATA; 300];
        let bad_weak = h_tx.seal_bulk(E2EE_INNER_BINARY, &bad_pty_pkt).unwrap();
        assert_eq!(bad_weak[0], KRP_WEAK_FRAME_MAGIC);
        assert!(c_rx.open_with_auth_tier(&bad_weak).is_err());

        // Direct None (0x7C) mode roundtrip + rejects 0x7C when receiver is still in Weak/Full.
        let (c_hs2, c_init2) = E2eeClientHandshake::start().unwrap();
        let (h_reply2, _, mut h_tx2, _) = accept_client_e2ee_init(&c_init2).unwrap();
        let (_, mut c_rx2, _) = c_hs2.finish(&h_reply2).unwrap();
        h_tx2
            .set_direct_cipher_mode(kuku_proto::DirectCipherMode::None)
            .unwrap();
        let clear_wire = h_tx2.seal_bulk(E2EE_INNER_BINARY, &video_frame).unwrap();
        assert_eq!(clear_wire[0], KRP_CLEAR_FRAME_MAGIC);
        assert_eq!(clear_wire.len(), 10 + video_frame.len());
        // c_rx2 is still Full -> MUST reject 0x7C!
        assert!(c_rx2.open_with_auth_tier(&clear_wire).is_err());
        c_rx2
            .set_direct_cipher_mode(kuku_proto::DirectCipherMode::None)
            .unwrap();
        let (op2, opened2, is_full2) = c_rx2.open_with_auth_tier(&clear_wire).unwrap();
        assert_eq!(op2, E2EE_INNER_BINARY);
        assert!(!is_full2);
        assert_eq!(opened2, video_frame);
    }

    #[test]
    fn weak_and_clear_in_place_open_and_split_small_payload_upgrade() {
        let (c_hs, c_init) = E2eeClientHandshake::start().unwrap();
        let (h_reply, _, mut h_tx, _) = accept_client_e2ee_init(&c_init).unwrap();
        let (_, mut c_rx, _) = c_hs.finish(&h_reply).unwrap();

        h_tx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .unwrap();
        c_rx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .unwrap();

        // <= 256B bulk payload under Weak automatically upgrades to 0x7F Full AEAD (saves 4B header).
        let mut head_buf = [0u8; WEAK_SPLIT_HEAD_BUF_LEN];
        let mut scratch = Vec::new();
        let small_plain = [0x42u8; 200];
        let (h1, t1) = h_tx
            .seal_bulk_split(E2EE_INNER_BINARY, &small_plain, &mut head_buf, &mut scratch)
            .unwrap();
        assert_eq!(h1[0], E2EE_SEALED_FRAME_MAGIC);
        assert!(t1.is_empty());
        let mut wire1 = [h1, t1].concat();
        let (op1, plain1, is_full1) = c_rx.open_in_place_with_auth_tier(&mut wire1).unwrap();
        assert_eq!(op1, E2EE_INNER_BINARY);
        assert!(is_full1);
        assert_eq!(plain1, &small_plain[..]);

        // > 256B media payload under Weak uses split 0x7D + zero-copy raw tail and opens in place cleanly.
        let mut large_plain: Vec<u8> = (0..600u16).map(|i| (i & 0xFF) as u8).collect();
        large_plain[0] = kuku_proto::OP_VIDEO_FRAME;
        let (h2, t2) = h_tx
            .seal_bulk_split(E2EE_INNER_BINARY, &large_plain, &mut head_buf, &mut scratch)
            .unwrap();
        assert_eq!(h2[0], KRP_WEAK_FRAME_MAGIC);
        assert_eq!(t2.len(), large_plain.len() - WEAK_WS_PREFIX_MAX);
        let mut wire2 = [h2, t2].concat();
        let (op2, plain2, is_full2) = c_rx.open_in_place_with_auth_tier(&mut wire2).unwrap();
        assert_eq!(op2, E2EE_INNER_BINARY);
        assert!(!is_full2);
        assert_eq!(plain2, large_plain.as_slice());

        // Tampered AEAD prefix byte in 0x7D MUST fail WITHOUT advancing rx.seq.
        let seq_before = c_rx.seq;
        let bad_frame = h_tx.seal_bulk(E2EE_INNER_BINARY, &large_plain).unwrap();
        let mut corrupted = bad_frame.clone();
        corrupted[20] ^= 0x01;
        assert!(c_rx.open_in_place_with_auth_tier(&mut corrupted).is_err());
        assert_eq!(c_rx.seq, seq_before);

        // Next valid frame still opens with expected seq!
        let mut valid_wire = bad_frame;
        let (_, opened_valid, _) = c_rx.open_in_place_with_auth_tier(&mut valid_wire).unwrap();
        assert_eq!(opened_valid, large_plain.as_slice());

        // Also test Clear (0x7C) open_in_place_with_auth_tier roundtrip.
        h_tx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::None)
            .unwrap();
        c_rx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::None)
            .unwrap();
        let (h3, t3) = h_tx
            .seal_bulk_split(E2EE_INNER_BINARY, &large_plain, &mut head_buf, &mut scratch)
            .unwrap();
        assert_eq!(h3[0], KRP_CLEAR_FRAME_MAGIC);
        let mut wire3 = [h3, t3].concat();
        let (op3, plain3, is_full3) = c_rx.open_in_place_with_auth_tier(&mut wire3).unwrap();
        assert_eq!(op3, E2EE_INNER_BINARY);
        assert!(!is_full3);
        assert_eq!(plain3, large_plain.as_slice());

        // Malformed 0x7D inner_opcode (e.g. 0x09) MUST fail WITHOUT advancing rx.seq.
        h_tx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .unwrap();
        c_rx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .unwrap();
        let seq_before_bad_op = c_rx.seq;
        let mut bad_op_wire = h_tx.seal_bulk(0x09, &large_plain).unwrap();
        assert!(c_rx.open_in_place_with_auth_tier(&mut bad_op_wire).is_err());
        assert_eq!(c_rx.seq, seq_before_bad_op);
    }

    #[test]
    fn mic_uplink_frame_is_never_direct_bulk_media_and_requires_full_aead() {
        let mut mic_frame = vec![0u8; 320];
        mic_frame[0] = kuku_proto::OP_AUDIO_UPLINK_FRAME;
        assert!(
            !is_direct_bulk_media_binary(&mic_frame),
            "OP_AUDIO_UPLINK_FRAME must ALWAYS require 0x7F Full AEAD per docs/29 §2.5"
        );
        assert!(is_direct_bulk_media_binary(&[kuku_proto::OP_AUDIO_FRAME, 0]));

        let (c_hs, c_init) = E2eeClientHandshake::start().unwrap();
        let (h_reply, mut h_rx, _, _) = accept_client_e2ee_init(&c_init).unwrap();
        let (mut c_tx, _, _) = c_hs.finish(&h_reply).unwrap();

        // Even under Weak direct mode, attempting to send OP_AUDIO_UPLINK_FRAME inside 0x7D MUST fail.
        c_tx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .unwrap();
        h_rx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .unwrap();
        let weak_mic = c_tx.seal_bulk(E2EE_INNER_BINARY, &mic_frame).unwrap();
        assert!(h_rx.open_with_auth_tier(&weak_mic).is_err());

        // Under 0x7F Full AEAD (fresh handshake pair so rx seq matches 0) it succeeds cleanly.
        let (c_hs2, c_init2) = E2eeClientHandshake::start().unwrap();
        let (h_reply2, mut h_rx2, _, _) = accept_client_e2ee_init(&c_init2).unwrap();
        let (mut c_tx2, _, _) = c_hs2.finish(&h_reply2).unwrap();
        let full_mic = c_tx2.seal(E2EE_INNER_BINARY, &mic_frame).unwrap();
        assert_eq!(full_mic[0], E2EE_SEALED_FRAME_MAGIC);
        let (op, plain, is_full) = h_rx2.open_with_auth_tier(&full_mic).unwrap();
        assert_eq!(op, E2EE_INNER_BINARY);
        assert!(is_full);
        assert_eq!(plain, mic_frame);
    }

    #[test]
    fn open_full_in_place_accepts_0x7f_and_rejects_weak_or_clear() {
        let (c_hs, c_init) = E2eeClientHandshake::start().unwrap();
        let (h_reply, mut h_rx, _, _) = accept_client_e2ee_init(&c_init).unwrap();
        let (mut c_tx, _, _) = c_hs.finish(&h_reply).unwrap();

        let mut payload = vec![kuku_proto::OP_VIDEO_FRAME; 512];
        payload[1..5].copy_from_slice(&[1, 2, 3, 4]);

        // Weak (0x7D) and Clear (0x7C) must be rejected without advancing seq.
        c_tx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .unwrap();
        h_rx.set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .unwrap();
        let mut weak_wire = c_tx.seal_bulk(E2EE_INNER_BINARY, &payload).unwrap();
        assert_eq!(weak_wire[0], KRP_WEAK_FRAME_MAGIC);
        let seq_before = h_rx.seq;
        assert!(h_rx.open_full_in_place(&mut weak_wire).is_err());
        assert_eq!(h_rx.seq, seq_before);

        // Fresh pair for 0x7F in-place verification.
        let (c_hs2, c_init2) = E2eeClientHandshake::start().unwrap();
        let (h_reply2, mut h_rx2, _, _) = accept_client_e2ee_init(&c_init2).unwrap();
        let (mut c_tx2, _, _) = c_hs2.finish(&h_reply2).unwrap();
        let mut full_wire = c_tx2.seal(E2EE_INNER_BINARY, &payload).unwrap();
        let (op, plain) = h_rx2.open_full_in_place(&mut full_wire).unwrap();
        assert_eq!(op, E2EE_INNER_BINARY);
        assert_eq!(plain, payload.as_slice());
    }
}
