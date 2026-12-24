//! QUIC 연결 만들기.
//!
//! 내는 쪽은 뜰 때마다 스스로 서명한 인증서를 새로 만들고, 그 지문을 데몬의 웹소켓 길로 보는 쪽에 알려 준다.
//! 보는 쪽은 그 지문과 똑같은 인증서만 받는다 (이름 · 발급자는 보지 않는다).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Endpoint, IdleTimeout, TransportConfig, VarInt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};

use crate::wire::ALPN;
use crate::{Result, ScreenError};

/// 이만큼 소식이 없으면 끊긴 것이다
const IDLE: Duration = Duration::from_secs(8);

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn transport() -> Arc<TransportConfig> {
    let mut t = TransportConfig::default();
    t.max_idle_timeout(Some(IdleTimeout::from(VarInt::from_u32(IDLE.as_millis() as u32))));
    t.keep_alive_interval(Some(Duration::from_secs(2)));
    t.max_concurrent_uni_streams(VarInt::from_u32(256));
    // 제어 하나와 파일 보내기 몇 개. 더 놓은 파일은 앞의 것이 끝나기를 기다린다
    t.max_concurrent_bidi_streams(VarInt::from_u32(5));
    // 마우스 이동은 밀리면 옛것을 버린다. 큰 줄은 늦은 자리만 쌓는다
    t.datagram_send_buffer_size(4 * 1024);
    t.datagram_receive_buffer_size(Some(64 * 1024));
    Arc::new(t)
}

/// 내는 쪽의 인증서
pub struct Identity {
    cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
    pub fingerprint: String,
    /// 붙은 뒤에 상대의 주소가 바뀌어도 받는다. 권한 높은 도우미는 끈다: 들일지 본 주소에서만 와야 한다
    pub roaming: bool,
}

impl Identity {
    pub fn generate() -> Result<Self> {
        let made = rcgen::generate_simple_self_signed(vec!["thuminal-screen".to_string()]).map_err(ScreenError::other)?;
        let cert = made.cert.der().clone();
        let key = PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        Ok(Self { fingerprint: fingerprint(&cert), cert, key, roaming: true })
    }

    /// 이 주소에서 받는다. 포트가 0 이면 빈 포트를 고른다
    pub fn listen(&self, addr: SocketAddr) -> Result<Endpoint> {
        let mut tls = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(ScreenError::other)?
            .with_no_client_auth()
            .with_single_cert(vec![self.cert.clone()], self.key.clone_key().into())
            .map_err(ScreenError::other)?;
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let mut config = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls).map_err(ScreenError::other)?));
        config.transport_config(transport()).migration(self.roaming);
        Endpoint::server(config, addr).map_err(ScreenError::other)
    }
}

/// 인증서의 SHA-256 (16진수)
fn fingerprint(cert: &CertificateDer<'_>) -> String {
    ring::digest::digest(&ring::digest::SHA256, cert).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// 지문이 맞는 상대에게 붙는다
pub async fn connect(addr: SocketAddr, fingerprint: &str) -> Result<(Endpoint, quinn::Connection)> {
    let mut tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(ScreenError::other)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned { fingerprint: fingerprint.to_string(), provider: provider() }))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).map_err(ScreenError::other)?));
    config.transport_config(transport());
    let any: SocketAddr = if addr.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { ([0u16; 8], 0).into() };
    let endpoint = Endpoint::client(any).map_err(ScreenError::other)?;
    let conn = endpoint.connect_with(config, addr, "thuminal-screen").map_err(ScreenError::other)?.await.map_err(ScreenError::other)?;
    Ok((endpoint, conn))
}

/// 인증서가 데몬이 알려 준 지문과 같은지만 본다. 서명은 그대로 확인하므로 인증서를 베껴도 열쇠가 없으면 붙지 못한다
#[derive(Debug)]
struct Pinned {
    fingerprint: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, cert: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> std::result::Result<ServerCertVerified, rustls::Error> {
        if fingerprint(cert) == self.fingerprint {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure))
        }
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(rustls::PeerIncompatible::Tls12NotOffered))
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}
