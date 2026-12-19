//! **Published test vectors, run on nife, through the crates a `rustls` crypto provider is made
//! of**, for milestone 442 (a crypto provider `rustls` can use on all three bare-metal targets).
//!
//! `script/crypto-probes` measures that the provider builds and links; this measures that it
//! computes the right number here. On `x86_64-unknown-nife` (`+soft-float`, no SSE) `sha2`,
//! `polyval`, `poly1305` and `curve25519-dalek` run their portable fallbacks, and the `getrandom`
//! draw is the end-to-end exercise of `entropy_backend`'s `getrandom` 0.4 hook. Every expected
//! value is transcribed from the specification named beside it. **If a vector fails, do not adjust
//! the vector**: check the transcription, or the implementation is wrong on this target.
//! nifeos/record:notes/cryptography-provider.md ("What runs, as opposed to what builds") has the table.

//! # BUGS
//! - **No TLS handshake, no network, no ECDSA or RSA vector**: only the two pinned chains verify,
//!   and the hybrid runs as a bare exchange. The provider's host tests run the full handshake.
//! - **Expiry is never exercised**: the chains verify at `CAPTURED_AT`, not at "now".
//! - **CPU feature detection and `x86_64-unknown-nife` disagree, silently**: `chacha20` ran AVX2 in
//!   ring 3 (`vector 6 (invalid opcode)`) until `.cargo/config.toml` set `--cfg
//!   chacha20_backend="soft"`. `keccak` asks an aarch64 CPU for SHA-3 instructions on a
//!   hard-float target; `keccak_backend="soft"` keeps that question out of every nife build.
//! - **A vector proves the answer, not the manner**: a fallback that is not constant-time passes.
//! - `cargo xtask test` builds it for every leg it boots
//!   (`helpers/build-cryptography-exerciser.sh`, milestone 855 (the TLS graph enters the gated
//!   build)); the kernel test skips only in a boot that did not build it.

// `entropy_backend` defines `getrandom`'s two custom-backend symbols and nothing references them
// from Rust, so an rlib nobody names is not linked. Same shape as a panic handler.
use aes_gcm::aead::{Aead, KeyInit, Payload};
use entropy_backend as _;
use hmac::Mac;
use sha2::Digest;

/// Decode a hex literal written out of a specification, at run time, so the vectors below can be
/// read as the spec prints them rather than as Rust byte arrays.
///
/// It panics on a malformed literal, which is correct for this program: a typo in a vector must
/// stop the transcript rather than quietly compare against something else.
fn hex(s: &str) -> Vec<u8> {
    assert!(s.len() % 2 == 0, "odd-length hex literal: {s}");
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).expect("bad hex digit"))
        .collect()
}

/// Report one vector. The transcript is what the kernel test asserts on, so every line is
/// `<name> ok` and a mismatch panics instead of printing a different line: a program that printed
/// `sha256 bad` and exited would need the test to know every possible failure word.
fn check(name: &str, got: &[u8], want_hex: &str) {
    let want = hex(want_hex);
    assert_eq!(
        got,
        &want[..],
        "{name}: this target computed something the specification does not say"
    );
    println!("{name} ok");
}

/// The instant the pinned chains are verified at, as seconds since the Unix epoch: 2026-09-16
/// 00:00 UTC. The chains were captured on 2026-09-20; any instant inside both chains' validity
/// serves.
///
/// A fixed instant rather than the clock: these are real certificates that expire (2026-10-31 and
/// 2026-11-07), and verifying against "now" would turn this test red for a reason unrelated to this
/// system. The assertion is historical, these bytes verified at this time, so expiry is never
/// exercised (`BUGS`).
const CAPTURED_AT: u64 = 1_789_516_800;

/// Walk one chain, returning webpki's own verdict.
///
/// The trust anchor is the **last certificate the host served**, not a system root store, which is
/// DECISIONS §196's clause 4 rather than a shortcut: the client holds one root for the one source
/// it talks to. Both of these chains are cross-signed, so the served top is itself signed by a
/// root that never appears on the wire, and a client with a pinned anchor neither needs nor sees
/// it.
fn chain_result(
    leaf: &[u8],
    intermediate: &[u8],
    root: &[u8],
    dns: &str,
) -> Result<(), webpki::Error> {
    let provider = cryptography_provider::provider();
    let root = pki_types::CertificateDer::from(root);
    let anchor = webpki::anchor_from_trusted_cert(&root)?;
    let leaf = pki_types::CertificateDer::from(leaf);
    let cert = webpki::EndEntityCert::try_from(&leaf)?;
    let intermediates = [pki_types::CertificateDer::from(intermediate)];
    cert.verify_for_usage(
        provider.signature_verification_algorithms.all,
        &[anchor],
        &intermediates,
        pki_types::UnixTime::since_unix_epoch(core::time::Duration::from_secs(CAPTURED_AT)),
        webpki::KeyUsage::server_auth(),
        None,
        None,
    )?;
    let name =
        pki_types::ServerName::try_from(dns).map_err(|_| webpki::Error::UnsupportedNameType)?;
    cert.verify_is_valid_for_subject_name(&name)
}

/// The same, asserting success and printing the line the kernel test looks for.
fn verify_chain(what: &str, leaf: &[u8], intermediate: &[u8], root: &[u8], dns: &str) {
    match chain_result(leaf, intermediate, root, dns) {
        Ok(()) => println!("{what} ok"),
        Err(e) => panic!("{what}: this chain did not verify here: {e:?}"),
    }
}

fn main() {
    // With `panic = "abort"` a panic runs this hook and then traps, so the runtime's `cleanup`
    // never sends the sink's end-of-stream marker. The kernel-side reader blocks on that marker, so
    // without this hook everything printed, the panic message included, is never read.
    std::panic::set_hook(Box::new(|info| {
        println!("PANIC {info}");
        // Exiting rather than falling through to the trap: `process::exit` runs `cleanup`, which
        // sends end-of-stream, which is what lets the reader see the line above.
        std::process::exit(101);
    }));

    // A line before any work, so a program that dies during start-up is distinguishable from one
    // that dies on its first vector. `check` asserts before it prints, deliberately, so a failed
    // vector produces silence and nothing else would tell these two apart.
    println!("cryptography_exerciser start");

    hashes();
    hmac_and_hkdf();
    record_layer_ciphers();
    key_exchange();
    hybrid_key_exchange();
    entropy();
    certificate_chains();
    the_provider();

    println!("exiting through process::exit");
    std::process::exit(0);
}

// ---------------------------------------------------------------------------------------
// Hashing. FIPS 180-4's own examples, the same two this tree already pins for its
// hand-written SHA-256 in `partsfoundry/sha256_digest`.
// ---------------------------------------------------------------------------------------
fn hashes() {
    check(
        "sha256",
        &sha2::Sha256::digest(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    );
    check(
        "sha256 empty",
        &sha2::Sha256::digest(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    );
    // SHA-384 is TLS 1.3's other hash: `TLS_AES_256_GCM_SHA384` names it.
    check(
        "sha384",
        &sha2::Sha384::digest(b"abc"),
        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed\
         8086072ba1e7cc2358baeca134c825a7",
    );
}

// ---------------------------------------------------------------------------------------
// HMAC and HKDF, which are what TLS 1.3's key schedule is built out of. RFC 4231 test case 1
// and RFC 5869 test case 1.
// ---------------------------------------------------------------------------------------
/// RFC 4231 section 4.2, test case 1: the published HMAC key, twenty `0x0b` bytes. A test vector,
/// not a secret, and written in hex like every other vector in this file.
const RFC_4231_TEST_CASE_1_KEY: &str = "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b";

fn hmac_and_hkdf() {
    let mut mac = <hmac::Hmac<sha2::Sha256>>::new_from_slice(&hex(RFC_4231_TEST_CASE_1_KEY))
        .expect("HMAC takes a key of any length");
    mac.update(b"Hi There");
    check(
        "hmac-sha256",
        &mac.finalize().into_bytes(),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7",
    );

    let hk = hkdf::Hkdf::<sha2::Sha256>::new(Some(&hex("000102030405060708090a0b0c")), &[0x0b; 22]);
    let mut okm = [0u8; 42];
    hk.expand(&hex("f0f1f2f3f4f5f6f7f8f9"), &mut okm)
        .expect("42 bytes is well inside HKDF's output limit");
    check(
        "hkdf-sha256",
        &okm,
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf\
         34007208d5b887185865",
    );
}

// ---------------------------------------------------------------------------------------
// The record-layer ciphers. `TLS_AES_128_GCM_SHA256` and `TLS_CHACHA20_POLY1305_SHA256` are
// two of TLS 1.3's three mandatory-to-implement suites.
// ---------------------------------------------------------------------------------------
fn record_layer_ciphers() {
    // AES-128-GCM, the GCM specification's test case 2 (all-zero key, all-zero 96-bit IV, one
    // all-zero block of plaintext, no additional data). `encrypt` returns ciphertext with the
    // 16-byte tag appended, which is why the expected value is 32 bytes rather than 16.
    let gcm = aes_gcm::Aes128Gcm::new((&[0u8; 16]).into());
    let sealed = gcm
        .encrypt(
            (&[0u8; 12]).into(),
            Payload {
                msg: &[0u8; 16],
                aad: b"",
            },
        )
        .expect("AES-GCM seals a 16-byte message");
    check(
        "aes-128-gcm",
        &sealed,
        "0388dace60b6a392f328c2b971b2fe78ab6e47d42cec13bdf53a67b21257bddf",
    );

    // Poly1305 on its own, RFC 8439 section 2.5.2. `compute_unpadded`, not `update_padded`:
    // `update_padded` zero-fills the last partial block, as the AEAD construction does, and the
    // section's standalone example does not pad its 34-byte message.
    {
        use poly1305::universal_hash::KeyInit as _;
        let key = hex("85d6be7857556d337f4452fe42d506a8\
             0103808afb0db2fd4abff6af4149f51b");
        let tag = poly1305::Poly1305::new_from_slice(&key)
            .expect("a Poly1305 key is 32 bytes")
            .compute_unpadded(b"Cryptographic Forum Research Group");
        check("poly1305", &tag, "a8061dc1305136c6c22b8baf0c0127a9");
    }

    // ChaCha20-Poly1305, RFC 8439 section 2.8.2. This is the AEAD vector rather than the cipher
    // one, so it covers the whole construction the record layer uses.
    {
        use chacha20poly1305::aead::{Aead as _, KeyInit as _};
        let key: Vec<u8> = (0x80u8..=0x9f).collect();
        let nonce = hex("070000004041424344454647");
        let aad = hex("50515253c0c1c2c3c4c5c6c7");
        let plaintext: &[u8] = b"Ladies and Gentlemen of the class of '99: \
If I could offer you only one tip for the future, sunscreen would be it.";
        let aead = chacha20poly1305::ChaCha20Poly1305::new_from_slice(&key)
            .expect("a ChaCha20-Poly1305 key is 32 bytes");
        let nonce = chacha20poly1305::Nonce::try_from(nonce.as_slice())
            .expect("a ChaCha20-Poly1305 nonce is 12 bytes");
        let sealed = aead
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .expect("ChaCha20-Poly1305 seals a 114-byte message");
        check(
            "chacha20-poly1305",
            &sealed,
            "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6\
             3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36\
             92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc\
             3ff4def08e4b7a9de576d26586cec64b61161ae10b594f09e26a7e902ecbd060\
             0691",
        );
    }
}

// ---------------------------------------------------------------------------------------
// Key exchange. TLS 1.3 negotiates X25519 or one of the NIST curves, and both go through
// large-integer arithmetic that a soft-float target has no vector unit to help with.
// ---------------------------------------------------------------------------------------
fn key_exchange() {
    // RFC 7748 section 5.2, the first X25519 vector: one scalar, one u-coordinate, one answer.
    {
        let mut scalar = [0u8; 32];
        scalar.copy_from_slice(&hex(
            "a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4",
        ));
        let mut point = [0u8; 32];
        point.copy_from_slice(&hex(
            "e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c",
        ));
        let shared = x25519_dalek::x25519(scalar, point);
        check(
            "x25519",
            &shared,
            "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552",
        );
    }

    // P-256's base point, from FIPS 186-4's D.1.2.3 curve parameters: the scalar 1 times the
    // generator has to be the generator, in uncompressed SEC 1 form (`04` then x then y). It is a
    // small claim and it exercises the whole field-arithmetic backend to make it.
    {
        use p256::elliptic_curve::sec1::ToSec1Point;
        let one = p256::SecretKey::from_slice(&{
            let mut b = [0u8; 32];
            b[31] = 1;
            b
        })
        .expect("1 is a valid P-256 scalar");
        check(
            "p256 generator",
            one.public_key().to_sec1_point(false).as_bytes(),
            "046b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296\
             4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
        );
    }
}

// ---------------------------------------------------------------------------------------
// The X25519MLKEM768 hybrid: ML-KEM-768 against a NIST vector, then the provider's group on both
// sides of one exchange, with the time each exchange takes here.
// ---------------------------------------------------------------------------------------
fn hybrid_key_exchange() {
    use ml_kem::{KeyExport, Seed};

    // NIST ACVP-Server ML-KEM-keyGen-FIPS203, ML-KEM-768 test case 26, the first of the subset
    // in cryptography_provider/tests/fixtures/ml-kem-768-acvp.txt: the seed d || z, and SHA-256 of
    // the encapsulation key it must give (1184 bytes, too long to repeat here).
    {
        let mut seed = hex("e34a701c4c87582f42264ee422d3c684d97611f2523efe0c998af05056d693dc");
        seed.extend(hex(
            "a85768f3486bd32a01bf9a8f21ea938e648eae4e5448c34c3eb88820b159eedd",
        ));
        let seed = Seed::try_from(seed.as_slice()).expect("a 64-byte seed");
        let key = ml_kem::ml_kem_768::DecapsulationKey::from_seed(seed);
        check(
            "ml-kem-768 key generation",
            &sha2::Sha256::digest(key.encapsulation_key().to_bytes()),
            "7799c9d8eef172aa78c073514f2f039c240de8c5cb61bca82ba0bc46041ce279",
        );
    }

    // Both sides through the provider, as `rustls` drives them: the client's share, the server's
    // answer to it, and the client's completion. The two secrets must match, ML-KEM's 32 bytes
    // then X25519's.
    const ROUNDS: u32 = 8;
    let provider = cryptography_provider::provider();
    let (hybrid, x25519) = (provider.kx_groups[0], provider.kx_groups[1]);
    for (label, group) in [("x25519mlkem768", hybrid), ("x25519", x25519)] {
        let start = std::time::Instant::now();
        for _ in 0..ROUNDS {
            let client = group.start().expect("a client share");
            let server = group
                .start_and_complete(client.pub_key())
                .expect("the server's answer");
            let secret = client
                .complete(&server.pub_key)
                .expect("the client's secret");
            assert_eq!(
                secret.secret_bytes(),
                server.secret.secret_bytes(),
                "{label}: the two sides should agree"
            );
        }
        println!(
            "{label} exchange ok, {} microseconds each, mean of {ROUNDS}",
            start.elapsed().as_micros() / u128::from(ROUNDS)
        );
    }
}

// ---------------------------------------------------------------------------------------
// The randomness, which is the one thing here with no published vector and the one thing that
// is genuinely new on this system.
// ---------------------------------------------------------------------------------------
fn entropy() {
    // `getrandom` 0.4 goes to `entropy_backend`'s `__getrandom_v03_custom` hook, the one the
    // provider's `SecureRandom` and its key exchanges draw through, over `std::random::SystemRng`, over the entropy
    // service's one endpoint, to virtio-rng. Two draws differing is the same claim milestone 56 (secrets, credentials, and the entropy to make them safe)
    // made for `std::random` and is as much as a test can assert about an RNG without a vector:
    // it proves the bytes are not a constant, which is what a silently-stubbed backend would give.
    // A draw with no entropy capability granted panics rather than weakening, deliberately.
    {
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        getrandom::fill(&mut a).expect("an entropy draw failed");
        getrandom::fill(&mut b).expect("an entropy draw failed");
        assert_ne!(a, b, "two entropy draws were identical: this is not an RNG");
        assert!(
            a.iter().any(|&x| x != 0),
            "an entropy draw was all zeroes: a stub, not a source"
        );
        println!("entropy 0.4 ok");
    }
}

// ---------------------------------------------------------------------------------------
// **Two real certificate chains, from the two hosts that made the case for taking `rsa`.**
// Ruled 2026-09-20: take `rsa`, because a client that cannot verify these cannot
// download anything: DECISIONS §196 (nife carries TLS: `rustls` for the protocol, and a crypto
// provider we make work) chose GitHub, `github.com` is ECDSA throughout, and the hosts that
// actually serve the bytes are RSA. So the proof is the hosts themselves rather than a
// synthetic key.
// ---------------------------------------------------------------------------------------
fn certificate_chains() {
    verify_chain(
        "chain objects.githubusercontent.com",
        include_bytes!("../fixtures/objects-githubusercontent-leaf.der"),
        include_bytes!("../fixtures/objects-githubusercontent-intermediate.der"),
        include_bytes!("../fixtures/objects-githubusercontent-root.der"),
        "objects.githubusercontent.com",
    );
    verify_chain(
        "chain ghcr.io",
        include_bytes!("../fixtures/ghcr-leaf.der"),
        include_bytes!("../fixtures/ghcr-intermediate.der"),
        include_bytes!("../fixtures/ghcr-root.der"),
        "ghcr.io",
    );

    // **A chain has to fail when it should.** A positive result alone cannot tell a verifier from
    // a function that returns `Ok`, and that is not a hypothetical: an RSA verifier that ignored
    // the padding would pass every line above.
    {
        let mut tampered = include_bytes!("../fixtures/ghcr-leaf.der").to_vec();
        // The signature is the last structure in a certificate, so the final byte is inside it.
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert!(
            chain_result(
                &tampered,
                include_bytes!("../fixtures/ghcr-intermediate.der"),
                include_bytes!("../fixtures/ghcr-root.der"),
                "ghcr.io",
            )
            .is_err(),
            "a chain with one flipped signature bit was accepted"
        );
        // And the wrong name must fail too, which is a different check in a different place.
        assert!(
            chain_result(
                include_bytes!("../fixtures/ghcr-leaf.der"),
                include_bytes!("../fixtures/ghcr-intermediate.der"),
                include_bytes!("../fixtures/ghcr-root.der"),
                "objects.githubusercontent.com",
            )
            .is_err(),
            "ghcr.io's certificate was accepted for another host's name"
        );
        println!("chain refusals ok");
    }
}

// ---------------------------------------------------------------------------------------
// And the provider itself, which is the object §196's ruling is about and which this tree now
// assembles rather than depends on. Building it forces every cipher-suite table, key-exchange
// group and signature algorithm to be linked and constructed.
// ---------------------------------------------------------------------------------------
fn the_provider() {
    let provider = cryptography_provider::provider();
    assert_eq!(
        provider.cipher_suites.len(),
        3,
        "the provider should offer exactly TLS 1.3's three AEAD suites"
    );
    assert_eq!(
        provider.kx_groups.len(),
        3,
        "the provider should offer X25519MLKEM768, X25519 and P-256"
    );
    for suite in &provider.cipher_suites {
        assert_eq!(
            suite.version().version,
            rustls::ProtocolVersion::TLSv1_3,
            "this provider is TLS 1.3 only, and a suite says otherwise"
        );
    }
    // The order is a real claim rather than an accident: the first group is the key share a
    // client sends in its first flight, and the hybrid's X25519 half goes beside it only while
    // X25519 follows. That order keeps both a server with the hybrid and one without it at one
    // round trip.
    assert_eq!(
        provider
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect::<Vec<_>>(),
        [
            rustls::NamedGroup::X25519MLKEM768,
            rustls::NamedGroup::X25519,
            rustls::NamedGroup::secp256r1
        ],
        "the hybrid should lead, X25519 follow it, and P-256 come last"
    );
    assert_eq!(
        provider.signature_verification_algorithms.all.len(),
        9,
        "the provider should verify three ECDSA and Ed25519 algorithms plus RSA PKCS#1 v1.5 \
         and PSS at three digest sizes"
    );
    // **The key provider must refuse**, and asserting it is the point rather than tidiness: a
    // provider that silently accepted a private key would be claiming a client-authentication
    // path this one does not have.
    // Built by naming the variant rather than through `try_from`, which sniffs the encoding
    // and rejects bytes that are not a key at all. The point here is that a **well-formed**
    // request is refused, not that a malformed one is.
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(vec![0u8; 32].into());
    assert!(
        provider.key_provider.load_private_key(key).is_err(),
        "this provider should load no private keys"
    );
    println!(
        "provider ok {} suites {} groups {} signature algorithms",
        provider.cipher_suites.len(),
        provider.kx_groups.len(),
        provider.signature_verification_algorithms.all.len(),
    );
}
