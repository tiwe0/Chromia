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
    use boring2::ssl::SslAcceptor;
    use tokio::net::TcpListener;

    let (cert, key) = generate_loopback_cert_and_key();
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

/// Generate a self-signed loopback ECDSA P-256 certificate valid for `"localhost"`
/// plus its private key, using only `boring2` (zero extra test crates).
fn generate_loopback_cert_and_key() -> (
    boring2::x509::X509,
    boring2::pkey::PKey<boring2::pkey::Private>,
) {
    use boring2::asn1::Asn1Time;
    use boring2::bn::{BigNum, MsbOption};
    use boring2::ec::{EcGroup, EcKey};
    use boring2::hash::MessageDigest;
    use boring2::nid::Nid;
    use boring2::pkey::PKey;
    use boring2::x509::extension::{
        BasicConstraints, ExtendedKeyUsage, KeyUsage, SubjectAlternativeName, SubjectKeyIdentifier,
    };
    use boring2::x509::{X509, X509Name};

    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).expect("P-256 group");
    let ec_key = EcKey::generate(&group).expect("generate P-256 key");
    let pkey = PKey::from_ec_key(ec_key).expect("pkey from ec");

    let mut name = X509Name::builder().expect("name builder");
    name.append_entry_by_nid(Nid::COMMONNAME, "localhost")
        .expect("CN");
    let name = name.build();

    let mut builder = X509::builder().expect("x509 builder");
    builder.set_version(2).expect("v3");
    builder.set_subject_name(&name).expect("subject");
    builder.set_issuer_name(&name).expect("issuer");
    builder
        .set_not_before(&Asn1Time::from_unix(1_600_000_000).expect("not_before"))
        .expect("set_not_before");
    builder
        .set_not_after(&Asn1Time::days_from_now(365).expect("not_after"))
        .expect("set_not_after");
    builder.set_pubkey(&pkey).expect("pubkey");

    let mut serial = BigNum::new().expect("bignum");
    serial
        .rand(128, MsbOption::MAYBE_ZERO, false)
        .expect("serial");
    builder
        .set_serial_number(&serial.to_asn1_integer().expect("asn1"))
        .expect("set_serial");

    builder
        .append_extension(BasicConstraints::new().critical().ca().build().expect("bc"))
        .expect("append bc");
    builder
        .append_extension(
            KeyUsage::new()
                .digital_signature()
                .key_cert_sign()
                .build()
                .expect("ku"),
        )
        .expect("append ku");
    builder
        .append_extension(ExtendedKeyUsage::new().server_auth().build().expect("eku"))
        .expect("append eku");
    let ski = SubjectKeyIdentifier::new()
        .build(&builder.x509v3_context(None, None))
        .expect("ski");
    builder.append_extension(ski).expect("append ski");
    let san = SubjectAlternativeName::new()
        .dns("localhost")
        .build(&builder.x509v3_context(None, None))
        .expect("san");
    builder.append_extension(san).expect("append san");
    builder.sign(&pkey, MessageDigest::sha256()).expect("sign");

    (builder.build(), pkey)
}

/// A connector with a ticket cache that trusts only `ca`.
fn connector_trusting(
    ca: X509,
    profile: &crate::stealth::StealthProfile,
    cache: &Arc<TlsSessionCache>,
) -> SslConnector {
    let mut roots = X509StoreBuilder::new().expect("store");
    roots.add_cert(ca).expect("add ca");
    connector_with_roots(profile, Some(Arc::clone(cache)), None, roots.build()).expect("connector")
}

/// Real loopback BoringSSL TLS 1.3 session ticket resumption test:
/// - Proves `ssl.session_reused() == true` on the 2nd connection using our
///   actual `chrome_connector_with_session_cache` + `connect_tls_for_target`
/// - Proves TLS 1.3 single-use pop (draining to 1 ticket resumes once and
///   leaves 0 tickets for a simultaneous follow-up)
/// - Proves strict profile isolation (second connector/cache never resumes)
/// - Proves Safari iOS `NO_TICKET` skips ticket caching & resumption
#[tokio::test]
async fn loopback_tls13_session_resumption_isolation_single_use_and_safari_no_ticket() {
    use boring2::ssl::{SslAcceptor, SslMethod, SslSessionCacheMode, SslVersion};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    let (cert, pkey) = generate_loopback_cert_and_key();
    let mut acceptor_builder =
        SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server()).expect("acceptor builder");
    acceptor_builder
        .set_min_proto_version(Some(SslVersion::TLS1_3))
        .expect("min tls1.3");
    acceptor_builder.set_certificate(&cert).expect("set cert");
    acceptor_builder.set_private_key(&pkey).expect("set key");
    acceptor_builder
        .set_session_id_context(b"chromia-tls13-loopback")
        .expect("sid ctx");
    acceptor_builder.set_session_cache_mode(SslSessionCacheMode::SERVER);
    let acceptor = Arc::new(acceptor_builder.build());

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server_acceptor = Arc::clone(&acceptor);
    let server_task = tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acc = Arc::clone(&server_acceptor);
            tokio::spawn(async move {
                if let Ok(mut tls_stream) = tokio_boring2::accept(&acc, tcp).await {
                    let _ = tls_stream.write_all(b"OK").await;
                    let _ = tls_stream.flush().await;
                    let _ = tls_stream.shutdown().await;
                }
            });
        }
    });

    let chrome = crate::stealth::presets::chrome_160_macos();
    let cache_a = Arc::new(TlsSessionCache::default());
    let conn_a = connector_trusting(cert.clone(), &chrome, &cache_a);

    // 1. Cold handshake on profile A -> full handshake, receives TLS 1.3 NewSessionTicket.
    let tcp1 = TcpStream::connect(addr).await.expect("tcp1");
    let mut s1 = connect_tls_for_target(&conn_a, &chrome, "localhost", addr.port(), tcp1)
        .await
        .expect("tls1");
    assert!(
        !s1.ssl().session_reused(),
        "first connection must be a full handshake"
    );
    let mut buf = [0u8; 2];
    s1.read_exact(&mut buf).await.expect("read s1");
    assert_eq!(&buf, b"OK");
    // Drain to EOF so any trailing post-handshake NewSessionTicket records are processed.
    let mut tail = Vec::new();
    let _ = s1.read_to_end(&mut tail).await;
    assert!(
        cache_a.stats().tickets >= 1,
        "profile A cache must capture at least one TLS 1.3 NewSessionTicket"
    );

    // 2. Second handshake on profile A -> resumes via PSK (`session_reused() == true`).
    let tcp2 = TcpStream::connect(addr).await.expect("tcp2");
    let mut s2 = connect_tls_for_target(&conn_a, &chrome, "localhost", addr.port(), tcp2)
        .await
        .expect("tls2");
    assert!(
        s2.ssl().session_reused(),
        "second connection on same profile/cache must resume TLS 1.3 session"
    );
    s2.read_exact(&mut buf).await.expect("read s2");
    let _ = s2.read_to_end(&mut tail).await;

    // 3. Single-use pop (RFC 8446 §4.6.1): leave exactly 1 ticket in cache A,
    //    open two connections back-to-back BEFORE reading tickets from the first;
    //    only the first pops & resumes, the second never replays the same ticket.
    let key_a = TlsSessionKey::new("localhost", addr.port(), ALPN_SIG_H2_H1, "direct", &chrome);
    while cache_a.stats().tickets > 1 {
        let _ = cache_a.take_ticket(&key_a);
    }
    assert_eq!(cache_a.stats().tickets, 1);
    let tcp3 = TcpStream::connect(addr).await.expect("tcp3");
    let s3 = connect_tls_for_target(&conn_a, &chrome, "localhost", addr.port(), tcp3)
        .await
        .expect("tls3");
    assert!(
        s3.ssl().session_reused(),
        "popped single ticket must resume"
    );
    assert_eq!(
        cache_a.stats().tickets,
        0,
        "ticket must be popped immediately on use (no replay)"
    );
    let tcp4 = TcpStream::connect(addr).await.expect("tcp4");
    let s4 = connect_tls_for_target(&conn_a, &chrome, "localhost", addr.port(), tcp4)
        .await
        .expect("tls4");
    assert!(
        !s4.ssl().session_reused(),
        "concurrent follow-up must NOT replay the already-popped ticket"
    );
    drop((s3, s4));

    // 4. Profile isolation: second independent connector/cache connecting to the
    //    same server MUST NOT see profile A's tickets.
    let cache_b = Arc::new(TlsSessionCache::default());
    let conn_b = connector_trusting(cert.clone(), &chrome, &cache_b);
    let tcp_b = TcpStream::connect(addr).await.expect("tcp_b");
    let s_b = connect_tls_for_target(&conn_b, &chrome, "localhost", addr.port(), tcp_b)
        .await
        .expect("tls_b");
    assert!(
        !s_b.ssl().session_reused(),
        "isolated profile B must never share profile A's TLS tickets"
    );

    // 5. Safari iOS (`NO_TICKET`): must neither store tickets nor resume.
    let safari = crate::stealth::presets::iphone_15_pro_safari_18();
    let cache_safari = Arc::new(TlsSessionCache::default());
    let conn_safari = connector_trusting(cert, &safari, &cache_safari);
    for attempt in 0..2 {
        let tcp_s = TcpStream::connect(addr).await.expect("tcp_s");
        let mut s_s =
            connect_tls_for_target(&conn_safari, &safari, "localhost", addr.port(), tcp_s)
                .await
                .expect("tls_s");
        assert!(
            !s_s.ssl().session_reused(),
            "Safari iOS (NO_TICKET) must not resume on attempt {attempt}"
        );
        s_s.read_exact(&mut buf).await.expect("read safari");
        let _ = s_s.read_to_end(&mut tail).await;
    }
    assert_eq!(
        cache_safari.stats().tickets,
        0,
        "Safari iOS connector must not populate TlsSessionCache"
    );

    server_task.abort();
}
