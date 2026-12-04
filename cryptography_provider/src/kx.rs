//! Key exchange: the X25519MLKEM768 hybrid, X25519 and NIST P-256, behind `rustls`'
//! `SupportedKxGroup`.
//!
//! The hybrid pairs ML-KEM-768 (FIPS 203) with X25519, so a recorded session stays secret unless an
//! attacker breaks both: a quantum computer that breaks X25519 still faces ML-KEM, and a flaw in the
//! younger lattice scheme still faces X25519. The provider offers it first and never alone, because
//! most servers do not speak it yet. The two classical groups stay because TLS 1.3 lets the server
//! choose, and a client offering only one fails against a peer configured for another. `github.com`'s chain is ECDSA P-256 throughout
//! (nifeos/record:notes/cryptography-provider.md), and X25519 is what almost every modern server prefers for the
//! exchange. The ephemeral secret comes from the primitive crate, not `rustls`' `SecureRandom`, as
//! `rustls` documents ("it is assumed that the cryptography library provides for this itself"). Both
//! draw through `getrandom`'s `SysRng`, which on nife is `entropy_backend` and the entropy service.
//! `UnwrapErr` panics on a failing source, which is what `OsRng` did here before: these crates take
//! an infallible generator and have no error to return.

use alloc::boxed::Box;
use alloc::vec::Vec;

use getrandom::SysRng;
use getrandom::rand_core::UnwrapErr;
use ml_kem::{Decapsulate as _, Encapsulate as _, Generate as _, KeyExport as _};
use p256::elliptic_curve::zeroize::Zeroize;
use rustls::crypto::{ActiveKeyExchange, CompletedKeyExchange, SharedSecret, SupportedKxGroup};
use rustls::{Error, NamedGroup, PeerMisbehaved, ProtocolVersion};

/// The refusal every malformed share in this module returns.
const INVALID_KEY_SHARE: Error = Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare);

/// An X25519 share's length, RFC 7748 section 5.
pub(crate) const X25519_SHARE_LENGTH: usize = 32;

/// An ML-KEM-768 encapsulation key's length, 384k + 32 with k = 3 (FIPS 203 section 8): the
/// post-quantum half of the client's hybrid share.
pub(crate) const ML_KEM_768_ENCAPSULATION_KEY_LENGTH: usize = 1184;

/// An ML-KEM-768 ciphertext's length, 32(d_u k + d_v) with d_u = 10, d_v = 4 and k = 3 (FIPS 203
/// section 8): the post-quantum half of the server's hybrid share.
pub(crate) const ML_KEM_768_CIPHERTEXT_LENGTH: usize = 1088;

/// The X25519MLKEM768 hybrid, `NamedGroup` 0x11EC (draft-ietf-tls-ecdhe-mlkem section 3).
///
/// Every share and the secret put ML-KEM first and X25519 second: the client sends the 1184-byte
/// encapsulation key then its 32-byte X25519 share, the server answers with the 1088-byte
/// ciphertext then its X25519 share, and the shared secret is the 32-byte ML-KEM key then the
/// 32-byte X25519 secret. This order is the draft's, and it differs from its sibling
/// SecP256r1MLKEM768, which puts the classical half first.
///
/// TLS 1.3 only: the draft defines no TLS 1.2 use. It refuses a share of the wrong length, an
/// encapsulation key that fails FIPS 203 section 7.2's modulus check, and an X25519 share that
/// yields an all-zero secret.
///
/// Name: provisional. It spells the IANA group name in Rust's type case, beside [`X25519`] and
/// [`P256`]; it is private to this crate.
#[doc(alias = "X25519MLKEM768")]
#[derive(Debug)]
pub struct X25519MlKem768;

/// X25519, RFC 7748.
#[derive(Debug)]
pub struct X25519;

/// NIST P-256, in TLS's `secp256r1` spelling.
#[derive(Debug)]
pub struct P256;

impl SupportedKxGroup for X25519 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        Ok(Box::new(ActiveX25519::start()))
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519
    }

    fn ffdhe_group(&self) -> Option<rustls::ffdhe_groups::FfdheGroup<'static>> {
        // Answered directly rather than left to the default, which `rustls` documents as
        // "extremely linker-unfriendly": its default walks a table of every finite-field group,
        // none of which this provider offers.
        None
    }
}

impl SupportedKxGroup for P256 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let secret = p256::ecdh::EphemeralSecret::generate_from_rng(&mut UnwrapErr(SysRng));
        let public = p256::Sec1Point::from(secret.public_key());
        Ok(Box::new(ActiveP256 {
            secret,
            public: public.as_bytes().to_vec(),
        }))
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::secp256r1
    }

    fn ffdhe_group(&self) -> Option<rustls::ffdhe_groups::FfdheGroup<'static>> {
        None
    }
}

impl SupportedKxGroup for X25519MlKem768 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let decapsulation_key =
            ml_kem::ml_kem_768::DecapsulationKey::generate_from_rng(&mut UnwrapErr(SysRng));
        let classical = ActiveX25519::start();
        let mut share =
            Vec::with_capacity(ML_KEM_768_ENCAPSULATION_KEY_LENGTH + X25519_SHARE_LENGTH);
        share.extend_from_slice(&decapsulation_key.encapsulation_key().to_bytes());
        share.extend_from_slice(&classical.public);
        Ok(Box::new(ActiveX25519MlKem768 {
            decapsulation_key,
            classical,
            share,
        }))
    }

    /// The server's side: encapsulate to the client's key and answer with the ciphertext.
    ///
    /// A key encapsulation mechanism's reply depends on the client's share, so the default
    /// `start` then `complete` cannot express it.
    fn start_and_complete(&self, client_share: &[u8]) -> Result<CompletedKeyExchange, Error> {
        if client_share.len() != ML_KEM_768_ENCAPSULATION_KEY_LENGTH + X25519_SHARE_LENGTH {
            return Err(INVALID_KEY_SHARE);
        }
        let (encapsulation_key, classical_share) =
            client_share.split_at(ML_KEM_768_ENCAPSULATION_KEY_LENGTH);
        let encapsulation_key =
            ml_kem::Key::<ml_kem::ml_kem_768::EncapsulationKey>::try_from(encapsulation_key)
                .map_err(|_| INVALID_KEY_SHARE)?;
        // `new` runs FIPS 203 section 7.2's modulus check, which the draft requires of a server.
        let encapsulation_key = ml_kem::ml_kem_768::EncapsulationKey::new(&encapsulation_key)
            .map_err(|_| INVALID_KEY_SHARE)?;
        // X25519 first, because it is the half that can still refuse (a low-order share): once
        // ML-KEM's key exists, nothing returns before `join` wipes it.
        let classical = ActiveX25519::start();
        let classical_public = classical.public.clone();
        let classical = Box::new(classical).complete(classical_share)?;
        let (ciphertext, mut post_quantum) =
            encapsulation_key.encapsulate_with_rng(&mut UnwrapErr(SysRng));

        let mut share = Vec::with_capacity(ML_KEM_768_CIPHERTEXT_LENGTH + X25519_SHARE_LENGTH);
        share.extend_from_slice(&ciphertext);
        share.extend_from_slice(&classical_public);
        Ok(CompletedKeyExchange {
            group: NamedGroup::X25519MLKEM768,
            pub_key: share,
            secret: join(&mut post_quantum, classical.secret_bytes()),
        })
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }

    fn ffdhe_group(&self) -> Option<rustls::ffdhe_groups::FfdheGroup<'static>> {
        None
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

/// The hybrid secret, ML-KEM's key then X25519's, built in one allocation that `SharedSecret`
/// takes and wipes on drop. ML-KEM's key is a plain `Copy` array, so this wipes it where the
/// caller holds it. That is best effort: the compiler may leave copies of it in registers or in
/// stack slots this cannot reach.
fn join<K: AsRef<[u8]> + Zeroize>(post_quantum: &mut K, classical: &[u8]) -> SharedSecret {
    let mut secret = Vec::with_capacity(post_quantum.as_ref().len() + classical.len());
    secret.extend_from_slice(post_quantum.as_ref());
    secret.extend_from_slice(classical);
    post_quantum.zeroize();
    SharedSecret::from(secret)
}

struct ActiveX25519MlKem768 {
    decapsulation_key: ml_kem::ml_kem_768::DecapsulationKey,
    classical: ActiveX25519,
    share: Vec<u8>,
}

impl ActiveKeyExchange for ActiveX25519MlKem768 {
    fn complete(self: Box<Self>, server_share: &[u8]) -> Result<SharedSecret, Error> {
        if server_share.len() != ML_KEM_768_CIPHERTEXT_LENGTH + X25519_SHARE_LENGTH {
            return Err(INVALID_KEY_SHARE);
        }
        let (ciphertext, classical_share) = server_share.split_at(ML_KEM_768_CIPHERTEXT_LENGTH);
        let ciphertext =
            ml_kem::ml_kem_768::Ciphertext::try_from(ciphertext).map_err(|_| INVALID_KEY_SHARE)?;
        // Decapsulation never fails: a ciphertext that does not re-encrypt yields FIPS 203's
        // implicit-rejection key, so a tampered share ends at the Finished check, not here.
        // X25519 first, so nothing returns between decapsulation and `join`'s wipe.
        let classical = Box::new(self.classical).complete(classical_share)?;
        let mut post_quantum = self.decapsulation_key.decapsulate(&ciphertext);
        Ok(join(&mut post_quantum, classical.secret_bytes()))
    }

    /// The X25519 half, which `rustls` also sends as a key share of its own, so a server without
    /// the hybrid picks X25519 with no `HelloRetryRequest`. The draft's section 3 permits the
    /// reuse.
    fn hybrid_component(&self) -> Option<(NamedGroup, &[u8])> {
        Some((NamedGroup::X25519, &self.classical.public))
    }

    fn complete_hybrid_component(
        self: Box<Self>,
        server_share: &[u8],
    ) -> Result<SharedSecret, Error> {
        Box::new(self.classical).complete(server_share)
    }

    fn pub_key(&self) -> &[u8] {
        &self.share
    }

    fn ffdhe_group(&self) -> Option<rustls::ffdhe_groups::FfdheGroup<'static>> {
        None
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }
}

struct ActiveX25519 {
    secret: x25519_dalek::EphemeralSecret,
    public: Vec<u8>,
}

impl ActiveX25519 {
    /// A fresh ephemeral secret and its public share.
    fn start() -> Self {
        let secret = x25519_dalek::EphemeralSecret::random_from_rng(&mut UnwrapErr(SysRng));
        let public = x25519_dalek::PublicKey::from(&secret);
        Self {
            secret,
            public: public.as_bytes().to_vec(),
        }
    }
}

impl ActiveKeyExchange for ActiveX25519 {
    fn complete(self: Box<Self>, peer: &[u8]) -> Result<SharedSecret, Error> {
        // **The length check is ours to make.** `x25519_dalek::PublicKey` is built from a fixed
        // array, so a peer share of the wrong length would otherwise panic on the conversion
        // rather than end the handshake. A peer that sends 31 bytes is misbehaving, and saying so
        // is the difference between a rejected connection and a dead process.
        let peer: [u8; X25519_SHARE_LENGTH] = peer.try_into().map_err(|_| INVALID_KEY_SHARE)?;
        let shared = self
            .secret
            .diffie_hellman(&x25519_dalek::PublicKey::from(peer));

        // **A contributory-behaviour check, which RFC 8446 section 7.4.2 requires for X25519.**
        // An all-zero shared secret means the peer sent a low-order point, and the specification
        // says to abort rather than continue with a secret an attacker chose.
        if !shared.was_contributory() {
            return Err(INVALID_KEY_SHARE);
        }
        Ok(SharedSecret::from(shared.as_bytes().as_slice()))
    }

    fn pub_key(&self) -> &[u8] {
        &self.public
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519
    }
}

struct ActiveP256 {
    secret: p256::ecdh::EphemeralSecret,
    public: Vec<u8>,
}

impl ActiveKeyExchange for ActiveP256 {
    fn complete(self: Box<Self>, peer: &[u8]) -> Result<SharedSecret, Error> {
        // `from_sec1_bytes` rejects a point that is not on the curve and rejects the point at
        // infinity, which is the check RFC 8446 section 4.2.8.2 asks for and the reason nothing
        // here validates coordinates by hand.
        let peer = p256::PublicKey::from_sec1_bytes(peer).map_err(|_| INVALID_KEY_SHARE)?;
        let shared = self.secret.diffie_hellman(&peer);
        Ok(SharedSecret::from(shared.raw_secret_bytes().as_slice()))
    }

    fn pub_key(&self) -> &[u8] {
        &self.public
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::secp256r1
    }
}
