use anyhow::{Context, Result};
use rcgen::{CertificateParams, DistinguishedName, KeyPair, PKCS_ED25519};
use ring::digest::{SHA256, digest};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, ServerConfig, SignatureScheme};
use std::fs;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub struct DeviceIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub fingerprint: [u8; 32],
}

pub fn cert_fingerprint(cert_der: &[u8]) -> [u8; 32] {
    let d = digest(&SHA256, cert_der);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

pub fn parse_hex_32(s: &str) -> Result<[u8; 32]> {
    let clean: String = s.chars().filter(|c| *c != ':' && *c != ' ').collect();
    if clean.len() != 64 {
        anyhow::bail!("expected 64 hex chars for SHA-256 fingerprint");
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&clean[i * 2..i * 2 + 2], 16)
            .with_context(|| format!("invalid hex byte at index {i}"))?;
    }
    Ok(out)
}

pub fn generate_identity(device_name: &str) -> Result<DeviceIdentity> {
    let key = KeyPair::generate_for(&PKCS_ED25519).context("generate Ed25519 key")?;
    let mut params = CertificateParams::new(vec!["rlsend.local".to_string()])?;
    let mut dn = DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, device_name);
    params.distinguished_name = dn;
    let cert = params.self_signed(&key).context("self-sign certificate")?;
    let cert_der = cert.der().to_vec();
    let key_der = key.serialize_der();
    let fingerprint = cert_fingerprint(&cert_der);
    Ok(DeviceIdentity {
        cert_der,
        key_der,
        fingerprint,
    })
}

pub fn load_or_create_identity(dir: &Path, device_name: &str) -> Result<DeviceIdentity> {
    let cert_path = dir.join("cert.der");
    let key_path = dir.join("key.der");
    if cert_path.exists() && key_path.exists() {
        let cert_der = fs::read(&cert_path).context("read cert.der")?;
        let key_der = fs::read(&key_path).context("read key.der")?;
        let fingerprint = cert_fingerprint(&cert_der);
        return Ok(DeviceIdentity {
            cert_der,
            key_der,
            fingerprint,
        });
    }
    fs::create_dir_all(dir).with_context(|| format!("create identity dir {}", dir.display()))?;
    let id = generate_identity(device_name)?;
    fs::write(&cert_path, &id.cert_der).context("write cert.der")?;
    fs::write(&key_path, &id.key_der).context("write key.der")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(id)
}

#[allow(deprecated)] // ring avoids CMake/NASM build requirements on Windows and mobile.
fn tls_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub fn server_config(id: &DeviceIdentity) -> Result<Arc<ServerConfig>> {
    let provider = tls_provider();
    let verifier = Arc::new(SelfSignedClientVerifier {
        provider: provider.clone(),
    });
    let cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![CertificateDer::from(id.cert_der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_der.clone())),
        )?;
    Ok(Arc::new(cfg))
}

pub fn client_config(id: &DeviceIdentity, expected_fp: Option<[u8; 32]>) -> Result<Arc<ClientConfig>> {
    let provider = tls_provider();
    let verifier = Arc::new(SelfSignedServerVerifier {
        provider: provider.clone(),
        expected_fp,
    });
    let cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(
            vec![CertificateDer::from(id.cert_der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_der.clone())),
        )?;
    Ok(Arc::new(cfg))
}

pub fn peer_fingerprint(conn: &rustls::CommonState) -> Option<[u8; 32]> {
    let certs = conn.peer_certificates()?;
    certs.first().map(|c| cert_fingerprint(c.as_ref()))
}

#[derive(Debug)]
struct SelfSignedServerVerifier {
    provider: Arc<CryptoProvider>,
    expected_fp: Option<[u8; 32]>,
}

impl ServerCertVerifier for SelfSignedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsError> {
        if let Some(expected) = self.expected_fp
            && cert_fingerprint(end_entity.as_ref()) != expected
        {
            return Err(TlsError::General("peer certificate fingerprint mismatch".into()));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("TLS 1.2 disabled".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct SelfSignedClientVerifier {
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for SelfSignedClientVerifier {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> std::result::Result<ClientCertVerified, TlsError> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("TLS 1.2 disabled".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}
