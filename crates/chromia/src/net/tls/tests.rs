use super::*;
use crate::stealth::ua_ch::extract_chrome_major;

/// Self-verifying JA4 drift guard + UA/TLS coherence assert.
/// Network-free.
///
/// Pins every JA4 input (cipher list, sigalg list, supported-groups
/// order, extension count) byte-/element-exact to the verified-real
/// Chrome reference so the fingerprint can never silently drift
/// again (any edit to the constants fails this test loudly), and
/// machine-checks that primary Chrome 160 presets + legacy Chrome
/// 147/148 labels stay wire-coherent (see [`TLS_CHROME_MAJOR`] docs).
#[test]
fn tls_fingerprint_vectors_no_silent_drift() {
    // --- JA4 input 1: cipher suites (order is JA4-significant) ---
    const EXPECT_CIPHERS: &str = "TLS_AES_128_GCM_SHA256:TLS_AES_256_GCM_SHA384:\
TLS_CHACHA20_POLY1305_SHA256:TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256:\
TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256:TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384:\
TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384:TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256:\
TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256:TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA:\
TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA:TLS_RSA_WITH_AES_128_GCM_SHA256:\
TLS_RSA_WITH_AES_256_GCM_SHA384:TLS_RSA_WITH_AES_128_CBC_SHA:\
TLS_RSA_WITH_AES_256_CBC_SHA";
    assert_eq!(
        CIPHER_LIST, EXPECT_CIPHERS,
        "Chrome cipher list drifted from the verified-real reference \
         — JA4 cipher hash would change"
    );

    // --- JA4 input 2: signature algorithms (order is JA4-significant) ---
    const EXPECT_SIGALGS: &str = "ecdsa_secp256r1_sha256:rsa_pss_rsae_sha256:\
rsa_pkcs1_sha256:ecdsa_secp384r1_sha384:rsa_pss_rsae_sha384:rsa_pkcs1_sha384:\
rsa_pss_rsae_sha512:rsa_pkcs1_sha512";
    assert_eq!(
        SIGALGS_LIST, EXPECT_SIGALGS,
        "Chrome sigalg list drifted — JA4 sigalg hash would change"
    );

    // --- JA4 input 3: supported groups / curves order ---
    assert_eq!(
        CURVES_DESKTOP,
        &[
            SslCurve::X25519_MLKEM768,
            SslCurve::X25519,
            SslCurve::SECP256R1,
            SslCurve::SECP384R1,
        ],
        "Chrome desktop curve order drifted (post-quantum MLKEM768 \
         must lead) — JA4 supported_groups would change"
    );

    // --- JA4 input 4: extension count (16 — JA4 `c` digit) ---
    assert_eq!(
        CHROME_EXTENSION_PERMUTATION.len(),
        16,
        "Chrome extension count drifted — JA4 extension-count digit \
         would change"
    );

    // --- UA / TLS coherence (primary Chrome 160 + verified 147 wire bytes) ---
    assert_eq!(TLS_CHROME_MAJOR, 147);
    assert_eq!(UA_CHROME_MAJOR, 160);

    for profile in [
        crate::stealth::presets::chrome_160_macos(),
        crate::stealth::presets::chrome_160_windows(),
    ] {
        assert_eq!(
            extract_chrome_major(&profile.user_agent),
            Some(UA_CHROME_MAJOR),
            "desktop Chrome preset UA major must equal UA_CHROME_MAJOR \
             (the coherence single-source-of-truth); UA was {:?}",
            profile.user_agent
        );
        assert_eq!(
            profile.tls_impersonate, TLS_IMPERSONATE_CHROME_DESKTOP,
            "desktop Chrome 160 preset TLS label must be chrome_160"
        );
        assert!(is_supported_chrome_tls_impersonate(
            &profile.tls_impersonate
        ));
    }

    let pixel_160 = crate::stealth::presets::pixel_9_pro_chrome_160();
    assert_eq!(
        extract_chrome_major(&pixel_160.user_agent),
        Some(UA_CHROME_MAJOR)
    );
    assert_eq!(pixel_160.tls_impersonate, TLS_IMPERSONATE_CHROME_ANDROID);
    assert!(is_supported_chrome_tls_impersonate(
        &pixel_160.tls_impersonate
    ));
}

/// Primary `"chrome_160[_android]"` and backwards-compatible
/// `"chrome_148[_android]"` / `"chrome_147[_android]"` labels must all be
/// accepted and construct identical BoringSSL connectors cleanly.
#[test]
fn chrome_tls_impersonate_primary_and_legacy_labels_supported() {
    for label in [
        "chrome_160",
        "chrome_160_android",
        "chrome_148",
        "chrome_148_android",
        "chrome_147",
        "chrome_147_android",
    ] {
        assert!(
            is_supported_chrome_tls_impersonate(label),
            "expected Chrome TLS impersonate label {label} to be supported"
        );
        let mut profile = if label.ends_with("_android") {
            crate::stealth::presets::pixel_9_pro_chrome_160()
        } else {
            crate::stealth::presets::chrome_160_macos()
        };
        profile.tls_impersonate = label.to_string();
        let connector = chrome_connector(&profile)
            .unwrap_or_else(|e| panic!("connector failed for {label}: {e}"));
        configure_connection(&connector, &profile, "example.com")
            .unwrap_or_else(|e| panic!("configure_connection failed for {label}: {e}"));
    }

    assert!(!is_supported_chrome_tls_impersonate("firefox_135"));
    assert!(!is_supported_chrome_tls_impersonate("safari_18_ios"));
    assert!(!is_supported_chrome_tls_impersonate("unknown_tls"));
}

/// Capture the first 5 bytes of our outbound ClientHello (the TLS
/// record header) and assert the record version is 0x0301 (TLS 1.0).
/// Source-code analysis of `boringssl/src/ssl/ssl_aead_ctx.cc:168-173`
/// confirms `RecordVersion()` returns `TLS1_VERSION` (0x0301) for the
/// initial ClientHello (null cipher, version_ == 0). This test verifies
/// it empirically — a BoringSSL source patch for the TLS 1.0 record
/// version is **NOT NEEDED**.
#[tokio::test]
async fn safari_ios_emits_tls_1_0_record_version() {
    use tokio::io::AsyncReadExt;
    use tokio::net::{TcpListener, TcpStream};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Background server that just reads the first 5 bytes and reports.
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 5];
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            stream.read_exact(&mut buf),
        )
        .await
        .unwrap()
        .unwrap();
        buf
    });

    // Connect with iOS Safari profile.
    let profile = crate::stealth::presets::iphone_15_pro_safari_18();
    let connector = chrome_connector(&profile).expect("connector");
    let tcp = TcpStream::connect(addr).await.unwrap();
    // We expect the handshake to fail (server doesn't respond), but the
    // ClientHello is sent before that. Race the timeout against the
    // server's read.
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        connect_tls(&connector, &profile, "localhost", tcp),
    )
    .await;

    let bytes = tokio::time::timeout(std::time::Duration::from_secs(2), server)
        .await
        .expect("server timeout")
        .expect("server task");

    let content_type = bytes[0];
    let record_version = ((bytes[1] as u16) << 8) | (bytes[2] as u16);

    // Content type 22 = TLS handshake
    assert_eq!(
        content_type, 22,
        "expected TLS handshake (22), got {content_type}"
    );

    // Record version: real Safari sends 0x0301 (TLS 1.0); BoringSSL
    // emits the same for null-cipher (initial ClientHello).
    assert_eq!(
        record_version, 0x0301,
        "iOS Safari record version: got 0x{record_version:04x}, expected 0x0301 (TLS 1.0). \
         If this is 0x0303 then a BoringSSL source patch IS needed; if 0x0301 then \
         our current build already matches Safari."
    );
}

/// Same record-version check for desktop Chrome profile. Real Chrome
/// also sends 0x0301 (TLS 1.0) record version for the initial ClientHello
/// — TLS-version selection happens in the inner extension, not the outer
/// record header. This test confirms the BoringSSL behavior is uniform
/// across desktop and Safari profiles.
#[tokio::test]
async fn desktop_chrome_emits_tls_1_0_record_version() {
    use tokio::io::AsyncReadExt;
    use tokio::net::{TcpListener, TcpStream};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 5];
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            stream.read_exact(&mut buf),
        )
        .await
        .unwrap()
        .unwrap();
        buf
    });

    let profile = crate::stealth::presets::chrome_160_macos();
    let connector = chrome_connector(&profile).expect("connector");
    let tcp = TcpStream::connect(addr).await.unwrap();
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        connect_tls(&connector, &profile, "localhost", tcp),
    )
    .await;

    let bytes = tokio::time::timeout(std::time::Duration::from_secs(2), server)
        .await
        .expect("server timeout")
        .expect("server task");

    let record_version = ((bytes[1] as u16) << 8) | (bytes[2] as u16);
    assert_eq!(
        record_version, 0x0301,
        "Chrome desktop record version: got 0x{record_version:04x}, expected 0x0301."
    );
}

#[test]
fn test_shuffle_is_full_fisher_yates() {
    // Real Chrome shuffles all 16 extensions uniformly (no buckets).
    // Verify the shuffle preserves the full set + is non-deterministic.
    let p1 = shuffled_chrome_extension_permutation();
    let p2 = shuffled_chrome_extension_permutation();

    assert_eq!(p1.len(), 16);
    assert_eq!(p2.len(), 16);

    let mut sorted = p1.clone();
    sorted.sort();
    let mut expected = CHROME_EXTENSION_PERMUTATION.to_vec();
    expected.sort();
    assert_eq!(sorted, expected, "shuffle must preserve the set");

    // Probabilistically should differ run-to-run.
    assert_ne!(p1, p2, "Shuffle should be non-deterministic");
}

#[test]
fn connectors_share_one_root_store() {
    let connectors = [
        crate::stealth::presets::chrome_160_macos(),
        crate::stealth::presets::firefox_135_macos(),
    ]
    .map(|profile| chrome_connector(&profile).expect("connector"));
    let [chrome, firefox] = connectors.each_ref().map(|c| c.context().cert_store());
    assert_eq!(chrome.as_ptr(), firefox.as_ptr());
}

/// A server for one connection with a new certificate for `localhost` that
/// nobody has signed. Returns its address and the certificate.
async fn self_signed_server() -> (std::net::SocketAddr, X509) {
    use boring2::asn1::Asn1Time;
    use boring2::ec::{EcGroup, EcKey};
    use boring2::hash::MessageDigest;
    use boring2::nid::Nid;
    use boring2::pkey::PKey;
    use boring2::ssl::SslAcceptor;
    use boring2::x509::extension::SubjectAlternativeName;
    use boring2::x509::{X509Builder, X509NameBuilder};
    use tokio::net::TcpListener;

    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    let key = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_text("CN", "localhost").unwrap();
    let name = name.build();

    let mut cert = X509Builder::new().unwrap();
    cert.set_version(2).unwrap();
    cert.set_subject_name(&name).unwrap();
    cert.set_issuer_name(&name).unwrap();
    cert.set_pubkey(&key).unwrap();
    cert.set_not_before(&Asn1Time::days_from_now(0).unwrap())
        .unwrap();
    cert.set_not_after(&Asn1Time::days_from_now(1).unwrap())
        .unwrap();
    let san = SubjectAlternativeName::new()
        .dns("localhost")
        .build(&cert.x509v3_context(None, None))
        .unwrap();
    cert.append_extension(san).unwrap();
    cert.sign(&key, MessageDigest::sha256()).unwrap();
    let cert = cert.build();

    let mut acceptor = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls()).unwrap();
    acceptor.set_private_key(&key).unwrap();
    acceptor.set_certificate(&cert).unwrap();
    let acceptor = acceptor.build();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = tokio_boring2::accept(&acceptor, stream).await;
    });
    (addr, cert)
}

/// A server certificate no trusted root has signed must end the handshake.
#[tokio::test]
async fn untrusted_certificates_are_refused() {
    let (addr, _) = self_signed_server().await;
    let profile = crate::stealth::presets::chrome_160_macos();
    let connector = chrome_connector(&profile).expect("connector");
    let tcp = TcpStream::connect(addr).await.unwrap();
    let refused = connect_tls(&connector, &profile, "localhost", tcp)
        .await
        .expect_err("a self-signed certificate must be refused")
        .to_string();
    assert!(refused.contains("CERTIFICATE_VERIFY_FAILED"), "{refused}");
}

/// A trusted certificate is good only for the hosts it names.
#[tokio::test]
async fn a_certificate_must_name_the_host() {
    let profile = crate::stealth::presets::chrome_160_macos();
    let connector = chrome_connector(&profile).expect("connector");
    for (host, accepted) in [("localhost", true), ("localhost.example", false)] {
        let (addr, cert) = self_signed_server().await;
        let mut trusted = X509StoreBuilder::new().unwrap();
        trusted.add_cert(cert).unwrap();
        let mut config = configure_connection(&connector, &profile, host).expect("config");
        config.set_verify_cert_store(trusted.build()).unwrap();
        let tcp = TcpStream::connect(addr).await.unwrap();
        let handshake = tokio_boring2::connect(config, host, tcp).await;
        assert_eq!(handshake.is_ok(), accepted, "{host}: {handshake:?}");
    }
}

#[tokio::test]
#[ignore = "needs the internet"]
async fn public_sites_are_verified() {
    let profile = crate::stealth::presets::chrome_160_macos();
    let connector = chrome_connector(&profile).expect("connector");
    for (host, accepted) in [
        ("example.com", true),
        ("expired.badssl.com", false),
        ("wrong.host.badssl.com", false),
        ("self-signed.badssl.com", false),
        ("untrusted-root.badssl.com", false),
    ] {
        let tcp = TcpStream::connect((host, 443)).await.expect(host);
        let handshake = connect_tls(&connector, &profile, host, tcp).await;
        assert_eq!(handshake.is_ok(), accepted, "{host}: {:?}", handshake.err());
    }
}
