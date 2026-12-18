//! A throwaway localhost CA and leaf certificate (openssl CLI) for TLS tests: a server config that
//! presents the leaf for `localhost` / 127.0.0.1 and a client config that trusts only that CA.
use base64::Engine;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use std::path::Path;
use std::sync::Arc;

pub(crate) fn generate_localhost_tls(dir: &Path) -> (Arc<ServerConfig>, Arc<ClientConfig>) {
    let ca_key = dir.join("ca-key.pem");
    let ca_cert = dir.join("ca-cert.pem");
    let leaf_key = dir.join("leaf-key.pem");
    let leaf_csr = dir.join("leaf.csr");
    let leaf_cert = dir.join("leaf-cert.pem");
    let leaf_ext = dir.join("leaf.ext");
    std::fs::write(
        &leaf_ext,
        "basicConstraints=critical,CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n",
    )
    .unwrap();
    let run_openssl = |args: &[&str]| {
        let status = std::process::Command::new("openssl")
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("openssl required for TLS tests");
        assert!(status.success(), "openssl failed for args: {args:?}");
    };
    run_openssl(&[
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        ca_key.to_str().unwrap(),
        "-out",
        ca_cert.to_str().unwrap(),
        "-days",
        "1",
        "-subj",
        "/CN=Chariox Test CA",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign,cRLSign",
    ]);
    run_openssl(&[
        "req",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        leaf_key.to_str().unwrap(),
        "-out",
        leaf_csr.to_str().unwrap(),
        "-subj",
        "/CN=localhost",
    ]);
    run_openssl(&[
        "x509",
        "-req",
        "-in",
        leaf_csr.to_str().unwrap(),
        "-CA",
        ca_cert.to_str().unwrap(),
        "-CAkey",
        ca_key.to_str().unwrap(),
        "-CAcreateserial",
        "-out",
        leaf_cert.to_str().unwrap(),
        "-days",
        "1",
        "-extfile",
        leaf_ext.to_str().unwrap(),
    ]);

    let ca_pem = std::fs::read_to_string(&ca_cert).unwrap();
    let cert_pem = std::fs::read_to_string(&leaf_cert).unwrap();
    let key_pem = std::fs::read_to_string(&leaf_key).unwrap();
    let ca_der = decode_pem_block(&ca_pem, "CERTIFICATE");
    let cert_der = decode_pem_block(&cert_pem, "CERTIFICATE");
    let key_der = decode_pem_block(&key_pem, "PRIVATE KEY");

    let server_cfg = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![
                CertificateDer::from(cert_der),
                CertificateDer::from(ca_der.clone()),
            ],
            PrivateKeyDer::Pkcs8(key_der.into()),
        )
        .unwrap();

    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(ca_der)).unwrap();
    let client_cfg = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();

    (Arc::new(server_cfg), Arc::new(client_cfg))
}

pub(crate) fn decode_pem_block(pem: &str, label: &str) -> Vec<u8> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = pem.find(&begin).unwrap() + begin.len();
    let finish = pem[start..].find(&end).unwrap() + start;
    let body: String = pem[start..finish]
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(body.as_bytes())
        .unwrap()
}
