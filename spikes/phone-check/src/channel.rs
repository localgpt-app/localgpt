//! The spike's own first cut of design 8.4: Noise `IK_25519_AESGCM_SHA256`
//! through `snow`, no I/O.
//!
//! - Message 1, phone to computer (`e, es, s, ss`), no payload; message 2,
//!   computer to phone (`e, ee, se`), no payload. A computer whose key is
//!   not the pinned one cannot read message 1, and closes the WebSocket with
//!   [`CLOSE_HANDSHAKE_FAILED`].
//! - After the handshake each WebSocket binary message is one Noise message,
//!   whose plaintext is one flag byte (0: the last piece, 1: more follow) and
//!   up to [`MAX_PIECE`] bytes of JSON. Any other flag, a message reassembled
//!   past the side's limit, or any failure to open breaks the session: the
//!   caller closes the socket, and nothing is retried on it.
//! - `snow`'s counters are strict, so a dropped, repeated, reordered or
//!   reflected message fails to open.

use sha2::{Digest, Sha256};
use snow::{Builder, HandshakeState, TransportState};

/// The pattern and suite: the rooms design's, so one channel serves both.
pub const PATTERN: &str = "Noise_IK_25519_AESGCM_SHA256";
/// The version, the service and the transport.
pub const PROLOGUE: &[u8] = b"localgpt-remote/1 direct";
/// The WebSocket close code for a first message the computer cannot read.
pub const CLOSE_HANDSHAKE_FAILED: u16 = 4001;
pub const CLOSE_REASON: &str = "handshake failed";
/// Noise's largest message.
pub const MAX_NOISE: usize = 65535;
/// AES-GCM's tag.
const TAG: usize = 16;
/// The JSON a piece carries: a Noise message less the tag and the flag.
pub const MAX_PIECE: usize = MAX_NOISE - TAG - 1;
/// What a device may send in one message (today's listener's limit).
pub const MAX_FROM_PHONE: usize = 1 << 20;
/// What the phone accepts from the computer in one message.
pub const MAX_FROM_COMPUTER: usize = 16 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelError {
    /// The handshake could not be read or written.
    Handshake,
    /// A message failed to open: altered, replayed, reordered or reflected.
    Open,
    /// A piece's flag was neither 0 nor 1, or a piece was empty.
    Flag,
    /// A message reassembled past this side's limit.
    TooLarge,
    /// The session already failed once.
    Broken,
}

impl std::fmt::Display for ChannelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Handshake => "handshake failed",
            Self::Open => "a message failed to open",
            Self::Flag => "a piece had a bad flag",
            Self::TooLarge => "a message was too large",
            Self::Broken => "the session had already failed",
        })
    }
}

impl std::error::Error for ChannelError {}

/// An X25519 key pair.
#[derive(Clone)]
pub struct Keypair {
    pub private: [u8; 32],
    pub public: [u8; 32],
}

impl std::fmt::Debug for Keypair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the private half, not even in a debug print.
        write!(f, "Keypair({})", short_key(&self.public))
    }
}

fn builder() -> Builder<'static> {
    Builder::new(PATTERN.parse().expect("a known pattern"))
}

impl Keypair {
    pub fn generate() -> Self {
        let pair = builder()
            .generate_keypair()
            .expect("the system's randomness");
        Self::from_private(pair.private.as_slice().try_into().expect("32 bytes"))
    }

    /// The pair for a private key read back from storage.
    pub fn from_private(private: [u8; 32]) -> Self {
        let public = public_of(&private);
        Self { private, public }
    }
}

/// The public half of an X25519 private key, computed by `snow`'s own
/// curve, so this crate takes no curve crate of its own.
fn public_of(private: &[u8; 32]) -> [u8; 32] {
    use snow::params::DHChoice;
    use snow::resolvers::{CryptoResolver, DefaultResolver};
    let mut dh = DefaultResolver
        .resolve_dh(&DHChoice::Curve25519)
        .expect("curve25519 is built in");
    dh.set(private);
    dh.pubkey().try_into().expect("32 bytes")
}

/// The short form of a public key: the first four bytes of its SHA-256,
/// as "ab12 cd34" (design 8.3).
pub fn short_key(public: &[u8; 32]) -> String {
    let hash = Sha256::digest(public);
    format!(
        "{:02x}{:02x} {:02x}{:02x}",
        hash[0], hash[1], hash[2], hash[3]
    )
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != 2 * N || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, cell) in out.iter_mut().enumerate() {
        *cell = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

/// The phone's half of a handshake in progress.
pub struct Initiator {
    state: HandshakeState,
}

impl Initiator {
    /// Starts a handshake to the pinned computer key; returns message 1.
    pub fn start(local: &Keypair, pinned: &[u8; 32]) -> Result<(Self, Vec<u8>), ChannelError> {
        Self::start_with(local, pinned, None)
    }

    /// As [`Initiator::start`], with a fixed ephemeral key: for the
    /// checked-in transcript only.
    #[doc(hidden)]
    pub fn start_with(
        local: &Keypair,
        pinned: &[u8; 32],
        ephemeral: Option<&[u8; 32]>,
    ) -> Result<(Self, Vec<u8>), ChannelError> {
        let mut b = builder()
            .prologue(PROLOGUE)
            .and_then(|b| b.local_private_key(&local.private))
            .and_then(|b| b.remote_public_key(pinned))
            .map_err(|_| ChannelError::Handshake)?;
        if let Some(e) = ephemeral {
            b = b.fixed_ephemeral_key_for_testing_only(e);
        }
        let mut state = b.build_initiator().map_err(|_| ChannelError::Handshake)?;
        let mut msg = vec![0u8; MAX_NOISE];
        let n = state
            .write_message(&[], &mut msg)
            .map_err(|_| ChannelError::Handshake)?;
        msg.truncate(n);
        Ok((Self { state }, msg))
    }

    /// Reads message 2. A failure is a strike: the caller closes and never
    /// reuses this state.
    pub fn finish(mut self, msg2: &[u8]) -> Result<Session, ChannelError> {
        let mut payload = vec![0u8; MAX_NOISE];
        self.state
            .read_message(msg2, &mut payload)
            .map_err(|_| ChannelError::Handshake)?;
        if !self.state.is_handshake_finished() {
            return Err(ChannelError::Handshake);
        }
        Session::new(self.state, MAX_FROM_COMPUTER)
    }
}

/// The computer's half: reads message 1 with its own key and answers with
/// message 2. A failure means "close with 4001".
pub fn respond(local: &Keypair, msg1: &[u8]) -> Result<(Session, Vec<u8>), ChannelError> {
    respond_with(local, msg1, None)
}

#[doc(hidden)]
pub fn respond_with(
    local: &Keypair,
    msg1: &[u8],
    ephemeral: Option<&[u8; 32]>,
) -> Result<(Session, Vec<u8>), ChannelError> {
    if msg1.len() > MAX_NOISE {
        return Err(ChannelError::Handshake);
    }
    let mut b = builder()
        .prologue(PROLOGUE)
        .and_then(|b| b.local_private_key(&local.private))
        .map_err(|_| ChannelError::Handshake)?;
    if let Some(e) = ephemeral {
        b = b.fixed_ephemeral_key_for_testing_only(e);
    }
    let mut state = b.build_responder().map_err(|_| ChannelError::Handshake)?;
    let mut payload = vec![0u8; MAX_NOISE];
    state
        .read_message(msg1, &mut payload)
        .map_err(|_| ChannelError::Handshake)?;
    let mut msg2 = vec![0u8; MAX_NOISE];
    let n = state
        .write_message(&[], &mut msg2)
        .map_err(|_| ChannelError::Handshake)?;
    msg2.truncate(n);
    Ok((Session::new(state, MAX_FROM_PHONE)?, msg2))
}

/// An open channel: one owner, which seals what it writes and opens what it
/// reads, between reads.
pub struct Session {
    transport: TransportState,
    remote: [u8; 32],
    inbound: Vec<u8>,
    limit: usize,
    broken: bool,
}

impl Session {
    fn new(state: HandshakeState, limit: usize) -> Result<Self, ChannelError> {
        let remote: [u8; 32] = state
            .get_remote_static()
            .and_then(|k| k.try_into().ok())
            .ok_or(ChannelError::Handshake)?;
        let transport = state
            .into_transport_mode()
            .map_err(|_| ChannelError::Handshake)?;
        Ok(Self {
            transport,
            remote,
            inbound: Vec::new(),
            limit,
            broken: false,
        })
    }

    /// The other side's static public key, as the handshake proved it.
    pub fn remote_static(&self) -> [u8; 32] {
        self.remote
    }

    /// Lowers the limit on what is accepted (tests).
    #[doc(hidden)]
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
    }

    /// One message, cut into pieces, each sealed: one WebSocket message each.
    pub fn seal(&mut self, message: &[u8]) -> Result<Vec<Vec<u8>>, ChannelError> {
        if self.broken {
            return Err(ChannelError::Broken);
        }
        let mut pieces = Vec::new();
        let mut chunks = message.chunks(MAX_PIECE).peekable();
        if chunks.peek().is_none() {
            return self.seal_piece(&[0]).map(|p| vec![p]);
        }
        while let Some(chunk) = chunks.next() {
            let mut plain = Vec::with_capacity(chunk.len() + 1);
            plain.push(u8::from(chunks.peek().is_some()));
            plain.extend_from_slice(chunk);
            pieces.push(self.seal_piece(&plain)?);
        }
        Ok(pieces)
    }

    fn seal_piece(&mut self, plain: &[u8]) -> Result<Vec<u8>, ChannelError> {
        let mut out = vec![0u8; plain.len() + TAG];
        match self.transport.write_message(plain, &mut out) {
            Ok(n) => {
                out.truncate(n);
                Ok(out)
            }
            Err(_) => {
                self.broken = true;
                Err(ChannelError::Broken)
            }
        }
    }

    /// Opens one piece; `Some(message)` when it was the last of a message.
    /// Any error breaks the session for good.
    pub fn open(&mut self, piece: &[u8]) -> Result<Option<Vec<u8>>, ChannelError> {
        let result = self.open_inner(piece);
        if result.is_err() {
            self.broken = true;
            self.inbound.clear();
        }
        result
    }

    fn open_inner(&mut self, piece: &[u8]) -> Result<Option<Vec<u8>>, ChannelError> {
        if self.broken {
            return Err(ChannelError::Broken);
        }
        if piece.len() > MAX_NOISE || piece.len() < TAG {
            return Err(ChannelError::Open);
        }
        let mut plain = vec![0u8; piece.len()];
        let n = self
            .transport
            .read_message(piece, &mut plain)
            .map_err(|_| ChannelError::Open)?;
        let (flag, body) = plain[..n].split_first().ok_or(ChannelError::Flag)?;
        if self.inbound.len() + body.len() > self.limit {
            return Err(ChannelError::TooLarge);
        }
        self.inbound.extend_from_slice(body);
        match flag {
            0 => Ok(Some(std::mem::take(&mut self.inbound))),
            1 => Ok(None),
            _ => Err(ChannelError::Flag),
        }
    }

    /// Seals a raw plaintext piece with any flag (tests of the flag rule).
    #[doc(hidden)]
    pub fn seal_raw(&mut self, plain: &[u8]) -> Result<Vec<u8>, ChannelError> {
        self.seal_piece(plain)
    }
}
