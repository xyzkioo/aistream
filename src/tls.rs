use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use chrono::{Datelike, Duration, Utc};
use rcgen::{date_time_ymd, CertificateParams, DnType, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::crypto::ring::sign::any_supported_type;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::ServerConfig;
use tracing::{debug, info, warn};

/// Dynamic TLS certificate resolver that caches cert/key on disk and hot-reloads
/// SAN entries whenever the host switches Wi-Fi/hotspot networks.
pub struct DynamicCertResolver {
    certs_dir: PathBuf,
    current: RwLock<(BTreeSet<String>, Arc<CertifiedKey>)>,
}

impl fmt::Debug for DynamicCertResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamicCertResolver")
            .field("certs_dir", &self.certs_dir)
            .finish()
    }
}

impl DynamicCertResolver {
    pub fn new(certs_dir: PathBuf, initial_ips: &[String]) -> Result<Self> {
        fs::create_dir_all(&certs_dir)
            .with_context(|| format!("failed to create certs dir {}", certs_dir.display()))?;
        let ip_set = normalize_ips(initial_ips);
        let certified_key = load_or_generate_cert(&certs_dir, &ip_set)?;
        Ok(Self {
            certs_dir,
            current: RwLock::new((ip_set, certified_key)),
        })
    }

    /// Ensure all supplied LAN IPs are present in the active TLS certificate SANs.
    /// If a new IP appeared (e.g. switched to phone hotspot), regenerate and hot-swap in memory.
    pub fn ensure_ips(&self, ips: &[String]) -> Result<()> {
        let incoming = normalize_ips(ips);
        {
            let guard = self.current.read().expect("cert lock poisoned");
            if incoming.is_subset(&guard.0) {
                return Ok(());
            }
        }

        let mut merged = {
            let guard = self.current.read().expect("cert lock poisoned");
            guard.0.clone()
        };
        merged.extend(incoming);

        let new_key = generate_and_save_cert(&self.certs_dir, &merged)?;
        let mut guard = self.current.write().expect("cert lock poisoned");
        let ips_vec: Vec<&String> = merged.iter().collect();
        info!(san_ips = ?ips_vec, "检测到局域网 IP 变化，已热更新本地 HTTPS SAN 证书");
        *guard = (merged, new_key);
        Ok(())
    }

    pub fn build_server_config(self: &Arc<Self>) -> Result<Arc<ServerConfig>> {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut cfg = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .context("failed to select TLS protocol versions")?
            .with_no_client_auth()
            .with_cert_resolver(self.clone());
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(cfg))
    }
}

impl ResolvesServerCert for DynamicCertResolver {
    fn resolve(&self, _client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.current.read().ok().map(|guard| guard.1.clone())
    }
}

fn normalize_ips(ips: &[String]) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for ip in ips {
        let trimmed = ip.trim();
        if !trimmed.is_empty() && trimmed.parse::<std::net::IpAddr>().is_ok() {
            set.insert(trimmed.to_owned());
        }
    }
    set
}

fn load_or_generate_cert(certs_dir: &Path, ips: &BTreeSet<String>) -> Result<Arc<CertifiedKey>> {
    let cert_file = certs_dir.join("cert.pem");
    let key_file = certs_dir.join("key.pem");
    let meta_file = certs_dir.join("ips.json");

    if cert_file.is_file() && key_file.is_file() && meta_file.is_file() {
        if let Ok(meta_text) = fs::read_to_string(&meta_file) {
            if let Ok(saved_ips) = serde_json::from_str::<Vec<String>>(&meta_text) {
                let saved_set: BTreeSet<String> = saved_ips.into_iter().collect();
                if ips.is_subset(&saved_set) {
                    match load_certified_key(&cert_file, &key_file) {
                        Ok(ck) => {
                            debug!(cert = %cert_file.display(), "复用已缓存的本地 HTTPS 证书");
                            return Ok(ck);
                        }
                        Err(err) => {
                            warn!(error = %err, "读取缓存 HTTPS 证书失败，将重新签发");
                        }
                    }
                }
            }
        }
    }

    generate_and_save_cert(certs_dir, ips)
}

fn generate_and_save_cert(certs_dir: &Path, ips: &BTreeSet<String>) -> Result<Arc<CertifiedKey>> {
    let started = Instant::now();
    let mut san_list = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
    for ip in ips {
        if ip != "127.0.0.1" {
            san_list.push(ip.clone());
        }
    }

    let mut params = CertificateParams::new(san_list)
        .context("failed to build SAN certificate parameters")?;
    params
        .distinguished_name
        .push(DnType::CommonName, "AIStream Local");
    params
        .distinguished_name
        .push(DnType::OrganizationName, "AIStream");

    let start = Utc::now() - Duration::days(1);
    let end = Utc::now() + Duration::days(365);
    params.not_before = date_time_ymd(start.year(), start.month() as u8, start.day() as u8);
    params.not_after = date_time_ymd(end.year(), end.month() as u8, end.day() as u8);

    let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .context("failed to generate ECDSA P-256 keypair")?;
    let cert = params
        .self_signed(&key_pair)
        .context("failed to self-sign TLS certificate")?;

    let cert_pem = cert.pem();
    let key_pem = key_pair.serialize_pem();

    let cert_file = certs_dir.join("cert.pem");
    let key_file = certs_dir.join("key.pem");
    let meta_file = certs_dir.join("ips.json");

    fs::write(&cert_file, &cert_pem)?;
    fs::write(&key_file, &key_pem)?;
    let sorted_ips: Vec<&String> = ips.iter().collect();
    fs::write(&meta_file, serde_json::to_string(&sorted_ips)?)?;
    info!(
        san_ips = ?sorted_ips,
        elapsed_ms = format_args!("{:.1}", started.elapsed().as_secs_f64() * 1000.0),
        "已生成 ECDSA P-256 自签名 HTTPS 证书"
    );

    load_certified_key_from_pem(cert_pem.as_bytes(), key_pem.as_bytes())
}

fn load_certified_key(cert_file: &Path, key_file: &Path) -> Result<Arc<CertifiedKey>> {
    let cert_bytes = fs::read(cert_file)?;
    let key_bytes = fs::read(key_file)?;
    load_certified_key_from_pem(&cert_bytes, &key_bytes)
}

fn load_certified_key_from_pem(cert_pem: &[u8], key_pem: &[u8]) -> Result<Arc<CertifiedKey>> {
    let mut cert_reader = BufReader::new(cert_pem);
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_reader)
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("failed to parse PEM certificates")?;
    if certs.is_empty() {
        return Err(anyhow!("no certificates found in PEM"));
    }

    let mut key_reader = BufReader::new(key_pem);
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut key_reader)
        .context("failed to parse private key PEM")?
        .ok_or_else(|| anyhow!("no private key found in PEM"))?;

    let signing_key = any_supported_type(&key)
        .map_err(|e| anyhow!("unsupported TLS private key type: {e}"))?;
    Ok(Arc::new(CertifiedKey::new(certs, signing_key)))
}
