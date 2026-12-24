use std::sync::{Arc, Once};

use anyhow::{Context, Result};
use rcgen::generate_simple_self_signed;
use sha2::{Digest, Sha256};
// `ring` is intentionally used so Offcord builds offline/without CMake.
#[allow(deprecated)]
use rustls::crypto::ring::default_provider;
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime},
    ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme,
};

#[allow(deprecated)]
fn provider() -> rustls::crypto::CryptoProvider {
    default_provider()
}

static INIT_PROVIDER: Once = Once::new();

/// Install the `ring` crypto provider for rustls once per process.
pub fn ensure_tls_provider() {
    INIT_PROVIDER.call_once(|| {
        let _ = provider().install_default();
    });
}

/// Generate a self-signed local TLS certificate + private key for LAN transport encryption.
/// NOTE: Peer identity authentication is enforced immediately after TLS setup via
/// mandatory mutual Ed25519 challenge-response (`HandshakeInit`/`Response`/`Confirm`).
fn generate_self_signed_cert(
    device_name: &str,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    let mut sans = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    let clean_host: String = device_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.')
        .collect();
    if !clean_host.is_empty() && clean_host != "localhost" {
        sans.push(clean_host);
    }

    let certified =
        generate_simple_self_signed(sans).context("failed to generate self-signed TLS cert")?;
    let cert_der = certified.cert.der().clone();
    let key_der = PrivateKeyDer::try_from(certified.key_pair.serialize_der())
        .map_err(|e| anyhow::anyhow!("failed to encode TLS private key: {e}"))?;
    Ok((vec![cert_der], key_der))
}

/// SHA-256 of a DER-encoded X.509 certificate. Bound into the Ed25519 handshake
/// transcript so a self-signed TLS server certificate cannot be swapped by an
/// active LAN MITM (the custom verifier accepts self-signed certs by design).
pub fn cert_der_hash(cert: &CertificateDer<'_>) -> [u8; 32] {
    let digest = Sha256::digest(cert.as_ref());
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&digest);
    hash
}

/// Returns the TLS server config together with the SHA-256 hash of its certificate.
pub fn build_server_config(device_name: &str) -> Result<(Arc<ServerConfig>, [u8; 32])> {
    ensure_tls_provider();
    let (certs, key) = generate_self_signed_cert(device_name)?;
    let cert_hash = cert_der_hash(&certs[0]);
    let cfg = ServerConfig::builder_with_provider(Arc::new(provider()))
        .with_safe_default_protocol_versions()
        .context("failed to configure TLS protocol versions")?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("failed to build rustls ServerConfig")?;
    Ok((Arc::new(cfg), cert_hash))
}

pub fn build_client_config() -> Result<Arc<ClientConfig>> {
    ensure_tls_provider();
    let verifier = Arc::new(LanSelfSignedVerifier);
    let cfg = ClientConfig::builder_with_provider(Arc::new(provider()))
        .with_safe_default_protocol_versions()
        .context("failed to configure TLS protocol versions")?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

/// Custom verifier for peer-to-peer LAN connections without a centralized CA.
///
/// SECURITY CONTRACT: This verifier intentionally allows self-signed X.509 certificates
/// so Offcord requires zero internet or certificate authorities. It MUST ALWAYS be paired
/// with Offcord's application-layer mutual Ed25519 challenge-response handshake and TOFU
/// fingerprint pinning before any application payload is trusted or sent.
#[derive(Debug)]
struct LanSelfSignedVerifier;

impl ServerCertVerifier for LanSelfSignedVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}
