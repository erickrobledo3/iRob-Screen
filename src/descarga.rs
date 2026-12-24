use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig};

const MAXIMO: u64 = 200 << 20;

/// Descarga un archivo entero. Usa los certificados en los que confía Windows.
pub async fn descargar(url: String) -> Result<Vec<u8>, String> {
    let traer = move || {
        let agente: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_global(Some(Duration::from_secs(600)))
            .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
            .build()
            .into();
        agente.get(&url).call()?.body_mut().with_config().limit(MAXIMO).read_to_vec()
    };
    match tokio::task::spawn_blocking(traer).await {
        Ok(Ok(datos)) => Ok(datos),
        Ok(Err(e)) => Err(format!("No se pudo descargar un componente. Comprueba tu conexión a internet. ({e})")),
        Err(e) => Err(e.to_string()),
    }
}
