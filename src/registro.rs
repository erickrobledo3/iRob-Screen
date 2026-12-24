//! Carpeta de datos de la app y registro para averiguar qué falló.

use std::{fs::File, path::PathBuf, sync::Mutex};

use tracing_subscriber::{EnvFilter, fmt::time::FormatTime};

pub fn carpeta_datos() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share"))
    };
    let carpeta = base.unwrap_or_else(std::env::temp_dir).join("iRobScreen");
    let _ = std::fs::create_dir_all(&carpeta);
    carpeta
}

struct Transcurrido(std::time::Instant);

impl FormatTime for Transcurrido {
    fn format_time(&self, w: &mut tracing_subscriber::fmt::format::Writer<'_>) -> std::fmt::Result {
        write!(w, "{:8.2}", self.0.elapsed().as_secs_f32())
    }
}

pub fn iniciar() {
    let filtro = std::env::var("ESPEJO_REGISTRO").unwrap_or_else(|_| "warn,espejo_iphone=info".into());
    let s = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(filtro))
        .with_timer(Transcurrido(std::time::Instant::now()))
        .with_ansi(false);
    match File::create(crate::varias::propio("registro", ".txt")) {
        Ok(f) => s.with_writer(Mutex::new(f)).init(),
        Err(_) => s.init(),
    }
    // Un fallo del programa también tiene que quedar escrito: no hay consola donde verlo.
    std::panic::set_hook(Box::new(|p| tracing::error!("Fallo interno: {p}")));
}
