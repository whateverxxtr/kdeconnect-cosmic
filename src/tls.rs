use crate::packet::now_ms;
use anyhow::Result;
use rcgen::{
    CertificateParams, DistinguishedName as RcgenDn, DnType, KeyPair, PKCS_ECDSA_P256_SHA256,
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    ClientConfig, DigitallySignedStruct, DistinguishedName, Error as TlsError, ServerConfig,
    SignatureScheme,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use uuid::Uuid;

pub fn state_dir() -> Result<PathBuf> {
    let base_dir = std::env::var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
            PathBuf::from(home).join(".local/share")
        });
    let dir = base_dir.join("kdeconnect-rs");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn sha256_fingerprint(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    digest
        .iter()
        .map(|b| format!("{:02X}", b))
        .collect::<Vec<_>>()
        .join(":")
}

pub fn short_fingerprint(fp: &str) -> String {
    fp.split(':').take(8).collect::<Vec<_>>().join(":")
}

fn read_der_tlv(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let &tag = data.first()?;
    let &len_byte = data.get(1)?;
    let (len, hdr_len) = if len_byte & 0x80 == 0 {
        (len_byte as usize, 2usize)
    } else {
        let count = (len_byte & 0x7f) as usize;
        if count == 0 || count > 4 || data.len() < 2 + count {
            return None;
        }
        let mut l = 0usize;
        for &b in &data[2..2 + count] {
            l = (l << 8) | (b as usize);
        }
        (l, 2 + count)
    };
    if data.len() < hdr_len + len {
        return None;
    }
    Some((tag, &data[hdr_len..hdr_len + len], &data[hdr_len + len..]))
}

fn extract_cn_from_name(mut name_seq: &[u8]) -> Option<String> {
    // OID 2.5.4.3 (commonName) = 0x55, 0x04, 0x03
    const CN_OID: &[u8] = &[0x55, 0x04, 0x03];
    while !name_seq.is_empty() {
        let (set_tag, mut rdn_set, rest) = read_der_tlv(name_seq)?;
        name_seq = rest;
        if set_tag != 0x31 {
            continue;
        }
        while !rdn_set.is_empty() {
            let (seq_tag, attr, rdn_rest) = read_der_tlv(rdn_set)?;
            rdn_set = rdn_rest;
            if seq_tag != 0x30 {
                continue;
            }
            let (oid_tag, oid_val, after_oid) = read_der_tlv(attr)?;
            if oid_tag == 0x06 && oid_val == CN_OID {
                let (val_tag, val_bytes, _) = read_der_tlv(after_oid)?;
                // UTF8String (0x0c), PrintableString (0x13), IA5String (0x16), T61String (0x14)
                if matches!(val_tag, 0x0c | 0x13 | 0x16 | 0x14) {
                    if let Ok(s) = std::str::from_utf8(val_bytes) {
                        let trimmed = s.trim();
                        if !trimmed.is_empty() {
                            return Some(trimmed.to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

/// X.509 DER sertifikasından Subject CommonName (KDE Connect deviceId) alanını okur.
pub fn extract_cn_from_cert_der(der: &[u8]) -> Option<String> {
    let (cert_tag, cert_val, _) = read_der_tlv(der)?;
    if cert_tag != 0x30 {
        return None;
    }
    let (tbs_tag, mut tbs, _) = read_der_tlv(cert_val)?;
    if tbs_tag != 0x30 {
        return None;
    }
    // Optional [0] EXPLICIT version
    if tbs.first() == Some(&0xa0) {
        let (_, _, rest) = read_der_tlv(tbs)?;
        tbs = rest;
    }
    // serialNumber
    let (_, _, rest) = read_der_tlv(tbs)?;
    // signature algorithm
    let (_, _, rest) = read_der_tlv(rest)?;
    // issuer
    let (_, _, rest) = read_der_tlv(rest)?;
    // validity
    let (_, _, rest) = read_der_tlv(rest)?;
    // subject
    let (subj_tag, subj_val, _) = read_der_tlv(rest)?;
    if subj_tag != 0x30 {
        return None;
    }
    extract_cn_from_name(subj_val)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub device_id: String,
    pub name: String,
    pub fingerprint: String,
    pub paired_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinStatus {
    Trusted,
    Untrusted,
    Mismatch { expected: String },
}

pub struct TrustedStore {
    path: PathBuf,
    peers: RwLock<HashMap<String, TrustedPeer>>,
}

impl TrustedStore {
    pub fn load(dir: &Path) -> Arc<Self> {
        let path = dir.join("trusted_peers.json");
        let peers = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, TrustedPeer>>(&s).ok())
            .unwrap_or_default();
        Arc::new(Self {
            path,
            peers: RwLock::new(peers),
        })
    }

    pub fn verify(&self, device_id: &str, fingerprint: &str) -> PinStatus {
        let guard = self.peers.read().unwrap();
        match guard.get(device_id) {
            Some(peer) if peer.fingerprint.eq_ignore_ascii_case(fingerprint) => PinStatus::Trusted,
            Some(peer) => PinStatus::Mismatch {
                expected: peer.fingerprint.clone(),
            },
            None => PinStatus::Untrusted,
        }
    }

    pub fn pin_peer(&self, device_id: &str, name: &str, fingerprint: &str) -> Result<()> {
        let mut guard = self.peers.write().unwrap();
        guard.insert(
            device_id.to_string(),
            TrustedPeer {
                device_id: device_id.to_string(),
                name: name.to_string(),
                fingerprint: fingerprint.to_string(),
                paired_at_ms: now_ms(),
            },
        );
        self.save_locked(&guard)
    }

    pub fn unpin_peer(&self, device_id: &str) -> Result<()> {
        let mut guard = self.peers.write().unwrap();
        guard.remove(device_id);
        self.save_locked(&guard)
    }

    pub fn list(&self) -> Vec<TrustedPeer> {
        let guard = self.peers.read().unwrap();
        let mut list: Vec<TrustedPeer> = guard.values().cloned().collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.paired_at_ms));
        list
    }

    pub fn lookup_name(&self, device_id: &str) -> Option<String> {
        let guard = self.peers.read().unwrap();
        guard.get(device_id).map(|p| p.name.clone())
    }

    fn save_locked(&self, map: &HashMap<String, TrustedPeer>) -> Result<()> {
        let json = serde_json::to_string_pretty(map)?;
        fs::write(&self.path, json)?;
        Ok(())
    }
}

#[derive(Debug)]
struct KdConnectCertVerifier {
    provider: Arc<CryptoProvider>,
}

impl KdConnectCertVerifier {
    fn new(provider: Arc<CryptoProvider>) -> Self {
        Self { provider }
    }
}

impl ServerCertVerifier for KdConnectCertVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

impl ClientCertVerifier for KdConnectCertVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }

    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }
}

pub struct LocalTls {
    pub device_id: String,
    pub local_fingerprint: String,
    pub server_cfg: Arc<ServerConfig>,
    pub client_cfg: Arc<ClientConfig>,
    pub trusted_store: Arc<TrustedStore>,
    pub dir: PathBuf,
}

#[allow(deprecated)]
pub fn load_or_create_tls() -> Result<LocalTls> {
    let dir = state_dir()?;
    let id_path = dir.join("device_id.txt");
    let cert_path = dir.join("cert.der");
    let key_path = dir.join("key.der");

    let (device_id, cert_bytes, key_bytes) =
        if id_path.exists() && cert_path.exists() && key_path.exists() {
            (
                fs::read_to_string(&id_path)?.trim().to_string(),
                fs::read(&cert_path)?,
                fs::read(&key_path)?,
            )
        } else {
            let id = Uuid::new_v4().to_string().replace('-', "_");
            let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
            let mut params = CertificateParams::new(vec!["kdeconnect.local".to_string()])?;
            let mut dn = RcgenDn::new();
            dn.push(DnType::CommonName, id.as_str());
            params.distinguished_name = dn;

            let cert = params.self_signed(&key_pair)?;
            let cert_bytes = cert.der().to_vec();
            let key_bytes = key_pair.serialize_der();

            fs::write(&id_path, &id)?;
            fs::write(&cert_path, &cert_bytes)?;
            fs::write(&key_path, &key_bytes)?;
            (id, cert_bytes, key_bytes)
        };

    let local_fingerprint = sha256_fingerprint(&cert_bytes);
    let cert_der = CertificateDer::from(cert_bytes);
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_bytes));

    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(KdConnectCertVerifier::new(provider.clone()));

    let server_cfg = ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(verifier.clone())
        .with_single_cert(vec![cert_der.clone()], key_der.clone_key())?;

    let client_cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![cert_der], key_der)?;

    let trusted_store = TrustedStore::load(&dir);

    Ok(LocalTls {
        device_id,
        local_fingerprint,
        server_cfg: Arc::new(server_cfg),
        client_cfg: Arc::new(client_cfg),
        trusted_store,
        dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_common_name_from_self_signed_cert() {
        let id = "11223344_5566_4777_8888_99aabbccddee";
        let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let mut params = CertificateParams::new(vec!["kdeconnect.local".to_string()]).unwrap();
        let mut dn = RcgenDn::new();
        dn.push(DnType::CommonName, id);
        params.distinguished_name = dn;
        let cert = params.self_signed(&key_pair).unwrap();
        assert_eq!(extract_cn_from_cert_der(cert.der().as_ref()).as_deref(), Some(id));
    }
}

