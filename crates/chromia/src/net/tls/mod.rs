//! BoringSSL TLS configuration with Chrome ClientHello fingerprint.
//!
//! Configures TLS to produce a ClientHello identical to modern Chrome
//! (verified wire-exact against Chrome 147+ captures and wire-identical
//! through Chrome 160), including cipher suites, curves, signature
//! algorithms, extensions, and certificate compression — all in the exact
//! order that produces the correct JA3/JA4 fingerprint.

pub mod session_cache;
#[cfg(test)]
mod tests;

use crate::net::error::NetError;
use crate::stealth::ua_ch::CHROME_MAJOR;
use crate::stealth::{DeviceClass, StealthProfile};
use boring2::ssl::{
    CertCompressionAlgorithm, ConnectConfiguration, SslConnector, SslCurve, SslMethod, SslOptions,
    SslSession, SslSessionCacheMode, SslVerifyMode, SslVersion,
};
use boring2::x509::X509;
use boring2::x509::store::{X509Store, X509StoreBuilder};
use foreign_types::ForeignTypeRef;
use rand::prelude::SliceRandom;
use session_cache::{
    ALPN_SIG_H2_H1, ConnectorSessionBinding, TlsSessionCache, TlsSessionKey,
    ctx_session_binding_index, ssl_session_key_index,
};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_boring2::SslStream;

/// The Chrome major version whose **verified-real** ClientHello / H2
/// fingerprint these constants reproduce, byte-exact.
///
/// **Why this is 147 while every primary desktop preset's UA advertises
/// Chrome 160 — and why that is NOT an incoherent skew:**
///
/// 1. Chrome's TLS ClientHello is **version-stable across majors**. It
///    only changes on a deliberate TLS-stack change; the last such change
///    was the MLKEM768 post-quantum rollout at Chrome 131. There has been
///    no BoringSSL ClientHello wire-format change between Chrome 147 and
///    Chrome 160, so the bytes real Chrome 160 puts on the wire match this
///    verified-real 147 capture byte-for-byte.
/// 2. **JA4 does not encode the Chrome version.** JA4 = TLS-version +
///    sorted cipher/extension counts + ALPN + sorted sigalgs. None of
///    those differ across Chrome 147–160. A "JA4-vs-UA cross-check" verifies
///    the JA4 corresponds to *a Chrome* consistent with the UA *family*
///    — it cannot, even in principle, detect a Chrome major-version label
///    difference when the underlying BoringSSL stack is identical.
/// 3. UA=160 is a **deliberate** current-Chrome alignment: advertising an
///    outdated Chrome major is itself a soft-deny signal on anti-bot
///    surfaces. So the coherent state is UA=160 + primary `tls_impersonate`
///    labels `"chrome_160"` / `"chrome_160_android"` (with legacy
///    `"chrome_148[_android]"` and `"chrome_147[_android]"` accepted for
///    full backwards compatibility) backed by these wire-identical bytes.
///
/// This constant exists so the coherence is **machine-checked** (see the
/// `tls_fingerprint_vectors_no_silent_drift` test) and the rationale is
/// one `grep` away — removing any silent-drift hazard.
pub const TLS_CHROME_MAJOR: u32 = 147;

/// The Chrome major every primary Chrome preset's `user_agent`
/// advertises (`160`). Intentionally != [`TLS_CHROME_MAJOR`]; see that
/// constant's docs for why this is wire-coherent, not a skew.
pub const UA_CHROME_MAJOR: u32 = CHROME_MAJOR;

/// Primary Chrome desktop `tls_impersonate` label.
pub const TLS_IMPERSONATE_CHROME_DESKTOP: &str = "chrome_160";

/// Primary Chrome Android `tls_impersonate` label.
pub const TLS_IMPERSONATE_CHROME_ANDROID: &str = "chrome_160_android";

/// Returns `true` if `label` is a supported Chrome desktop or Android
/// `tls_impersonate` identifier (`"chrome_160"` and `"chrome_160_android"`
/// as primary labels, plus backwards-compatible `"chrome_148"`,
/// `"chrome_148_android"`, `"chrome_147"`, and `"chrome_147_android"`
/// aliases sharing the identical BoringSSL ClientHello compatibility).
pub fn is_supported_chrome_tls_impersonate(label: &str) -> bool {
    matches!(
        label,
        TLS_IMPERSONATE_CHROME_DESKTOP
            | TLS_IMPERSONATE_CHROME_ANDROID
            | "chrome_148"
            | "chrome_148_android"
            | "chrome_147"
            | "chrome_147_android"
    )
}

/// Chrome cipher suite list (order is critical for JA3 fingerprint;
/// verified against Chrome 147+ captures and wire-identical through Chrome 160).
const CIPHER_LIST: &str = concat!(
    "TLS_AES_128_GCM_SHA256",
    ":TLS_AES_256_GCM_SHA384",
    ":TLS_CHACHA20_POLY1305_SHA256",
    ":TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256",
    ":TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256",
    ":TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384",
    ":TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
    ":TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256",
    ":TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
    ":TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA",
    ":TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA",
    ":TLS_RSA_WITH_AES_128_GCM_SHA256",
    ":TLS_RSA_WITH_AES_256_GCM_SHA384",
    ":TLS_RSA_WITH_AES_128_CBC_SHA",
    ":TLS_RSA_WITH_AES_256_CBC_SHA",
);

/// Chrome signature algorithms (order matters).
const SIGALGS_LIST: &str = concat!(
    "ecdsa_secp256r1_sha256",
    ":rsa_pss_rsae_sha256",
    ":rsa_pkcs1_sha256",
    ":ecdsa_secp384r1_sha384",
    ":rsa_pss_rsae_sha384",
    ":rsa_pkcs1_sha384",
    ":rsa_pss_rsae_sha512",
    ":rsa_pkcs1_sha512",
);

/// Chrome desktop elliptic curves (Chrome 131+ uses MLKEM768).
const CURVES_DESKTOP: &[SslCurve] = &[
    SslCurve::X25519_MLKEM768,
    SslCurve::X25519,
    SslCurve::SECP256R1,
    SslCurve::SECP384R1,
];

/// Chrome Android elliptic curves. Kyber768Draft00 (deprecated) was the
/// canonical Chrome 124-130 PQ curve; Chrome 131+ desktop replaced it with
/// MLKEM768 (codepoint 4588). A reference Chrome 131 Android capture
/// shows no PQ at all (just 29/23/24), but Chrome Android shares the
/// desktop codebase and by Chrome 147–160 has rolled MLKEM — verify
/// against a fresh Pixel capture if regressions appear.
const CURVES_ANDROID: &[SslCurve] = CURVES_DESKTOP;

/// iOS Safari 18 cipher suite list (20 ciphers, Apple's order). Per a
/// reference Safari iOS 18 TLS capture.
/// Distinct from Chrome desktop (15 ciphers): includes 3DES_EDE_CBC_SHA at
/// the tail and an extra RSA_WITH_3DES_EDE_CBC_SHA. Cipher order matters
/// for JA3.
const CIPHER_LIST_SAFARI_IOS: &str = concat!(
    "TLS_AES_128_GCM_SHA256",
    ":TLS_AES_256_GCM_SHA384",
    ":TLS_CHACHA20_POLY1305_SHA256",
    ":TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384",
    ":TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256",
    ":TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256",
    ":TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
    ":TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256",
    ":TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
    ":TLS_ECDHE_ECDSA_WITH_AES_256_CBC_SHA",
    ":TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA",
    ":TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA",
    ":TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA",
    ":TLS_RSA_WITH_AES_256_GCM_SHA384",
    ":TLS_RSA_WITH_AES_128_GCM_SHA256",
    ":TLS_RSA_WITH_AES_256_CBC_SHA",
    ":TLS_RSA_WITH_AES_128_CBC_SHA",
    ":TLS_ECDHE_ECDSA_WITH_3DES_EDE_CBC_SHA",
    ":TLS_ECDHE_RSA_WITH_3DES_EDE_CBC_SHA",
    ":TLS_RSA_WITH_3DES_EDE_CBC_SHA",
);

/// iOS Safari signature algorithms (10 entries, includes the duplicated
/// `rsa_pss_rsae_sha384` Apple quirk we must reproduce verbatim).
/// Reference Safari TLS captures include the duplicate.
const SIGALGS_LIST_SAFARI_IOS: &str = concat!(
    "ecdsa_secp256r1_sha256",
    ":rsa_pss_rsae_sha256",
    ":rsa_pkcs1_sha256",
    ":ecdsa_secp384r1_sha384",
    ":rsa_pss_rsae_sha384",
    ":rsa_pss_rsae_sha384",
    ":rsa_pkcs1_sha384",
    ":rsa_pss_rsae_sha512",
    ":rsa_pkcs1_sha512",
    ":rsa_pkcs1_sha1",
);

/// iOS Safari 18 elliptic curves. No PQ (MLKEM lands in iOS 26 per Apple's
/// PQC support page). Adds P-521 vs Chrome desktop. Order per safari_18.0_iOS.yaml.
const CURVES_SAFARI_IOS: &[SslCurve] = &[
    SslCurve::X25519,
    SslCurve::SECP256R1,
    SslCurve::SECP384R1,
    SslCurve::SECP521R1,
];

/// iOS Safari 18 extension permutation. Indices into BoringSSL's internal
/// `BORING_SSLEXTENSION_PERMUTATION` table — see boring2 ssl/mod.rs for the
/// canonical ordering. Per reference Safari iOS 18 TLS captures, real
/// Safari emits its extensions in a FIXED order (no Fisher-Yates shuffle),
/// roughly: server_name, extended_master_secret, renegotiate, supported_groups,
/// ec_point_formats, ALPN, status_request, signature_algorithms,
/// signed_certificate_timestamp, key_share, psk_key_exchange_modes,
/// supported_versions, cert_compression. (GREASE and PADDING are auto-emitted
/// by BoringSSL outside the permutation table; PADDING positional ordering
/// requires raw extension injection — deferred.)
const SAFARI_IOS_EXTENSION_PERMUTATION: &[u8] = &[
    0,  // server_name
    2,  // extended_master_secret
    3,  // renegotiate
    4,  // supported_groups
    5,  // ec_point_formats
    7,  // application_layer_protocol_negotiation (ALPN)
    8,  // status_request
    9,  // signature_algorithms
    11, // certificate_timestamp
    14, // key_share
    15, // psk_key_exchange_modes
    17, // supported_versions
    21, // cert_compression (compress_certificate, type 27). boring2 kExtensions
        // index is 21 (proven by CHROME_EXTENSION_PERMUTATION, which emits 0x1b);
        // the previous `22` is the PADDING slot — a live TLS-fingerprint capture
        // showed this index emitting ext 0x15 (padding) instead of 0x1b
        // here, giving JA4 t13d2013h2 vs real iOS-18 Safari's t13d2014h2. With
        // 21, compress_certificate is emitted and BoringSSL auto-appends padding
        // last by ClientHello length → the 14-extension Safari JA4.
];

/// Firefox 135 (NSS) cipher suite list — 17 ciphers, NSS order. Distinct
/// from Chrome's 15: NSS leads TLS1.3 with AES-128-GCM, CHACHA20, AES-256-GCM
/// (CHACHA before AES-256), then the ECDHE-ECDSA/RSA GCM pairs, then the CBC
/// block (ECDSA before RSA, 256 before 128 in NSS's CBC ordering), then the
/// two RSA-GCM and two RSA-CBC fallbacks. Yields the Firefox JA4 cipher hash
/// `5b57614c22b0` (vs Chrome's). Per reference Firefox TLS captures.
const CIPHER_LIST_FIREFOX: &str = concat!(
    "TLS_AES_128_GCM_SHA256",
    ":TLS_CHACHA20_POLY1305_SHA256",
    ":TLS_AES_256_GCM_SHA384",
    ":TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256",
    ":TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256",
    ":TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256",
    ":TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
    ":TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384",
    ":TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
    ":TLS_ECDHE_ECDSA_WITH_AES_256_CBC_SHA",
    ":TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA",
    ":TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA",
    ":TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA",
    ":TLS_RSA_WITH_AES_128_GCM_SHA256",
    ":TLS_RSA_WITH_AES_256_GCM_SHA384",
    ":TLS_RSA_WITH_AES_128_CBC_SHA",
    ":TLS_RSA_WITH_AES_256_CBC_SHA",
);

/// Firefox 135 (NSS) signature algorithms — 11 entries, NSS order: the three
/// ECDSA curves first, then RSA-PSS, then RSA-PKCS1, then the SHA-1 tail
/// (ecdsa_sha1, rsa_pkcs1_sha1). Yields the Firefox JA4 sigalg hash
/// `3d5424432f57`.
const SIGALGS_LIST_FIREFOX: &str = concat!(
    "ecdsa_secp256r1_sha256",
    ":ecdsa_secp384r1_sha384",
    ":ecdsa_secp521r1_sha512",
    ":rsa_pss_rsae_sha256",
    ":rsa_pss_rsae_sha384",
    ":rsa_pss_rsae_sha512",
    ":rsa_pkcs1_sha256",
    ":rsa_pkcs1_sha384",
    ":rsa_pkcs1_sha512",
    ":ecdsa_sha1",
    ":rsa_pkcs1_sha1",
);

/// Firefox 135 supported_groups. NSS appends the two FFDHE groups
/// (ffdhe2048, ffdhe3072) after the EC curves — a hard Firefox signature no
/// Chrome build sends. X25519MLKEM768 leads (Firefox shipped PQ key-share by
/// default in 132+). P-521 present (Chrome desktop omits it).
const CURVES_FIREFOX: &[SslCurve] = &[
    SslCurve::X25519_MLKEM768,
    SslCurve::X25519,
    SslCurve::SECP256R1,
    SslCurve::SECP384R1,
    SslCurve::SECP521R1,
    SslCurve::FFDHE2048,
    SslCurve::FFDHE3072,
];

/// Firefox 135 delegated_credentials (ext 0x22) sigalg list — Firefox-only.
/// The four ECDSA sigalgs NSS advertises in the delegated-credential ext.
const FIREFOX_DELEGATED_CREDENTIALS: &str = concat!(
    "ecdsa_secp256r1_sha256",
    ":ecdsa_secp384r1_sha384",
    ":ecdsa_secp521r1_sha512",
    ":ecdsa_sha1",
);

/// Firefox 135 record_size_limit (ext 0x1c) value: 0x4001 (16385).
const FIREFOX_RECORD_SIZE_LIMIT: u16 = 0x4001;

/// Firefox 135 extension order (indices into BoringSSL's
/// `BORING_SSLEXTENSION_PERMUTATION` table — same index space the Chrome and
/// Safari permutations use). FIXED order every handshake (NSS does not
/// Fisher-Yates shuffle). 15 extensions → the Firefox `t13d1715h2` JA4 count.
/// Index map (proven from CHROME_/SAFARI_ permutations + boring2 ext table):
/// 0=SNI, 1=ECH, 2=ext_master_secret, 3=renegotiate, 4=supported_groups,
/// 5=ec_point_formats, 6=session_ticket, 7=ALPN, 8=status_request,
/// 9=signature_algorithms, 14=key_share, 15=psk_kex_modes, 17=supported_versions,
/// 22=delegated_credentials, 26=record_size_limit. Order verified against a
/// reference Firefox 135 TLS capture — iterate if the JA4 ext-hash diverges.
const FIREFOX_EXTENSION_PERMUTATION: &[u8] = &[
    0,  // server_name
    2,  // extended_master_secret
    3,  // renegotiation_info
    4,  // supported_groups
    5,  // ec_point_formats
    6,  // session_ticket
    7,  // ALPN
    8,  // status_request
    22, // delegated_credentials (0x22) — Firefox-only
    14, // key_share
    17, // supported_versions
    9,  // signature_algorithms
    15, // psk_key_exchange_modes
    25, // record_size_limit (0x1c) — Firefox-only (boring2 perm-table index 25)
    1,  // encrypted_client_hello (ECH grease)
];

/// ALPN protocols: h2 + http/1.1
const ALPN_PROTOS: &[u8] = b"\x02h2\x08http/1.1";

/// Chrome extension permutation (indices into BoringSSL kExtensions table).
/// 16 extensions matching a verified Chrome 147+ macOS arm64 reference capture
/// (wire-identical through Chrome 160).
///
/// **Real Chrome shuffling behavior** (per Fastly TLS Fingerprinting blog
/// + Chromestatus 5124606246518784 + BoringSSL `ssl_setup_extension_permutation`
/// source): Chrome shuffles ALL non-PSK extensions with a single Fisher-Yates
/// pass — there is no documented bucket structure. The only positional
/// constraint is psk_key_exchange_modes / pre_shared_key being last (BoringSSL
/// enforces this). The previous 3-bucket scheme was folklore from earlier
/// public RE work; it reduced shuffle entropy by ~720,000× and put
/// signature_algorithms always at position 16 — a deterministic positional
/// pattern that per-handshake classifiers can detect as anomalous.
const CHROME_EXTENSION_PERMUTATION: &[u8] = &[
    14, // key_share (51)
    1,  // encrypted_client_hello (65037)
    4,  // supported_groups (10)
    11, // certificate_timestamp (18)
    15, // psk_key_exchange_modes (45)
    2,  // extended_master_secret (23)
    24, // application_settings_new (17613)
    21, // cert_compression (27)
    17, // supported_versions (43)
    0,  // server_name (0)
    3,  // renegotiate (65281)
    5,  // ec_point_formats (11)
    8,  // status_request (5)
    7,  // application_layer_protocol_negotiation (16)
    6,  // session_ticket (35)
    9,  // signature_algorithms (13)
];

/// Generate a fresh Fisher-Yates shuffle over all 16 Chrome extensions.
fn shuffled_chrome_extension_permutation() -> Vec<u8> {
    let mut rng = rand::rng();
    let mut permutation = CHROME_EXTENSION_PERMUTATION.to_vec();
    permutation.shuffle(&mut rng);
    permutation
}

/// Mozilla's root certificates, parsed once and shared by every connector.
/// With a parse per connector, certificates were 40 % of the CPU time of
/// loading a small page. A certificate added to the store of one connector
/// would be trusted by all of them, in every session.
static ROOT_STORE: LazyLock<Result<X509Store, String>> = LazyLock::new(|| {
    let mut store = X509StoreBuilder::new().map_err(|e| e.to_string())?;
    for der in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
        let cert =
            X509::from_der(der.as_ref()).map_err(|e| format!("failed to parse root cert: {e}"))?;
        store
            .add_cert(cert)
            .map_err(|e| format!("failed to add root cert: {e}"))?;
    }
    Ok(store.build())
});

/// Build an `SslConnector` configured with the TLS fingerprint matching
/// `profile.device_class` and `profile.browser_name` / `tls_impersonate`.
///
/// Supports primary `"chrome_160"` & `"chrome_160_android"` labels as well as
/// backwards-compatible `"chrome_148"`, `"chrome_148_android"`, `"chrome_147"`,
/// and `"chrome_147_android"` (identical BoringSSL ClientHello compatibility),
/// plus Firefox 135 (NSS) and Safari iOS 18.
pub fn chrome_connector(profile: &StealthProfile) -> Result<SslConnector, NetError> {
    chrome_connector_with_session_cache(profile, None, None)
}

/// Build an `SslConnector` matching `profile`, optionally wired to a
/// per-`HttpClient` [`TlsSessionCache`] for profile-scoped RFC 5077 / TLS 1.3
/// PSK session resumption (skipped for Safari iOS which sets `NO_TICKET`).
pub fn chrome_connector_with_session_cache(
    profile: &StealthProfile,
    session_cache: Option<Arc<TlsSessionCache>>,
    proxy_sig: Option<String>,
) -> Result<SslConnector, NetError> {
    let roots = ROOT_STORE.clone().map_err(NetError::Tls)?;
    connector_with_roots(profile, session_cache, proxy_sig, roots)
}

/// The connector for servers whose certificates `roots` have signed.
fn connector_with_roots(
    profile: &StealthProfile,
    session_cache: Option<Arc<TlsSessionCache>>,
    proxy_sig: Option<String>,
    roots: X509Store,
) -> Result<SslConnector, NetError> {
    // Per-device_class branching.
    //  - Desktop / Android: shared Chrome cipher/sigalg/extension config
    //    (covers chrome_160[_android], chrome_148[_android], chrome_147[_android]).
    //  - MobileIOS: distinct Safari 18 cipher/sigalg/curves + skip Fisher-Yates
    //    extension permutation + zlib cert compression + SslOptions::NO_TICKET.
    //    Per-connection ALPS and ECH grease are also skipped — see
    //    configure_connection() below.
    let is_safari_ios = profile.device_class == DeviceClass::MobileIOS;
    // Firefox wire class: a desktop profile whose browser family is Firefox
    // emits an NSS-class ClientHello (no GREASE, FFDHE groups,
    // delegated_credentials + record_size_limit, fixed extension order)
    // instead of Chrome's. Without this a firefox_135_* profile put a
    // Chrome JA4 under a Firefox UA — an incoherent identity that any JA4↔UA
    // cross-check would flag.
    let is_firefox = profile.browser_name == "Firefox";
    let curves: &[SslCurve] = if is_firefox {
        CURVES_FIREFOX
    } else {
        match profile.device_class {
            DeviceClass::MobileAndroid => CURVES_ANDROID,
            DeviceClass::MobileIOS => CURVES_SAFARI_IOS,
            DeviceClass::Desktop => CURVES_DESKTOP,
        }
    };
    let cipher_list: &str = if is_safari_ios {
        CIPHER_LIST_SAFARI_IOS
    } else if is_firefox {
        CIPHER_LIST_FIREFOX
    } else {
        CIPHER_LIST
    };
    let sigalgs_list: &str = if is_safari_ios {
        SIGALGS_LIST_SAFARI_IOS
    } else if is_firefox {
        SIGALGS_LIST_FIREFOX
    } else {
        SIGALGS_LIST
    };
    // `SslConnector::builder` would first parse the system's own certificate
    // file, only for `ROOT_STORE` to replace it. The builder that skips this
    // also leaves verification off, so it is switched on here.
    let mut builder = SslConnector::no_default_verify_builder(SslMethod::tls())
        .map_err(|e| NetError::Tls(e.to_string()))?;
    builder.set_cert_store(roots);
    builder.set_verify(SslVerifyMode::PEER);

    // Cipher suites (per device_class)
    builder
        .set_cipher_list(cipher_list)
        .map_err(|e| NetError::Tls(e.to_string()))?;

    // Elliptic curves (per device_class)
    builder
        .set_curves(curves)
        .map_err(|e| NetError::Tls(e.to_string()))?;

    // Signature algorithms (per device_class)
    builder
        .set_sigalgs_list(sigalgs_list)
        .map_err(|e| NetError::Tls(e.to_string()))?;

    // ALPN
    builder
        .set_alpn_protos(ALPN_PROTOS)
        .map_err(|e| NetError::Tls(e.to_string()))?;

    // TLS version range. Safari iOS 18.x advertises 4 versions (1.0, 1.1,
    // 1.2, 1.3) in supported_versions per reference Safari iOS captures —
    // visible as a length-difference on the extension. Servers still
    // negotiate 1.3 because no real server speaks 1.0/1.1 anymore, but the
    // ClientHello must advertise all four to fingerprint as Safari.
    let min_version = if is_safari_ios {
        SslVersion::TLS1
    } else {
        SslVersion::TLS1_2
    };
    builder
        .set_min_proto_version(Some(min_version))
        .map_err(|e| NetError::Tls(e.to_string()))?;
    builder
        .set_max_proto_version(Some(SslVersion::TLS1_3))
        .map_err(|e| NetError::Tls(e.to_string()))?;

    // GREASE: Chrome sprinkles GREASE across cipher/group/extension lists;
    // NSS-class Firefox sends NONE. The visible no-GREASE shape is itself a
    // Firefox tell, so disable it for the Firefox arm.
    builder.set_grease_enabled(!is_firefox);

    builder.set_permute_extensions(false);

    builder.enable_ocsp_stapling();
    builder.enable_signed_cert_timestamps();

    // Chrome 131+ and Firefox 132+ both send two key shares
    // (X25519MLKEM768 + X25519).
    builder.set_key_shares_limit(2);

    // Firefox-only extensions: delegated_credentials (0x22) and
    // record_size_limit (0x1c). Both are hard Firefox/NSS signatures absent
    // from every Chrome build. boring2 4.15 exposes them as builder methods.
    if is_firefox {
        builder
            .set_delegated_credentials(FIREFOX_DELEGATED_CREDENTIALS)
            .map_err(|e| NetError::Tls(e.to_string()))?;
        builder.set_record_size_limit(FIREFOX_RECORD_SIZE_LIMIT);
    }

    // Certificate compression. Chrome desktop+Android = Brotli (algo 2).
    // iOS Safari = Zlib (algo 1). Firefox 135 advertises zlib THEN brotli in
    // its compress_certificate ext (NSS order).
    if is_firefox {
        builder
            .add_cert_compression_alg(CertCompressionAlgorithm::Zlib)
            .map_err(|e| NetError::Tls(e.to_string()))?;
        builder
            .add_cert_compression_alg(CertCompressionAlgorithm::Brotli)
            .map_err(|e| NetError::Tls(e.to_string()))?;
    } else {
        let cert_compress_alg = if is_safari_ios {
            CertCompressionAlgorithm::Zlib
        } else {
            CertCompressionAlgorithm::Brotli
        };
        builder
            .add_cert_compression_alg(cert_compress_alg)
            .map_err(|e| NetError::Tls(e.to_string()))?;
    }

    // iOS Safari does not send the session_ticket extension at all.
    // SslOptions::NO_TICKET tells BoringSSL to omit the extension entirely
    // (vs sending it with a stale ticket).
    if is_safari_ios {
        builder.set_options(SslOptions::NO_TICKET);
    } else if let Some(ref cache) = session_cache {
        builder
            .set_session_cache_mode(SslSessionCacheMode::CLIENT | SslSessionCacheMode::NO_INTERNAL);
        let cache_for_cb = Arc::clone(cache);
        builder.set_new_session_callback(move |ssl, session| {
            let Some(key_idx) = ssl_session_key_index() else {
                return;
            };
            let Some(key) = ssl.ex_data(key_idx).cloned() else {
                return;
            };
            if let Ok(der) = session.to_der() {
                let ttl = Duration::from_secs(u64::from(session.timeout()).max(1));
                cache_for_cb.store_ticket(key, der, ttl);
            }
        });
        if let Some(ctx_idx) = ctx_session_binding_index() {
            builder.set_ex_data(
                ctx_idx,
                ConnectorSessionBinding {
                    cache: Arc::clone(cache),
                    proxy_sig: proxy_sig.unwrap_or_else(|| "direct".to_string()),
                },
            );
        }
    }

    let connector = builder.build();
    if !is_safari_ios && let Some(cache) = session_cache {
        cache.bind_ctx(connector.context().as_ptr() as usize);
    }

    // Extension order:
    //  - Chrome: per-handshake Fisher-Yates shuffle of all 16 desktop extensions
    //  - Safari iOS: FIXED order (same every handshake) — Phase D
    //    upgrade. Set Safari's specific 13-extension order via the same
    //    permutation API. PADDING positional ordering still requires raw
    //    extension injection (deferred); BoringSSL auto-emits PADDING when
    //    ClientHello length crosses ~512 bytes, which our Safari profile
    //    typically does.
    let permutation = if is_safari_ios {
        SAFARI_IOS_EXTENSION_PERMUTATION.to_vec()
    } else if is_firefox {
        // Firefox/NSS emits a FIXED extension order every handshake (no
        // Fisher-Yates), like Safari — use the Firefox order verbatim.
        FIREFOX_EXTENSION_PERMUTATION.to_vec()
    } else {
        shuffled_chrome_extension_permutation()
    };
    // SAFETY: BoringSSL's `SSL_CTX_set_extension_permutation` reads
    // `len` consecutive `uint8_t` from `ptr` and copies them into the
    // SSL_CTX. `permutation` is a contiguous `Vec<u8>` that lives
    // for the duration of this call; `permutation.as_ptr()` and
    // `permutation.len()` are an exact, in-bounds, non-null
    // pair. `connector.context()` is a live `SslContext` we just
    // built — its `as_ptr()` returns a non-null pointer valid for
    // the call. No aliasing concern: BoringSSL only reads the
    // permutation buffer.
    unsafe {
        boring_sys2::SSL_CTX_set_extension_permutation(
            connector.context().as_ptr(),
            permutation.as_ptr(),
            permutation.len(),
        );
    }

    Ok(connector)
}

/// Configure a per-connection TLS session with ALPS, ECH GREASE, and SNI.
/// Per-`profile.device_class` branching:
///  - Desktop / Android: ECH grease + ALPS HTTP/2 SETTINGS payload
///  - MobileIOS: skip BOTH (Safari has neither)
pub fn configure_connection(
    connector: &SslConnector,
    profile: &StealthProfile,
    domain: &str,
) -> Result<ConnectConfiguration, NetError> {
    let mut config = connector
        .configure()
        .map_err(|e| NetError::Tls(e.to_string()))?;

    let is_safari_ios = profile.device_class == DeviceClass::MobileIOS;
    let is_firefox = profile.browser_name == "Firefox";

    if !is_safari_ios {
        // ECH GREASE — Chrome desktop+Android AND Firefox all send it.
        // Safari does not.
        config.set_enable_ech_grease(true);
    }

    if !is_safari_ios && !is_firefox {
        // Application-layer settings (ALPS) for HTTP/2.
        // Chrome sends 4 settings: 1, 2, 4, 6 (identical Chrome 147–160).
        // Safari has no ALPS extension at all — skip entirely on iOS.
        // Firefox has no ALPS extension either — skip for the Firefox arm.
        let alps_payload: &[u8] = &[
            // SETTINGS frame (Length 24, Type 4, Flags 0, Stream 0)
            0x00, 0x00, 0x18, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, // ID 1: 65536
            0x00, 0x01, 0x00, 0x01, 0x00, 0x00, // ID 2: 0
            0x00, 0x02, 0x00, 0x00, 0x00, 0x00, // ID 4: 6291456
            0x00, 0x04, 0x00, 0x60, 0x00, 0x00, // ID 6: 262144
            0x00, 0x06, 0x00, 0x04, 0x00, 0x00,
            // Empty ACCEPT_CH frame (Length 0, Type 0x89, Flags 0, Stream 0)
            0x00, 0x00, 0x00, 0x89, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];

        // SAFETY: BoringSSL's `SSL_add_application_settings` reads the
        // ALPN name (`b"h2"`, length 2) and the ALPS payload buffer
        // (`alps_payload` — a contiguous static slice we built above);
        // both are valid, contiguous, non-null, and live for the
        // entire call. `config.as_ptr()` returns a non-null pointer
        // to the live `SslContext` we own here. BoringSSL only reads
        // these buffers; it copies the data into the SSL_CTX, no
        // ownership transfer.
        unsafe {
            if boring_sys2::SSL_add_application_settings(
                config.as_ptr(),
                b"h2".as_ptr(),
                2,
                alps_payload.as_ptr(),
                alps_payload.len(),
            ) != 1
            {
                return Err(NetError::Tls("failed to add ALPS settings".into()));
            }
        }
        config.set_alps_use_new_codepoint(true);
    }

    // SNI is the same for all profiles.
    let sni_domain = domain.trim_start_matches('[').trim_end_matches(']');
    if sni_domain.parse::<std::net::IpAddr>().is_ok() {
        config.set_use_server_name_indication(false);
    } else {
        config
            .set_hostname(sni_domain)
            .map_err(|e| NetError::Tls(e.to_string()))?;
    }

    Ok(config)
}

/// Establish a TLS connection to `domain` using the provided `SslConnector`.
pub async fn connect_tls(
    connector: &SslConnector,
    profile: &StealthProfile,
    domain: &str,
    stream: TcpStream,
) -> Result<SslStream<TcpStream>, NetError> {
    let is_proxied = ctx_session_binding_index()
        .and_then(|idx| connector.context().ex_data(idx))
        .is_some_and(|b| b.proxy_sig != "direct");
    let port = if is_proxied {
        443
    } else {
        stream.peer_addr().map(|a| a.port()).unwrap_or(443)
    };
    connect_tls_for_target(connector, profile, domain, port, stream).await
}

/// Establish a TLS connection to `(domain, target_port)` using `connector`,
/// applying profile-scoped session ticket resumption when bound.
pub async fn connect_tls_for_target(
    connector: &SslConnector,
    profile: &StealthProfile,
    domain: &str,
    target_port: u16,
    stream: TcpStream,
) -> Result<SslStream<TcpStream>, NetError> {
    let config = configure_connection(connector, profile, domain)?;
    let sni_domain = domain.trim_start_matches('[').trim_end_matches(']');
    let mut ssl = config
        .into_ssl(sni_domain)
        .map_err(|e| NetError::Tls(format!("TLS setup failed: {e}")))?;

    let is_safari_ios = profile.device_class == DeviceClass::MobileIOS;
    if !is_safari_ios
        && let Some(ctx_idx) = ctx_session_binding_index()
        && let Some(binding) = connector.context().ex_data(ctx_idx)
    {
        let key = TlsSessionKey::new(
            sni_domain,
            target_port,
            ALPN_SIG_H2_H1,
            binding.proxy_sig.clone(),
            profile,
        );
        if let Some(key_idx) = ssl_session_key_index() {
            ssl.set_ex_data(key_idx, key.clone());
        }
        let ctx_ptr = connector.context().as_ptr() as usize;
        if binding.cache.matches_ctx(ctx_ptr)
            && let Some(der) = binding.cache.take_ticket(&key)
            && let Ok(session) = SslSession::from_der(&der)
        {
            // SAFETY: `session` was deserialized via `SslSession::from_der`
            // from a ticket captured exclusively by this connector's own
            // `SslContext` (`matches_ctx(ctx_ptr)` verified above), and `ssl`
            // is a freshly created pre-handshake `Ssl` owned by that same
            // `connector`.
            let _ = unsafe { ssl.set_session(&session) };
        }
    }

    let tls_t0 = crate::perf_profile::ops_enabled().then(std::time::Instant::now);
    let tls_stream = tokio_boring2::SslStreamBuilder::new(ssl, stream)
        .connect()
        .await
        .map_err(|e| NetError::Tls(format!("TLS handshake failed: {e}")))?;
    if let Some(t0) = tls_t0 {
        let alpn = negotiated_alpn(&tls_stream)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_else(|| "none".to_string());
        let resumed = u8::from(tls_stream.ssl().session_reused());
        crate::perf_profile::record_net_connect(
            domain,
            "tls",
            t0.elapsed().as_micros() as u64,
            format!("alpn={alpn} resumed={resumed}"),
        );
    }
    Ok(tls_stream)
}

/// Returns the negotiated ALPN protocol from a TLS stream, if any.
pub fn negotiated_alpn(stream: &SslStream<TcpStream>) -> Option<&[u8]> {
    stream.ssl().selected_alpn_protocol()
}
