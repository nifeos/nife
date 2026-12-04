//! The X25519MLKEM768 hybrid: ML-KEM-768 against NIST's vectors, the share layout byte for byte
//! against the primitives it is built from, the refusals, and full TLS 1.3 handshakes between this
//! provider and a `rustls` server, with and without the hybrid on the server's side.

use std::sync::Arc;

use cryptography_provider::provider;
use ml_kem::kem::{Decapsulate as _, KeyExport as _};
use pki_types::pem::PemObject as _;
use pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName};
use rustls::client::ClientConnection;
use rustls::crypto::{CryptoProvider, SupportedKxGroup};
use rustls::server::ServerConnection;
use rustls::sign::{CertifiedKey, SigningKey, SingleCertAndKey};
use rustls::{
    ClientConfig, Connection, Error, HandshakeKind, NamedGroup, PeerMisbehaved, ProtocolVersion,
    RootCertStore, ServerConfig, SignatureAlgorithm, SignatureScheme,
};
use sha2::{Digest as _, Sha256};

const ENCAPSULATION_KEY_LENGTH: usize = 1184;
const CIPHERTEXT_LENGTH: usize = 1088;
const X25519_LENGTH: usize = 32;
const CLIENT_SHARE_LENGTH: usize = ENCAPSULATION_KEY_LENGTH + X25519_LENGTH;
const SERVER_SHARE_LENGTH: usize = CIPHERTEXT_LENGTH + X25519_LENGTH;

const INVALID_KEY_SHARE: Error = Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare);

fn hybrid() -> &'static dyn SupportedKxGroup {
    let group = provider().kx_groups[0];
    assert_eq!(group.name(), NamedGroup::X25519MLKEM768);
    group
}

fn hexadecimal(text: &str) -> Vec<u8> {
    assert!(text.len() % 2 == 0, "odd hexadecimal length");
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn sha256(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).to_vec()
}

#[test]
fn ml_kem_768_matches_the_nist_vectors() {
    let fixture = include_str!("fixtures/ml-kem-768-acvp.txt");
    let mut decapsulation_key = None;
    let (mut key_generations, mut encapsulations, mut decapsulations) = (0, 0, 0);
    for line in fixture.lines().filter(|line| !line.starts_with('#')) {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields[0] {
            "key-generation" => {
                let mut seed = hexadecimal(fields[2]);
                seed.extend(hexadecimal(fields[3]));
                let seed = ml_kem::Seed::try_from(seed.as_slice()).unwrap();
                let key = ml_kem::ml_kem_768::DecapsulationKey::from_seed(seed);
                let encapsulation_key = key.encapsulation_key().to_bytes();
                assert_eq!(
                    sha256(&encapsulation_key),
                    hexadecimal(fields[4]),
                    "{}",
                    fields[1]
                );
                #[allow(deprecated)]
                let expanded = ml_kem::ExpandedKeyEncoding::to_expanded_bytes(&key);
                assert_eq!(sha256(&expanded), hexadecimal(fields[5]), "{}", fields[1]);
                key_generations += 1;
            }
            "encapsulation" => {
                let key = ml_kem::Key::<ml_kem::ml_kem_768::EncapsulationKey>::try_from(
                    hexadecimal(fields[2]).as_slice(),
                )
                .unwrap();
                let key = ml_kem::ml_kem_768::EncapsulationKey::new(&key).unwrap();
                let message = ml_kem::B32::try_from(hexadecimal(fields[3]).as_slice()).unwrap();
                let (ciphertext, shared) = key.encapsulate_deterministic(&message);
                assert_eq!(sha256(&ciphertext), hexadecimal(fields[4]), "{}", fields[1]);
                assert_eq!(shared.as_slice(), hexadecimal(fields[5]), "{}", fields[1]);
                encapsulations += 1;
            }
            "decapsulation-key" => {
                let expanded = hexadecimal(fields[1]);
                #[allow(deprecated)]
                let key = <ml_kem::ml_kem_768::DecapsulationKey as ml_kem::ExpandedKeyEncoding>::from_expanded_bytes(
                    expanded.as_slice().try_into().unwrap(),
                )
                .unwrap();
                decapsulation_key = Some(key);
            }
            "decapsulation" => {
                let key = decapsulation_key.as_ref().unwrap();
                let ciphertext =
                    ml_kem::ml_kem_768::Ciphertext::try_from(hexadecimal(fields[2]).as_slice())
                        .unwrap();
                let shared = key.decapsulate(&ciphertext);
                assert_eq!(shared.as_slice(), hexadecimal(fields[3]), "{}", fields[1]);
                decapsulations += 1;
            }
            other => panic!("unknown record {other}"),
        }
    }
    assert_eq!(
        (key_generations, encapsulations, decapsulations),
        (5, 5, 10)
    );
}

/// The client's share is the encapsulation key then the X25519 share, and its secret is the
/// ML-KEM key then the X25519 secret: checked against a server built here from the primitives.
#[test]
fn the_client_share_and_secret_put_ml_kem_first() {
    let active = hybrid().start().unwrap();
    assert_eq!(active.group(), NamedGroup::X25519MLKEM768);
    let share = active.pub_key().to_vec();
    assert_eq!(share.len(), CLIENT_SHARE_LENGTH);
    let (component_group, component) = active.hybrid_component().unwrap();
    assert_eq!(component_group, NamedGroup::X25519);
    assert_eq!(component, &share[ENCAPSULATION_KEY_LENGTH..]);

    let encapsulation_key = ml_kem::Key::<ml_kem::ml_kem_768::EncapsulationKey>::try_from(
        &share[..ENCAPSULATION_KEY_LENGTH],
    )
    .unwrap();
    let encapsulation_key = ml_kem::ml_kem_768::EncapsulationKey::new(&encapsulation_key).unwrap();
    let (ciphertext, post_quantum) = encapsulation_key.encapsulate_deterministic(&[7; 32].into());
    let server_secret = x25519_dalek::StaticSecret::from([9; 32]);
    let client_public: [u8; 32] = share[ENCAPSULATION_KEY_LENGTH..].try_into().unwrap();
    let classical = server_secret.diffie_hellman(&client_public.into());

    let mut server_share = ciphertext.to_vec();
    server_share.extend_from_slice(x25519_dalek::PublicKey::from(&server_secret).as_bytes());
    let secret = active.complete(&server_share).unwrap();

    let mut expected = post_quantum.to_vec();
    expected.extend_from_slice(classical.as_bytes());
    assert_eq!(secret.secret_bytes(), expected);
}

/// The server's share is the ciphertext then its X25519 share, and its secret matches what a
/// client built here from the primitives derives.
#[test]
fn the_server_share_and_secret_put_ml_kem_first() {
    let decapsulation_key = ml_kem::ml_kem_768::DecapsulationKey::from_seed([3; 64].into());
    let client_secret = x25519_dalek::StaticSecret::from([5; 32]);
    let mut client_share = decapsulation_key.encapsulation_key().to_bytes().to_vec();
    client_share.extend_from_slice(x25519_dalek::PublicKey::from(&client_secret).as_bytes());

    let completed = hybrid().start_and_complete(&client_share).unwrap();
    assert_eq!(completed.group, NamedGroup::X25519MLKEM768);
    assert_eq!(completed.pub_key.len(), SERVER_SHARE_LENGTH);

    let ciphertext =
        ml_kem::ml_kem_768::Ciphertext::try_from(&completed.pub_key[..CIPHERTEXT_LENGTH]).unwrap();
    let server_public: [u8; 32] = completed.pub_key[CIPHERTEXT_LENGTH..].try_into().unwrap();
    let mut expected = decapsulation_key.decapsulate(&ciphertext).to_vec();
    expected.extend_from_slice(
        client_secret
            .diffie_hellman(&server_public.into())
            .as_bytes(),
    );
    assert_eq!(completed.secret.secret_bytes(), expected);
}

/// A server that picks X25519 from the client's two shares completes the hybrid's classical half.
#[test]
fn the_x25519_half_completes_on_its_own() {
    let active = hybrid().start().unwrap();
    let client_public: [u8; 32] = active.hybrid_component().unwrap().1.try_into().unwrap();
    let server_secret = x25519_dalek::StaticSecret::from([11; 32]);
    let expected = server_secret.diffie_hellman(&client_public.into());
    let secret = active
        .complete_hybrid_component(x25519_dalek::PublicKey::from(&server_secret).as_bytes())
        .unwrap();
    assert_eq!(secret.secret_bytes(), expected.as_bytes());
}

#[test]
fn shares_of_the_wrong_length_are_refused() {
    for length in [
        0,
        SERVER_SHARE_LENGTH - 1,
        SERVER_SHARE_LENGTH + 1,
        CLIENT_SHARE_LENGTH,
    ] {
        let active = hybrid().start().unwrap();
        assert_eq!(
            active.complete(&vec![1; length]).err(),
            Some(INVALID_KEY_SHARE),
            "{length}"
        );
    }
    for length in [
        0,
        CLIENT_SHARE_LENGTH - 1,
        CLIENT_SHARE_LENGTH + 1,
        SERVER_SHARE_LENGTH,
    ] {
        assert_eq!(
            hybrid().start_and_complete(&vec![1; length]).err(),
            Some(INVALID_KEY_SHARE),
            "{length}"
        );
    }
}

/// FIPS 203 section 7.2: every 12-bit coefficient of the encapsulation key must be below the
/// modulus 3329. All-ones bytes encode 4095.
#[test]
fn an_encapsulation_key_outside_the_modulus_is_refused() {
    let mut client_share = vec![0xff; ENCAPSULATION_KEY_LENGTH];
    client_share.extend_from_slice(
        x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from([5; 32])).as_bytes(),
    );
    assert_eq!(
        hybrid().start_and_complete(&client_share).err(),
        Some(INVALID_KEY_SHARE)
    );
}

/// RFC 8446 section 7.4.2: an X25519 share that yields the all-zero secret is refused, in either
/// half of the exchange.
#[test]
fn a_low_order_x25519_half_is_refused() {
    let decapsulation_key = ml_kem::ml_kem_768::DecapsulationKey::from_seed([3; 64].into());
    let mut client_share = decapsulation_key.encapsulation_key().to_bytes().to_vec();
    client_share.extend_from_slice(&[0; X25519_LENGTH]);
    assert_eq!(
        hybrid().start_and_complete(&client_share).err(),
        Some(INVALID_KEY_SHARE)
    );

    let active = hybrid().start().unwrap();
    let mut server_share = vec![0; CIPHERTEXT_LENGTH];
    server_share.extend_from_slice(&[0; X25519_LENGTH]);
    assert_eq!(
        active.complete(&server_share).err(),
        Some(INVALID_KEY_SHARE)
    );
}

#[test]
fn the_hybrid_is_for_tls_1_3_only() {
    assert!(hybrid().usable_for_version(ProtocolVersion::TLSv1_3));
    assert!(!hybrid().usable_for_version(ProtocolVersion::TLSv1_2));
    assert!(hybrid().ffdhe_group().is_none());
}

/// The hybrid comes first and never alone: X25519 follows it, so `rustls` sends an X25519 share
/// beside the hybrid one.
#[test]
fn the_hybrid_leads_and_x25519_follows() {
    let names: Vec<NamedGroup> = provider()
        .kx_groups
        .iter()
        .map(|group| group.name())
        .collect();
    assert_eq!(
        names,
        [
            NamedGroup::X25519MLKEM768,
            NamedGroup::X25519,
            NamedGroup::secp256r1
        ]
    );
}

// Full handshakes. The server is `rustls` with this provider's suites and the groups each test
// names, and a P-256 test certificate from `pinned_tls_client`'s fixtures; the client is this
// provider unchanged.

/// The test certificate's key, signing for the test server only: the provider itself holds no
/// private keys.
#[derive(Debug)]
struct TestSigningKey(p256::ecdsa::SigningKey);

impl SigningKey for TestSigningKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn rustls::sign::Signer>> {
        offered
            .contains(&SignatureScheme::ECDSA_NISTP256_SHA256)
            .then(|| Box::new(TestSigner(self.0.clone())) as Box<dyn rustls::sign::Signer>)
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::ECDSA
    }
}

#[derive(Debug)]
struct TestSigner(p256::ecdsa::SigningKey);

impl rustls::sign::Signer for TestSigner {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        use p256::ecdsa::signature::Signer as _;
        let signature: p256::ecdsa::DerSignature = self.0.sign(message);
        Ok(signature.as_bytes().to_vec())
    }

    fn scheme(&self) -> SignatureScheme {
        SignatureScheme::ECDSA_NISTP256_SHA256
    }
}

fn server_config(kx_groups: Vec<&'static dyn SupportedKxGroup>) -> Arc<ServerConfig> {
    use p256::pkcs8::DecodePrivateKey as _;
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(include_bytes!(
        "../../pinned_tls_client/fixtures/basalt-test-chain.pem"
    ))
    .collect::<Result<_, _>>()
    .unwrap();
    let key = PrivatePkcs8KeyDer::from_pem_slice(include_bytes!(
        "../../pinned_tls_client/fixtures/basalt-test-key.pem"
    ))
    .unwrap();
    let key = p256::ecdsa::SigningKey::from_pkcs8_der(key.secret_pkcs8_der()).unwrap();
    let certified = CertifiedKey::new(chain, Arc::new(TestSigningKey(key)));

    let provider = CryptoProvider {
        kx_groups,
        ..provider()
    };
    Arc::new(
        ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(SingleCertAndKey::from(certified))),
    )
}

fn client_config() -> Arc<ClientConfig> {
    client_config_with(provider())
}

fn client_config_with(provider: CryptoProvider) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(
            &include_bytes!("../../pinned_tls_client/fixtures/pinned-root.der")[..],
        ))
        .unwrap();
    Arc::new(
        ClientConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

/// Runs one handshake to the end and answers the group each side settled on and how.
fn handshake(
    server: &Arc<ServerConfig>,
    client: &Arc<ClientConfig>,
) -> (NamedGroup, NamedGroup, HandshakeKind) {
    let name = ServerName::try_from("basalt.test").unwrap();
    let mut client = Connection::Client(ClientConnection::new(client.clone(), name).unwrap());
    let mut server = Connection::Server(ServerConnection::new(server.clone()).unwrap());
    while client.is_handshaking() || server.is_handshaking() {
        pump(&mut client, &mut server);
        pump(&mut server, &mut client);
    }
    (
        client.negotiated_key_exchange_group().unwrap().name(),
        server.negotiated_key_exchange_group().unwrap().name(),
        client.handshake_kind().unwrap(),
    )
}

/// Moves every pending TLS record from one side to the other.
fn pump(from: &mut Connection, to: &mut Connection) {
    let mut buffer = Vec::new();
    while from.wants_write() {
        from.write_tls(&mut buffer).unwrap();
    }
    let mut reader = buffer.as_slice();
    while !reader.is_empty() {
        to.read_tls(&mut reader).unwrap();
    }
    to.process_new_packets().unwrap();
}

/// A server that has the hybrid takes it in one round trip.
#[test]
fn a_server_with_the_hybrid_negotiates_it() {
    let server = server_config(provider().kx_groups);
    assert_eq!(
        handshake(&server, &client_config()),
        (
            NamedGroup::X25519MLKEM768,
            NamedGroup::X25519MLKEM768,
            HandshakeKind::Full
        )
    );
}

/// A server without the hybrid takes the X25519 share sent beside it, still in one round trip.
#[test]
fn a_server_without_the_hybrid_falls_back_to_x25519() {
    let x25519 = provider().kx_groups[1];
    let server = server_config(vec![x25519]);
    assert_eq!(
        handshake(&server, &client_config()),
        (NamedGroup::X25519, NamedGroup::X25519, HandshakeKind::Full)
    );
}

/// A server with only P-256 asks for it with a `HelloRetryRequest`, as before the hybrid.
#[test]
fn a_server_with_only_p256_asks_again() {
    let p256 = provider().kx_groups[2];
    let server = server_config(vec![p256]);
    assert_eq!(
        handshake(&server, &client_config()),
        (
            NamedGroup::secp256r1,
            NamedGroup::secp256r1,
            HandshakeKind::FullWithHelloRetryRequest
        )
    );
}

/// The handshake's cost, both sides in this process: a client and server that agree on the
/// hybrid, the same client against a server with X25519 alone (the client still generates its
/// ML-KEM key), and a client without the hybrid against that server. Run with
/// `cargo test --release --test hybrid_key_exchange -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn handshake_time() {
    const ROUNDS: u32 = 500;
    let x25519 = provider().kx_groups[1];
    let without_hybrid = CryptoProvider {
        kx_groups: provider().kx_groups[1..].to_vec(),
        ..provider()
    };
    for (label, server, client) in [
        (
            "hybrid client, hybrid server",
            server_config(provider().kx_groups),
            client_config(),
        ),
        (
            "hybrid client, X25519 server",
            server_config(vec![x25519]),
            client_config(),
        ),
        (
            "X25519 client, X25519 server",
            server_config(vec![x25519]),
            client_config_with(without_hybrid),
        ),
    ] {
        handshake(&server, &client);
        let start = std::time::Instant::now();
        for _ in 0..ROUNDS {
            handshake(&server, &client);
        }
        println!(
            "{label}: {:?} a handshake, mean of {ROUNDS}",
            start.elapsed() / ROUNDS
        );
    }
    // What a client pays to offer the hybrid beside X25519: one ML-KEM-768 key pair, made in
    // `start`, which it makes even when the server then takes X25519.
    for (label, group) in [
        ("hybrid start", provider().kx_groups[0]),
        ("X25519 start", x25519),
    ] {
        let start = std::time::Instant::now();
        for _ in 0..ROUNDS {
            drop(group.start().unwrap());
        }
        println!(
            "{label}: {:?} a key share, mean of {ROUNDS}",
            start.elapsed() / ROUNDS
        );
    }
}
