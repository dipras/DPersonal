//! Optional local certificate authority, for "Install as app" in Settings.
//!
//! Browsers only run a web app as an installed app (service worker, Add to Home Screen) over HTTPS they
//! trust. The usual self-signed certificate is accepted once with "Proceed", which is not enough. So this
//! makes a CA that never leaves this PC, the phone installs its certificate once, and the server's
//! certificate is signed by it. The CA is only created when the option is switched on.
//!
//! Files in the settings folder: `ca-cert.pem`, `ca-key.pem` (private), `pwa-cert.pem`, `pwa-key.pem`
//! (private) and `pwa-meta.json`. The server certificate is for names (`PC.local`, `localhost`) plus the
//! current LAN IP as a fallback; it is issued again when those change or it is about to expire.
//! The phone's copy of the CA never needs replacing for that.

use std::fs;
use std::net::IpAddr;
use std::path::Path;

use anyhow::{anyhow, Context, Result};
use rcgen::{BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose, SanType};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};

pub const CA_FILE: &str = "ca-cert.pem";
const CA_KEY: &str = "ca-key.pem";
const LEAF_CERT: &str = "pwa-cert.pem";
const LEAF_KEY: &str = "pwa-key.pem";
const META: &str = "pwa-meta.json";

const CA_DAYS: i64 = 3650;
/// Browsers refuse server certificates valid for more than about 13 months.
const LEAF_DAYS: i64 = 365;
const RENEW_BEFORE_DAYS: i64 = 30;

#[derive(Serialize, Deserialize, Default)]
struct Meta {
    /// Name of the CA (must stay the same: the server certificate names it as issuer).
    ca_cn: String,
    /// SHA-256 of the CA certificate, to compare with what the phone shows.
    ca_sha256: String,
    /// Names and addresses the server certificate is valid for.
    names: Vec<String>,
    /// When the server certificate expires (unix seconds).
    leaf_not_after: i64,
}

fn meta(dir: &Path) -> Option<Meta> {
    fs::read(dir.join(META)).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

fn save_meta(dir: &Path, m: &Meta) -> Result<()> {
    fs::write(dir.join(META), serde_json::to_vec_pretty(m)?)?;
    Ok(())
}

fn ca_params(cn: &str, now: OffsetDateTime) -> CertificateParams {
    let mut dn = DistinguishedName::new();
    dn.push(DnType::OrganizationName, "DPersonal");
    dn.push(DnType::CommonName, cn);
    let mut p = CertificateParams::default();
    p.distinguished_name = dn;
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    p.not_before = now - Duration::days(1);
    p.not_after = now + Duration::days(CA_DAYS);
    p
}

fn fingerprint_of(der: &[u8]) -> String {
    let hex = hex::encode_upper(Sha256::digest(der));
    hex.as_bytes().chunks(2).map(|c| std::str::from_utf8(c).unwrap_or("")).collect::<Vec<_>>().join(":")
}

/// The CA, created on first use.
fn load_ca(dir: &Path) -> Result<(Meta, KeyPair)> {
    if let (Some(m), Ok(pem), true) = (meta(dir), fs::read_to_string(dir.join(CA_KEY)), dir.join(CA_FILE).is_file()) {
        if let (false, Ok(key)) = (m.ca_cn.is_empty(), KeyPair::from_pem(&pem)) {
            return Ok((m, key));
        }
    }
    fs::create_dir_all(dir)?;
    let cn = format!("DPersonal local CA {:04X}", rand::random::<u16>());
    let key = KeyPair::generate()?;
    let cert = ca_params(&cn, OffsetDateTime::now_utc()).self_signed(&key)?;
    crate::server::write_private(&dir.join(CA_KEY), key.serialize_pem().as_bytes())?;
    fs::write(dir.join(CA_FILE), cert.pem())?;
    let m = Meta { ca_cn: cn, ca_sha256: fingerprint_of(cert.der()), ..Default::default() };
    save_meta(dir, &m)?;
    Ok((m, key))
}

fn san(name: &str) -> Result<SanType> {
    Ok(match name.parse::<IpAddr>() {
        Ok(ip) => SanType::IpAddress(ip),
        Err(_) => SanType::DnsName(name.to_string().try_into().map_err(|e| anyhow!("bad name {name}: {e}"))?),
    })
}

/// The server's certificate and key (PEM) for these names, signed by the CA. Issued again when the names
/// changed or it expires within a month.
pub fn server_cert(dir: &Path, names: &[String]) -> Result<(Vec<u8>, Vec<u8>)> {
    let (mut m, ca_key) = load_ca(dir)?;
    let mut want = names.to_vec();
    want.sort();
    want.dedup();
    let now = OffsetDateTime::now_utc();
    if m.names == want && m.leaf_not_after > (now + Duration::days(RENEW_BEFORE_DAYS)).unix_timestamp() {
        if let (Ok(c), Ok(k)) = (fs::read(dir.join(LEAF_CERT)), fs::read(dir.join(LEAF_KEY))) {
            return Ok((c, k));
        }
    }
    let issuer = Issuer::new(ca_params(&m.ca_cn, now), ca_key);
    let key = KeyPair::generate()?;
    let mut p = CertificateParams::default();
    p.subject_alt_names = want.iter().map(|n| san(n)).collect::<Result<_>>()?;
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, want.iter().find(|n| n.parse::<IpAddr>().is_err()).map_or("DPersonal", |n| n.as_str()));
    p.distinguished_name = dn;
    p.is_ca = IsCa::NoCa;
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    p.not_before = now - Duration::days(1); // phones' clocks can be a little behind
    p.not_after = now + Duration::days(LEAF_DAYS);
    let cert = p.signed_by(&key, &issuer).context("issuing the server certificate")?;
    let (cert_pem, key_pem) = (cert.pem().into_bytes(), key.serialize_pem().into_bytes());
    fs::write(dir.join(LEAF_CERT), &cert_pem)?;
    crate::server::write_private(&dir.join(LEAF_KEY), &key_pem)?;
    m.names = want;
    m.leaf_not_after = p.not_after.unix_timestamp();
    save_meta(dir, &m)?;
    Ok((cert_pem, key_pem))
}

/// The CA certificate (PEM) the phone installs, if one was made.
pub fn ca_pem(dir: &Path) -> Option<Vec<u8>> {
    fs::read(dir.join(CA_FILE)).ok()
}

/// SHA-256 of the CA certificate as `AB:CD:…`, for comparing with what the phone shows.
pub fn fingerprint(dir: &Path) -> Option<String> {
    meta(dir).map(|m| m.ca_sha256).filter(|f| !f.is_empty())
}

/// Name of this computer as other devices on the network see it (`<name>.local`), if it is a valid host name.
pub fn hostname() -> Option<String> {
    #[cfg(windows)]
    let raw = std::env::var("COMPUTERNAME").ok()?;
    #[cfg(not(windows))]
    let raw = {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is valid for its length; the result is NUL-terminated within it.
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).into_owned()
    };
    let name = raw.trim().split('.').next().unwrap_or("").to_ascii_lowercase();
    let ok = !name.is_empty() && name.len() <= 63 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !name.starts_with('-');
    ok.then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::client::danger::ServerCertVerifier;
    use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName, UnixTime};
    use rustls::RootCertStore;
    use std::sync::Arc;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("dpersonal-ca-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[allow(deprecated)]
    fn verifier(ca_pem: &[u8]) -> Arc<dyn ServerCertVerifier> {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from_pem_slice(ca_pem).unwrap()).unwrap();
        rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::new(rustls::crypto::ring::default_provider())).build().unwrap()
    }

    fn check(v: &Arc<dyn ServerCertVerifier>, cert_pem: &[u8], host: &str) -> bool {
        let cert = CertificateDer::from_pem_slice(cert_pem).unwrap();
        v.verify_server_cert(&cert, &[], &ServerName::try_from(host.to_string()).unwrap(), &[], UnixTime::now()).is_ok()
    }

    fn names(ip: &str) -> Vec<String> {
        ["mypc.local", "mypc", "localhost", "127.0.0.1", ip].map(String::from).to_vec()
    }

    #[test]
    fn server_cert_is_trusted_through_the_ca_for_its_names_only() {
        let dir = tmp("trust");
        let (cert, _key) = server_cert(&dir, &names("192.168.1.5")).unwrap();
        let v = verifier(&ca_pem(&dir).unwrap());
        for host in ["mypc.local", "mypc", "localhost", "192.168.1.5"] {
            assert!(check(&v, &cert, host), "{host} should verify");
        }
        assert!(!check(&v, &cert, "other.local"), "a name that isn't in the certificate");
        assert!(!check(&v, &cert, "192.168.1.6"), "an IP that isn't in the certificate");
        // Another PC's CA must not vouch for this certificate.
        let other = tmp("trust-other");
        server_cert(&other, &names("192.168.1.5")).unwrap();
        assert!(!check(&verifier(&ca_pem(&other).unwrap()), &cert, "mypc.local"));
        assert!(fingerprint(&dir).unwrap().len() == 32 * 3 - 1);
    }

    #[test]
    fn reissued_when_names_change_but_the_ca_stays() {
        let dir = tmp("reissue");
        let (c1, _) = server_cert(&dir, &names("192.168.1.5")).unwrap();
        let ca1 = ca_pem(&dir).unwrap();
        let (again, _) = server_cert(&dir, &names("192.168.1.5")).unwrap();
        assert_eq!(c1, again, "same names: the certificate is kept");
        let (c2, _) = server_cert(&dir, &names("10.0.0.9")).unwrap();
        assert_ne!(c1, c2, "the LAN IP changed");
        assert_eq!(ca1, ca_pem(&dir).unwrap(), "the phone's CA stays valid");
        let v = verifier(&ca1);
        assert!(check(&v, &c2, "10.0.0.9") && check(&v, &c2, "mypc.local"));
    }

    #[test]
    fn hostname_is_a_valid_dns_label_or_none() {
        if let Some(h) = hostname() {
            assert!(h.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        }
    }
}
