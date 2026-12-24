//! Varios dispositivos a la vez: cada ventana es otra copia de la app, con su navegador y su conexión.
//!
//! Así, si una se corta o se cierra, las demás siguen. Lo único que tienen que acordar es quién usa qué, y lo hacen
//! con archivos bloqueados: Windows quita el bloqueo cuando el programa termina, aunque sea de golpe.

use std::{
    fs::{File, TryLockError},
    path::PathBuf,
    process::{Command, Stdio},
    sync::OnceLock,
    time::Duration,
};

use crate::registro::carpeta_datos;

/// Con lo que se abre una ventana más. Sin ello, la app enseña las que ya haya.
pub const OTRA: &str = "--otra";
const MAXIMO: usize = 4;

static PUESTO: OnceLock<(usize, Option<File>)> = OnceLock::new();

fn ruta(nombre: &str) -> PathBuf {
    let carpeta = carpeta_datos().join("en_uso");
    let _ = std::fs::create_dir_all(&carpeta);
    carpeta.join(nombre)
}

fn bloquear(nombre: &str) -> Option<File> {
    let f = File::options().create(true).truncate(false).write(true).open(ruta(nombre)).ok()?;
    // Otra ventana puede estar mirando justo ahora si está libre, y para eso lo bloquea un instante.
    for _ in 0..5 {
        match f.try_lock() {
            Ok(()) => return Some(f),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(30)),
            Err(TryLockError::Error(_)) => return None,
        }
    }
    None
}

fn bloqueado(nombre: &str) -> bool {
    File::open(ruta(nombre)).is_ok_and(|f| matches!(f.try_lock_shared(), Err(TryLockError::WouldBlock)))
}

fn de_puesto(n: usize) -> String {
    format!("ventana-{n}")
}

/// Se queda con el primer puesto libre. `false` si ya no caben más ventanas.
pub fn ocupar_puesto() -> bool {
    let libre = (1..=MAXIMO).find_map(|n| Some((n, Some(bloquear(&de_puesto(n))?))));
    libre.is_some_and(|p| PUESTO.set(p).is_ok())
}

/// El de esta ventana. El primero es el 1.
pub fn puesto() -> usize {
    PUESTO.get().map_or(1, |p| p.0)
}

pub fn archivo_de(n: usize, nombre: &str, extension: &str) -> PathBuf {
    carpeta_datos().join(if n == 1 { format!("{nombre}{extension}") } else { format!("{nombre}-{n}{extension}") })
}

/// Un archivo o carpeta que cada ventana tiene por separado.
pub fn propio(nombre: &str, extension: &str) -> PathBuf {
    archivo_de(puesto(), nombre, extension)
}

/// Una ventana abierta: su puesto, su dirección y el proceso de su navegador, si ya se sabe.
pub struct Abierta {
    pub puesto: usize,
    pub url: String,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub proceso: Option<u32>,
}

pub fn apuntar(url: &str, proceso: Option<u32>) {
    let _ = std::fs::write(propio("abierta", ".txt"), format!("{url}\n{}", proceso.map_or(String::new(), |p| p.to_string())));
}

pub fn borrar_apunte() {
    let _ = std::fs::remove_file(propio("abierta", ".txt"));
}

/// Las demás ventanas abiertas ahora mismo.
pub fn otras() -> Vec<Abierta> {
    let propia = PUESTO.get().map(|p| p.0);
    let abiertas = (1..=MAXIMO).filter(|n| Some(*n) != propia && bloqueado(&de_puesto(*n)));
    abiertas
        .filter_map(|puesto| {
            let texto = std::fs::read_to_string(archivo_de(puesto, "abierta", ".txt")).ok()?;
            let mut lineas = texto.lines();
            Some(Abierta { puesto, url: lineas.next()?.to_owned(), proceso: lineas.next().and_then(|p| p.parse().ok()) })
        })
        .collect()
}

/// Hace de otra ventana, para abrirle el navegador con su perfil.
pub fn hacer_de(otra: &Abierta) {
    let _ = PUESTO.set((otra.puesto, None));
}

/// Abre una ventana más, para otro dispositivo.
pub fn abrir_otra() -> Result<(), String> {
    if (1..=MAXIMO).all(|n| n == puesto() || bloqueado(&de_puesto(n))) {
        return Err(format!("Ya hay {MAXIMO} ventanas abiertas."));
    }
    let programa = std::env::current_exe().map_err(|e| e.to_string())?;
    let nueva = Command::new(programa).arg(OTRA).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    nueva.map(drop).map_err(|e| format!("No se pudo abrir otra ventana: {e}"))
}

/// Mientras exista, ninguna otra ventana puede mostrar ese dispositivo.
pub struct Reserva {
    pub udid: String,
    _archivo: File,
}

pub fn reservar(udid: &str) -> Option<Reserva> {
    Some(Reserva { udid: udid.to_owned(), _archivo: bloquear(&de_aparato(udid))? })
}

pub fn en_uso(udid: &str) -> bool {
    bloqueado(&de_aparato(udid))
}

fn de_aparato(udid: &str) -> String {
    format!("aparato-{}", udid.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_"))
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn un_dispositivo_solo_en_una_ventana() {
        let udid = format!("prueba/{}", uuid::Uuid::new_v4());
        assert!(!en_uso(&udid));
        let r = reservar(&udid).unwrap();
        assert!(en_uso(&udid));
        assert!(reservar(&udid).is_none());
        drop(r);
        assert!(!en_uso(&udid), "al soltarlo queda libre");
        assert!(reservar(&udid).is_some());
        std::fs::remove_file(ruta(&de_aparato(&udid))).unwrap();
    }

    #[test]
    fn la_primera_ventana_conserva_sus_archivos() {
        assert_eq!(archivo_de(1, "navegador", ""), carpeta_datos().join("navegador"));
        assert_eq!(archivo_de(3, "ventana", ".json"), carpeta_datos().join("ventana-3.json"));
    }
}
