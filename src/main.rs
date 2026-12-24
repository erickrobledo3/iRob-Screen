//! iRob Screen: la pantalla del iPhone o iPad en el PC, para verla y manejarla por USB.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agente;
#[cfg(windows)]
mod barra;
mod cable;
mod conexion;
mod control;
mod dedo;
mod descarga;
mod directo;
mod emisor;
mod error;
mod fotos;
mod hevc;
mod marco;
mod oferta;
mod portapapeles;
mod registro;
mod ritmo;
mod servidor;
mod tunel;
mod varias;
mod ventana;
mod wifi;
mod xpc;

use std::sync::Arc;

use tokio::{net::TcpListener, sync::watch};

fn main() {
    let tiempo = match tokio::runtime::Runtime::new() {
        Ok(t) => t,
        Err(e) => return ventana::avisar(&format!("No se pudo iniciar iRob Screen: {e}")),
    };
    let r = tiempo.block_on(ejecutar());
    // No se espera a lecturas del iPhone que quizá no terminen nunca.
    tiempo.shutdown_background();
    if let Err(e) = r {
        ventana::avisar(&e);
        std::process::exit(1);
    }
}

async fn ejecutar() -> Result<(), String> {
    // La marca de abierta la ponen todas: el instalador espera a que no quede ninguna.
    let primera = ventana::soy_la_primera();
    if !primera && !std::env::args().any(|a| a == varias::OTRA) {
        // Ya está abierta: se enseñan sus ventanas y, si no aparece ninguna, el navegador abre otra vez la primera.
        let abiertas = varias::otras();
        #[cfg(windows)]
        if abiertas.iter().rev().filter_map(|a| a.proceso).filter(|p| marco::traer_al_frente(*p)).count() > 0 {
            return Ok(());
        }
        let una = abiertas.first().ok_or("iRob Screen ya está abierto.")?;
        varias::hacer_de(una);
        return ventana::abrir(&una.url, |_| {}).await;
    }
    if !varias::ocupar_puesto() {
        return Err("No se pueden abrir más ventanas de iRob Screen.".into());
    }
    registro::iniciar();
    tracing::info!("iRob Screen {}, ventana {}", env!("CARGO_PKG_VERSION"), varias::puesto());

    let oyente = TcpListener::bind("127.0.0.1:0").await.map_err(|e| format!("No se pudo iniciar: {e}"))?;
    let url = format!("http://{}/", oyente.local_addr().map_err(|e| e.to_string())?);
    varias::apuntar(&url, None);

    let conexion = Arc::new(conexion::Conexion::new());
    let (cerrar, cerrado) = watch::channel(false);
    let servidor = tokio::spawn(servidor::atender(oyente, conexion.clone()));
    let mut aparato = std::pin::pin!(conexion.mantener(cerrado));

    let r = tokio::select! {
        r = ventana::abrir(&url, |proceso| varias::apuntar(&url, Some(proceso))) => r,
        r = servidor => Err(format!("La app se cerró de forma inesperada: {r:?}")),
        _ = &mut aparato => Err("La conexión terminó de forma inesperada.".into()),
    };
    varias::borrar_apunte();
    let _ = cerrar.send(true);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(4), aparato).await;
    r
}
