//! Web Push delivery: encrypt (RFC 8291 `aes128gcm`) and post with VAPID
//! auth (RFC 8292).
//!
//! The host signs (VAPID) and encrypts for the device, then posts to the
//! push service the browser gave — the UniverLab relay takes no part.
//! A push service answer of 404 or 410 deletes the subscription; every
//! other failure is reported to the caller, which logs it without the
//! endpoint or keys and never fails the graph.

use anyhow::{Context as _, Result};
use base64::Engine as _;

use crate::db::Database;
use crate::remote::push_keys::{VapidKey, VAPID_SUBJECT};

const B64URL: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// Record size the `aes128gcm` header carries; one record per message.
const RECORD_SIZE: u32 = 4096;

/// `TTL` header: one day, so an offline device still gets the outcome.
const PUSH_TTL_SECS: &str = "86400";

/// POST timeout: a slow push service must never stall the graph path.
const POST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether a push `endpoint` may be stored and posted to: `https` on one
/// of the known push services. Anything else is refused as `bad_request`.
pub fn endpoint_allowed(endpoint: &str) -> bool {
    let Some(rest) = endpoint.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("").to_ascii_lowercase();
    if host.is_empty() || host.contains([' ', '@', '?', '#']) {
        return false;
    }
    host == "fcm.googleapis.com"
        || host.ends_with(".push.apple.com")
        || host.ends_with(".push.services.mozilla.com")
        || host.ends_with(".notify.windows.com")
}

/// Decode one subscription's keys from their base64url forms: the
/// uncompressed P-256 point (65 bytes, `0x04` first) and the 16-byte
/// authentication secret. Anything else is refused as `bad_request`.
pub fn decode_subscription_keys(p256dh_b64: &str, auth_b64: &str) -> Result<(Vec<u8>, Vec<u8>)> {
    let p256dh = B64URL
        .decode(p256dh_b64)
        .map_err(|_| anyhow::anyhow!("push subscription key is not valid base64url"))?;
    let auth = B64URL
        .decode(auth_b64)
        .map_err(|_| anyhow::anyhow!("push auth secret is not valid base64url"))?;
    if p256dh.len() != 65 || p256dh[0] != 0x04 {
        return Err(anyhow::anyhow!(
            "push subscription key is not an uncompressed P-256 point"
        ));
    }
    if auth.len() != 16 {
        return Err(anyhow::anyhow!("push auth secret is not 16 bytes"));
    }
    // Reject points that are not on the curve now, not at send time.
    p256::PublicKey::from_sec1_bytes(&p256dh)
        .map_err(|_| anyhow::anyhow!("push subscription key is not a valid P-256 point"))?;
    Ok((p256dh, auth))
}

/// The derived keys for one encryption: the intermediates Appendix A of
/// RFC 8291 names, so the test pins every one of them.
#[derive(Debug, PartialEq, Eq)]
pub struct DerivedKeys {
    /// `ecdh_secret`: the raw ECDH shared secret.
    pub ecdh_secret: Vec<u8>,
    /// `PRK_key`: extracted with the auth secret as salt.
    pub prk_key: Vec<u8>,
    /// `IKM`: expanded with `WebPush: info`.
    pub ikm: Vec<u8>,
    /// `PRK`: extracted with the message salt.
    pub prk: Vec<u8>,
    /// `CEK`: the 16-byte AES content-encryption key.
    pub cek: Vec<u8>,
    /// The 12-byte GCM nonce.
    pub nonce: Vec<u8>,
}

/// Run the RFC 8291 §3.4 key schedule for fixed inputs (the Appendix A
/// test pins it; production passes a random server scalar and salt).
pub fn derive_keys(
    ua_public: &[u8],
    auth_secret: &[u8],
    server_scalar: &[u8],
    server_public: &[u8],
    salt: &[u8],
) -> Result<DerivedKeys> {
    let ecdh_secret = ecdh(server_scalar, ua_public)?;
    let prk_key = hkdf_extract(auth_secret, &ecdh_secret);
    let mut key_info = b"WebPush: info\0".to_vec();
    key_info.extend_from_slice(ua_public);
    key_info.extend_from_slice(server_public);
    let ikm = hkdf_expand(&prk_key, &key_info, 32)?;
    let prk = hkdf_extract(salt, &ikm);
    let cek = hkdf_expand(&prk, b"Content-Encoding: aes128gcm\0", 16)?;
    let nonce = hkdf_expand(&prk, b"Content-Encoding: nonce\0", 12)?;
    Ok(DerivedKeys {
        ecdh_secret,
        prk_key,
        ikm,
        prk,
        cek,
        nonce,
    })
}

/// Encrypt `plaintext` for one subscription with a fresh server keypair
/// and salt, returning the full `aes128gcm` body (header + ciphertext).
pub fn encrypt_for_subscription(
    plaintext: &[u8],
    ua_public: &[u8],
    auth_secret: &[u8],
) -> Result<Vec<u8>> {
    use rand::TryRng as _;
    let mut scalar = [0u8; 32];
    let server_public = loop {
        rand::rngs::SysRng
            .try_fill_bytes(&mut scalar)
            .map_err(|e| anyhow::anyhow!("OS random source failed: {e}"))?;
        if let Ok(secret) = p256::SecretKey::from_slice(&scalar) {
            use p256::elliptic_curve::sec1::ToSec1Point as _;
            break p256::PublicKey::from(&secret)
                .to_sec1_point(false)
                .as_bytes()
                .to_vec();
        }
    };
    let mut salt = [0u8; 16];
    rand::rngs::SysRng
        .try_fill_bytes(&mut salt)
        .map_err(|e| anyhow::anyhow!("OS random source failed: {e}"))?;
    encrypt_with_server_key(
        plaintext,
        ua_public,
        auth_secret,
        &scalar,
        &server_public,
        &salt,
    )
}

/// Encrypt with the given server key and salt (deterministic for tests).
pub fn encrypt_with_server_key(
    plaintext: &[u8],
    ua_public: &[u8],
    auth_secret: &[u8],
    server_scalar: &[u8],
    server_public: &[u8],
    salt: &[u8],
) -> Result<Vec<u8>> {
    let keys = derive_keys(ua_public, auth_secret, server_scalar, server_public, salt)?;
    let mut record = plaintext.to_vec();
    record.push(0x02);
    let ciphertext = aes128gcm_seal(&keys.cek, &keys.nonce, &record)?;
    let mut body = Vec::with_capacity(16 + 4 + 1 + server_public.len() + ciphertext.len());
    body.extend_from_slice(salt);
    body.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    body.push(server_public.len() as u8);
    body.extend_from_slice(server_public);
    body.extend_from_slice(&ciphertext);
    Ok(body)
}

/// Sign the VAPID JWT for `endpoint` at `now_secs`: ES256 over
/// `b64(header).b64(payload)` with `aud` the endpoint's origin and the
/// fixed project `sub` claim. Returns the `Authorization` header value.
pub fn vapid_authorization(vapid: &VapidKey, endpoint: &str, now_secs: i64) -> Result<String> {
    let audience = endpoint_origin(endpoint)?;
    let header = B64URL.encode(r#"{"typ":"JWT","alg":"ES256"}"#);
    let payload = B64URL.encode(format!(
        r#"{{"aud":"{audience}","exp":{},"sub":"{VAPID_SUBJECT}"}}"#,
        now_secs + 12 * 3600
    ));
    let signing_input = format!("{header}.{payload}");
    let signature = vapid.sign_p1363(signing_input.as_bytes());
    Ok(format!(
        "vapid t={signing_input}.{}, k={}",
        B64URL.encode(signature),
        vapid.public_b64url()
    ))
}

/// The `https://host` origin of an endpoint, for the VAPID `aud` claim.
fn endpoint_origin(endpoint: &str) -> Result<String> {
    let rest = endpoint
        .strip_prefix("https://")
        .ok_or_else(|| anyhow::anyhow!("push endpoint is not https"))?;
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() {
        return Err(anyhow::anyhow!("push endpoint has no host"));
    }
    Ok(format!("https://{host}"))
}

/// What one POST attempt concluded: delivered, or the subscription is
/// dead and must be deleted. Every other failure is an `Err`.
#[derive(Debug, PartialEq, Eq)]
pub enum PostOutcome {
    Sent,
    Gone,
}

/// POST one encrypted body with a prebuilt VAPID `Authorization` header
/// (see [`vapid_authorization`]). Redirects are never followed: the
/// endpoint was allowlisted at subscribe time and a redirect would
/// leave it.
pub fn post_push(
    client: &reqwest::blocking::Client,
    endpoint: &str,
    authorization: &str,
    body: &[u8],
) -> Result<PostOutcome> {
    use reqwest::header::{AUTHORIZATION, CONTENT_ENCODING};
    let response = client
        .post(endpoint)
        .header(AUTHORIZATION, authorization)
        .header(CONTENT_ENCODING, "aes128gcm")
        .header("TTL", PUSH_TTL_SECS)
        .body(body.to_vec())
        .send()
        .with_context(|| "push POST failed")?;
    let status = response.status().as_u16();
    if (200..300).contains(&status) {
        Ok(PostOutcome::Sent)
    } else if status == 404 || status == 410 {
        Ok(PostOutcome::Gone)
    } else {
        Err(anyhow::anyhow!("push service answered {status}"))
    }
}

/// A blocking client that never follows redirects and gives up fast.
pub fn push_client() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(POST_TIMEOUT)
        .build()
        .context("could not build the push client")
}

/// Encrypt `plaintext` for `device_id` and POST it. No subscription is
/// a no-op; a 404/410 deletes the subscription. Errors never carry the
/// endpoint or keys — the caller logs only the device id.
pub fn deliver_to_device(
    db: &Database,
    vapid: &VapidKey,
    client: &reqwest::blocking::Client,
    device_id: &str,
    plaintext: &[u8],
) -> Result<PostOutcome> {
    let Some(sub) = db.get_push_subscription(device_id)? else {
        return Ok(PostOutcome::Sent);
    };
    if !endpoint_allowed(&sub.endpoint) {
        db.delete_push_subscription(device_id)?;
        return Ok(PostOutcome::Gone);
    }
    let body = encrypt_for_subscription(plaintext, &sub.p256dh, &sub.auth)?;
    let now = chrono::Utc::now().timestamp();
    let authorization = vapid_authorization(vapid, &sub.endpoint, now)?;
    let outcome = post_push(client, &sub.endpoint, &authorization, &body)?;
    apply_post_outcome(db, device_id, outcome)
}

/// Apply one POST outcome to the store: a 404/410 (`Gone`) deletes the
/// subscription; anything else leaves it alone.
fn apply_post_outcome(db: &Database, device_id: &str, outcome: PostOutcome) -> Result<PostOutcome> {
    if outcome == PostOutcome::Gone {
        db.delete_push_subscription(device_id)?;
    }
    Ok(outcome)
}

fn ecdh(our_scalar: &[u8], peer_sec1: &[u8]) -> Result<Vec<u8>> {
    let peer = p256::PublicKey::from_sec1_bytes(peer_sec1)
        .map_err(|_| anyhow::anyhow!("push subscription key is not a valid P-256 point"))?;
    let secret = p256::SecretKey::from_slice(our_scalar)
        .map_err(|_| anyhow::anyhow!("push server key is not a valid P-256 scalar"))?;
    Ok(secret.diffie_hellman(&peer).raw_secret_bytes().to_vec())
}

fn hkdf_extract(salt: &[u8], ikm: &[u8]) -> Vec<u8> {
    use hkdf::Hkdf;
    let (prk, _) = Hkdf::<sha2::Sha256>::extract(Some(salt), ikm);
    prk.as_slice().to_vec()
}

fn hkdf_expand(prk: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>> {
    use hkdf::Hkdf;
    let hkdf = Hkdf::<sha2::Sha256>::from_prk(prk)
        .map_err(|_| anyhow::anyhow!("push key derivation failed"))?;
    let mut out = vec![0u8; len];
    hkdf.expand(info, &mut out)
        .map_err(|_| anyhow::anyhow!("push key derivation failed"))?;
    Ok(out)
}

fn aes128gcm_seal(key: &[u8], nonce: &[u8], record: &[u8]) -> Result<Vec<u8>> {
    use aes_gcm::aead::{Aead, KeyInit as _};
    let cipher = aes_gcm::Aes128Gcm::new_from_slice(key)
        .map_err(|_| anyhow::anyhow!("push key derivation failed"))?;
    cipher
        .encrypt(aes_gcm::Nonce::from_slice(nonce), record)
        .map_err(|_| anyhow::anyhow!("push encryption failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Strip the whitespace the RFC's base64url values carry.
    fn unb64url(value: &str) -> Vec<u8> {
        let compact: String = value.chars().filter(|c| !c.is_whitespace()).collect();
        B64URL.decode(&compact).expect("valid base64url")
    }

    /// RFC 8291 Appendix A: every intermediate value must match, so a
    /// wrong key schedule fails here instead of against a live browser.
    #[test]
    fn rfc8291_appendix_a_intermediates_match() {
        let plaintext = unb64url("V2hlbiBJIGdyb3cgdXAsIEkgd2FudCB0byBiZSBhIHdhdGVybWVsb24");
        let as_public = unb64url(
            "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8",
        );
        let as_private = unb64url("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw");
        let ua_public = unb64url(
            "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
        );
        let salt = unb64url("DGv6ra1nlYgDCS1FRnbzlw");
        let auth = unb64url("BTBZMqHH6r4Tts7J_aSIgg");

        let keys = derive_keys(&ua_public, &auth, &as_private, &as_public, &salt).expect("derive");
        assert_eq!(
            B64URL.encode(&keys.ecdh_secret),
            "kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs"
        );
        assert_eq!(
            B64URL.encode(&keys.prk_key),
            "Snr3JMxaHVDXHWJn5wdC52WjpCtd2EIEGBykDcZW32k"
        );
        assert_eq!(
            B64URL.encode(&keys.ikm),
            "S4lYMb_L0FxCeq0WhDx813KgSYqU26kOyzWUdsXYyrg"
        );
        assert_eq!(
            B64URL.encode(&keys.prk),
            "09_eUZGrsvxChDCGRCdkLiDXrReGOEVeSCdCcPBSJSc"
        );
        assert_eq!(B64URL.encode(&keys.cek), "oIhVW04MRdy2XN9CiKLxTg");
        assert_eq!(B64URL.encode(&keys.nonce), "4h_95klXJ5E_qnoN");

        let body = encrypt_with_server_key(
            &plaintext,
            &ua_public,
            &auth,
            &as_private,
            &as_public,
            &salt,
        )
        .expect("encrypt");
        let expected_header = unb64url(
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8",
        );
        assert_eq!(&body[..expected_header.len()], expected_header.as_slice());
        let expected_ciphertext = unb64url(
            "8pfeW0KbunFT06SuDKoJH9Ql87S1QUrdirN6GcG7sFz1y1sqLgVi1VhjVkHsUoEsbI_0LpXMuGvnzQ",
        );
        assert_eq!(
            &body[expected_header.len()..],
            expected_ciphertext.as_slice()
        );
    }

    #[test]
    fn endpoint_allowlist_accepts_only_known_https_hosts() {
        for endpoint in [
            "https://fcm.googleapis.com/fcm/send/abc",
            "https://web.push.apple.com/abc",
            "https://updates.push.services.mozilla.com/wpush/v2/abc",
            "https://db5.notify.windows.com/?token=abc",
        ] {
            assert!(endpoint_allowed(endpoint), "{endpoint} must be accepted");
        }
        for endpoint in [
            "http://fcm.googleapis.com/x",
            "https://evil.com/x",
            "https://fcm.googleapis.com.evil.com/x",
            "https://push.apple.com/x",
            "https://example.push.services.mozilla.com.evil.com/x",
            "",
            "not a url",
            "https://",
            "https://fcm.googleapis.com:443/x.evil?https://fcm.googleapis.com",
        ] {
            assert!(!endpoint_allowed(endpoint), "{endpoint} must be refused");
        }
    }

    #[test]
    fn subscription_keys_must_be_a_point_and_16_byte_secret() {
        let point = "B".to_string() + &"A".repeat(85) + "=";
        let auth = B64URL.encode([0x07; 16]);
        assert!(decode_subscription_keys(&point, &auth).is_err());
        let bad_len = B64URL.encode([0x04; 64]);
        assert!(decode_subscription_keys(&bad_len, &auth).is_err());
        let bad_auth = B64URL.encode([0x07; 15]);
        let good_point = {
            let signing = p256::ecdsa::SigningKey::from_slice(&[0x11; 32]).expect("scalar");
            B64URL.encode(signing.verifying_key().to_sec1_point(false).as_bytes())
        };
        assert!(decode_subscription_keys(&good_point, &bad_auth).is_err());
        let (point_bytes, auth_bytes) =
            decode_subscription_keys(&good_point, &auth).expect("valid");
        assert_eq!(point_bytes.len(), 65);
        assert_eq!(auth_bytes, vec![0x07; 16]);
    }

    #[test]
    fn vapid_authorization_signs_an_es256_jwt_for_the_origin() {
        let dir = tempfile::tempdir().expect("tempdir");
        let vapid = VapidKey::load_or_create(dir.path()).expect("vapid");
        let header = vapid_authorization(
            &vapid,
            "https://fcm.googleapis.com/fcm/send/x",
            1_700_000_000,
        )
        .expect("jwt");
        let (params, key) = header
            .strip_prefix("vapid ")
            .expect("vapid scheme")
            .split_once(", k=")
            .expect("k parameter");
        let jwt = params.strip_prefix("t=").expect("t parameter");
        assert_eq!(key, vapid.public_b64url());
        let mut parts = jwt.splitn(3, '.');
        let payload: serde_json::Value = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(parts.nth(1).expect("payload"))
                .expect("b64 payload"),
        )
        .expect("json payload");
        assert_eq!(payload["aud"], "https://fcm.googleapis.com");
        assert_eq!(payload["sub"], VAPID_SUBJECT);
        assert!(payload["exp"].as_i64().expect("exp") > 1_700_000_000);
    }

    /// One-shot HTTP responder for the delivery tests: answers every
    /// connection with `status` until the guard drops.
    struct CannedServer {
        port: u16,
        _thread: std::thread::JoinHandle<()>,
    }

    fn canned_server(status: &str) -> CannedServer {
        canned_server_with_headers(status, "Content-Length: 0")
    }

    /// A canned responder with extra header lines (e.g. a `Location`),
    /// for the delivery tests that need more than a bare status.
    fn canned_server_with_headers(status: &str, extra_headers: &str) -> CannedServer {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let status = status.to_string();
        let extra_headers = extra_headers.to_string();
        let thread = std::thread::spawn(move || {
            listener.set_nonblocking(false).ok();
            for stream in listener.incoming().take(8) {
                let Ok(mut stream) = stream else { break };
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut buf = vec![0u8; 8192];
                let mut seen = 0;
                while seen < buf.len() {
                    let Ok(read) = stream.read(&mut buf[seen..]) else {
                        break;
                    };
                    if read == 0 {
                        break;
                    }
                    seen += read;
                    if buf[..seen].windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let reply =
                    format!("HTTP/1.1 {status}\r\n{extra_headers}\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        CannedServer {
            port,
            _thread: thread,
        }
    }

    /// The subscription key the delivery tests encrypt to.
    fn test_point() -> Vec<u8> {
        let signing = p256::ecdsa::SigningKey::from_slice(&[0x11; 32]).expect("scalar");
        signing
            .verifying_key()
            .to_sec1_point(false)
            .as_bytes()
            .to_vec()
    }

    /// POST one body to a canned server and read the outcome,
    /// without touching the store.
    fn post_once(status: &str) -> PostOutcome {
        let server = canned_server(status);
        let endpoint = format!("http://127.0.0.1:{}/push/abc", server.port);
        let client = push_client().expect("client");
        let body = encrypt_for_subscription(b"hello", &test_point(), &[0x07; 16]).expect("encrypt");
        post_push(&client, &endpoint, "vapid t=test, k=test", &body).expect("post")
    }

    #[test]
    fn post_maps_gone_and_success_statuses() {
        assert_eq!(post_once("404 Not Found"), PostOutcome::Gone);
        assert_eq!(post_once("410 Gone"), PostOutcome::Gone);
        assert_eq!(post_once("201 Created"), PostOutcome::Sent);
    }

    #[test]
    fn redirects_are_never_followed() {
        // The redirect target answers 201: following the redirect would
        // report `Sent`, so an error proves the client stayed put.
        let target = canned_server("201 Created");
        let redirect = canned_server_with_headers(
            "302 Found",
            &format!(
                "Location: http://127.0.0.1:{}/push/abc\r\nContent-Length: 0",
                target.port
            ),
        );
        let endpoint = format!("http://127.0.0.1:{}/push/abc", redirect.port);
        let client = push_client().expect("client");
        let body = encrypt_for_subscription(b"hello", &test_point(), &[0x07; 16]).expect("encrypt");
        assert!(
            post_push(&client, &endpoint, "vapid t=test, k=test", &body).is_err(),
            "a redirect must surface as an error, never be followed"
        );
    }

    #[test]
    fn other_statuses_are_errors() {
        let server = canned_server("500 Internal Server Error");
        let endpoint = format!("http://127.0.0.1:{}/push/abc", server.port);
        let client = push_client().expect("client");
        let body = encrypt_for_subscription(b"hello", &test_point(), &[0x07; 16]).expect("encrypt");
        assert!(post_push(&client, &endpoint, "vapid t=test, k=test", &body).is_err());
    }

    #[test]
    fn gone_outcome_deletes_the_subscription_sent_keeps_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::new(&dir.path().join("test.db")).expect("database");
        let stored = || crate::db::push_subscriptions::PushSubscription {
            device_id: "device1".to_string(),
            endpoint: "https://fcm.googleapis.com/x".to_string(),
            p256dh: test_point(),
            auth: vec![0x07; 16],
        };
        db.upsert_push_subscription(&stored()).expect("subscribe");
        assert_eq!(
            apply_post_outcome(&db, "device1", PostOutcome::Gone).expect("apply"),
            PostOutcome::Gone
        );
        assert!(db.get_push_subscription("device1").expect("get").is_none());

        db.upsert_push_subscription(&stored()).expect("subscribe");
        assert_eq!(
            apply_post_outcome(&db, "device1", PostOutcome::Sent).expect("apply"),
            PostOutcome::Sent
        );
        assert!(db.get_push_subscription("device1").expect("get").is_some());
    }

    #[test]
    fn deliver_skips_missing_and_prunes_disallowed_endpoints() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::new(&dir.path().join("test.db")).expect("database");
        let vapid = VapidKey::load_or_create(dir.path()).expect("vapid");
        let client = push_client().expect("client");
        assert_eq!(
            deliver_to_device(&db, &vapid, &client, "nobody", b"hello").expect("noop"),
            PostOutcome::Sent
        );

        db.upsert_push_subscription(&crate::db::push_subscriptions::PushSubscription {
            device_id: "device1".to_string(),
            endpoint: "http://127.0.0.1:1/push/abc".to_string(),
            p256dh: test_point(),
            auth: vec![0x07; 16],
        })
        .expect("subscribe");
        assert_eq!(
            deliver_to_device(&db, &vapid, &client, "device1", b"hello").expect("prune"),
            PostOutcome::Gone
        );
        assert!(db.get_push_subscription("device1").expect("get").is_none());
    }
}
