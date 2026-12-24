//! Las fotos y los vídeos del dispositivo: verlos en pequeño, arrastrarlos a Windows o guardarlos.
//!
//! Se leen por el mismo servicio que usa iTunes. Solo se lee: escribir ahí estropearía la fototeca, que lleva su
//! propia base de datos.

use std::{path::PathBuf, sync::Mutex, time::Duration};

use axum::body::Bytes;
use idevice::{
    IdeviceError, IdeviceService as _,
    afc::{AfcClient, errors::AfcError, opcode::AfcFopenMode},
};
use serde::Serialize;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    sync::{Semaphore, SemaphorePermit, mpsc},
};
use tracing::{info, warn};

use crate::cable::Cable;

const A_LA_VEZ: usize = 4;
const TROZO: usize = 1 << 20;
/// Con menos fotos que estas en una carpeta se sigue con la siguiente.
const POCAS: usize = 60;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Foto {
    pub ruta: String,
    pub nombre: String,
    pub video: bool,
    /// Milisegundos desde 1970.
    pub fecha: i64,
}

#[derive(Serialize)]
pub struct Pagina {
    fotos: Vec<Foto>,
    /// Por dónde seguir pidiendo, si queda algo.
    siguiente: Option<usize>,
}

pub struct Galeria {
    cable: Cable,
    libres: Mutex<Vec<AfcClient>>,
    permisos: Semaphore,
}

/// Una conexión prestada. Si algo va mal, se tira en vez de devolverla.
struct Prestada<'a> {
    afc: AfcClient,
    galeria: &'a Galeria,
    _permiso: SemaphorePermit<'a>,
}

impl Prestada<'_> {
    fn devolver(self) {
        self.galeria.libres.lock().unwrap_or_else(|e| e.into_inner()).push(self.afc);
    }
}

pub fn tipo(nombre: &str) -> &'static str {
    match nombre.rsplit('.').next().unwrap_or_default().to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "tif" | "tiff" => "image/tiff",
        "dng" => "image/x-adobe-dng",
        "mov" => "video/quicktime",
        "mp4" | "m4v" => "video/mp4",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

fn es_medio(nombre: &str) -> bool {
    !nombre.starts_with('.') && tipo(nombre).split('/').next().is_some_and(|t| t == "image" || t == "video")
}

/// Quita lo que no es una foto y el trocito de vídeo de las Live Photos, que llevan el nombre de su foto.
fn escoger(mut nombres: Vec<String>) -> Vec<String> {
    nombres.retain(|n| es_medio(n));
    let base = |n: &str| n.rsplit_once('.').map_or(n, |(b, _)| b).to_owned();
    let fotos: std::collections::HashSet<_> =
        nombres.iter().filter(|n| !tipo(n).starts_with("video")).map(|n| base(n)).collect();
    nombres.retain(|n| !tipo(n).starts_with("video") || !fotos.contains(&base(n)));
    nombres
}

/// Solo se sirve lo que está en la carpeta de fotos.
fn valida(ruta: &str) -> Result<&str, String> {
    let bien = ruta.starts_with("/DCIM/") && ruta.split('/').all(|p| p != "..") && es_medio(ruta.rsplit('/').next().unwrap_or(""));
    if bien { Ok(ruta) } else { Err("Esa foto no existe.".into()) }
}

fn explicar(e: IdeviceError) -> String {
    warn!("Fotos: {e:?}");
    match e {
        IdeviceError::Afc(AfcError::ObjectNotFound) => "Esa foto ya no está en el dispositivo.".into(),
        IdeviceError::PasswordProtected | IdeviceError::Afc(AfcError::PermDenied) => {
            "Desbloquea el dispositivo para ver las fotos.".into()
        }
        e => format!("No se pudieron leer las fotos: {e}"),
    }
}

impl Galeria {
    pub fn new(cable: Cable) -> Self {
        Self { cable, libres: Mutex::default(), permisos: Semaphore::new(A_LA_VEZ) }
    }

    async fn pedir(&self) -> Result<Prestada<'_>, IdeviceError> {
        let _permiso = self.permisos.acquire().await.map_err(|_| IdeviceError::Timeout)?;
        let libre = self.libres.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let afc = match libre {
            Some(a) => a,
            None => tokio::time::timeout(Duration::from_secs(10), AfcClient::connect(&self.cable))
                .await
                .map_err(|_| IdeviceError::Timeout)??,
        };
        Ok(Prestada { afc, galeria: self, _permiso })
    }

    /// Una carpeta de fotos cada vez, de la más nueva a la más vieja.
    pub async fn listar(&self, mut desde: usize) -> Result<Pagina, String> {
        let mut p = self.pedir().await.map_err(explicar)?;
        let mut carpetas: Vec<String> = p.afc.list_dir("/DCIM").await.map_err(explicar)?;
        carpetas.retain(|c| c.starts_with(|l: char| l.is_ascii_digit()));
        carpetas.sort_unstable_by(|a, b| b.cmp(a));
        let mut rutas: Vec<Vec<String>> = vec![];
        let mut cuantas = 0;
        while cuantas < POCAS && desde < carpetas.len() {
            let nombres = escoger(p.afc.list_dir(format!("/DCIM/{}", carpetas[desde])).await.map_err(explicar)?);
            cuantas += nombres.len();
            rutas.push(nombres.iter().map(|n| format!("/DCIM/{}/{n}", carpetas[desde])).collect());
            desde += 1;
        }
        p.devolver();
        let mut fotos = vec![];
        for carpeta in rutas {
            let mut esta = self.con_fecha(&carpeta).await;
            esta.sort_by(|a, b| (b.fecha, &b.nombre).cmp(&(a.fecha, &a.nombre)));
            fotos.extend(esta);
        }
        Ok(Pagina { fotos, siguiente: (desde < carpetas.len()).then_some(desde) })
    }

    async fn con_fecha(&self, rutas: &[String]) -> Vec<Foto> {
        let parte = |n: usize| async move {
            let mut p = self.pedir().await.ok()?;
            let mut fotos = vec![];
            for ruta in rutas.iter().skip(n).step_by(A_LA_VEZ) {
                let fecha = match p.afc.get_file_info(ruta.as_str()).await {
                    Ok(i) => i.creation.and_utc().timestamp_millis(),
                    // Se ha borrado mientras tanto.
                    Err(IdeviceError::Afc(_)) => continue,
                    Err(e) => {
                        warn!("Se corta la lista de fotos: {e:?}");
                        return Some(fotos);
                    }
                };
                let nombre = ruta.rsplit('/').next().unwrap_or(ruta).to_owned();
                fotos.push(Foto { video: tipo(&nombre).starts_with("video"), ruta: ruta.clone(), nombre, fecha });
            }
            p.devolver();
            Some(fotos)
        };
        let (a, b, c, d) = tokio::join!(parte(0), parte(1), parte(2), parte(3));
        [a, b, c, d].into_iter().flatten().flatten().collect()
    }

    /// La miniatura que ya tiene hecha el dispositivo.
    pub async fn mini(&self, ruta: &str) -> Result<Option<Vec<u8>>, String> {
        let carpeta = format!("/PhotoData/Thumbnails/V2{}", valida(ruta)?);
        let mut p = self.pedir().await.map_err(explicar)?;
        let nombres = match p.afc.list_dir(carpeta.as_str()).await {
            Ok(n) => n,
            Err(IdeviceError::Afc(_)) => vec![],
            Err(e) => return Err(explicar(e)),
        };
        let mini = nombres.into_iter().find(|n| tipo(n) == "image/jpeg");
        let datos = match mini {
            None => None,
            Some(n) => {
                let mut f = p.afc.open(format!("{carpeta}/{n}"), AfcFopenMode::RdOnly).await.map_err(explicar)?;
                let datos = f.read_entire().await.map_err(explicar)?;
                f.close().await.map_err(explicar)?;
                Some(datos)
            }
        };
        p.devolver();
        Ok(datos)
    }

    /// El original, a trozos: un vídeo puede ocupar gigas. Devuelve también su tamaño.
    pub async fn abrir(self: &std::sync::Arc<Self>, ruta: &str) -> Result<(u64, mpsc::Receiver<std::io::Result<Bytes>>), String> {
        let ruta = valida(ruta)?.to_owned();
        let mut p = self.pedir().await.map_err(explicar)?;
        let largo = p.afc.get_file_info(ruta.as_str()).await.map_err(explicar)?.size as u64;
        p.devolver();
        let (salida, trozos) = mpsc::channel(4);
        let galeria = self.clone();
        tokio::spawn(async move {
            let leer = async {
                let mut p = galeria.pedir().await?;
                let mut f = p.afc.open(ruta.as_str(), AfcFopenMode::RdOnly).await?;
                let mut quedan = largo;
                while quedan > 0 {
                    let mut trozo = vec![0; TROZO.min(quedan as usize)];
                    f.read_exact(&mut trozo).await?;
                    quedan -= trozo.len() as u64;
                    if salida.send(Ok(trozo.into())).await.is_err() {
                        // Quien lo pedía se ha ido: esta conexión se queda a medias y se tira.
                        return Ok(());
                    }
                }
                f.close().await?;
                p.devolver();
                Ok::<_, IdeviceError>(())
            };
            if let Err(e) = leer.await {
                let _ = salida.send(Err(std::io::Error::other(explicar(e)))).await;
            }
        });
        Ok((largo, trozos))
    }

    /// Copia los originales a la carpeta de descargas y dice en qué carpeta quedan.
    pub async fn guardar(self: &std::sync::Arc<Self>, rutas: &[String]) -> Result<PathBuf, String> {
        let carpeta = descargas().join("iRob Screen");
        tokio::fs::create_dir_all(&carpeta).await.map_err(|e| format!("No se pudo crear la carpeta: {e}"))?;
        for ruta in rutas {
            let (_, mut trozos) = self.abrir(ruta).await?;
            let destino = sin_pisar(&carpeta, ruta.rsplit('/').next().unwrap_or("foto"));
            let mut provisional = destino.clone().into_os_string();
            provisional.push(".parcial");
            let escribir = async {
                let mut f = tokio::fs::File::create(&provisional).await?;
                while let Some(t) = trozos.recv().await {
                    f.write_all(&t?).await?;
                }
                f.flush().await?;
                drop(f);
                tokio::fs::rename(&provisional, &destino).await
            };
            if let Err(e) = escribir.await {
                let _ = tokio::fs::remove_file(&provisional).await;
                return Err(format!("No se pudo guardar: {e}"));
            }
        }
        info!("Guardadas {} fotos", rutas.len());
        Ok(carpeta)
    }
}

/// Un nombre que no exista todavía: «IMG_1.JPG», «IMG_1 (2).JPG»…
fn sin_pisar(carpeta: &std::path::Path, nombre: &str) -> PathBuf {
    let (base, ext) = nombre.rsplit_once('.').unwrap_or((nombre, ""));
    let otros = (2..).map(|n| carpeta.join(format!("{base} ({n}).{ext}")));
    std::iter::once(carpeta.join(nombre)).chain(otros).find(|r| !r.exists()).unwrap_or_else(|| carpeta.join(nombre))
}

#[cfg(windows)]
fn descargas() -> PathBuf {
    use std::os::windows::ffi::OsStringExt as _;
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath},
    };
    let mut texto = std::ptr::null_mut();
    // SAFETY: Windows reserva `texto`, acabado en cero, y se libera siempre después de copiarlo.
    let ruta = unsafe {
        let bien = SHGetKnownFolderPath(&FOLDERID_Downloads, 0, std::ptr::null_mut(), &mut texto) >= 0 && !texto.is_null();
        let ruta = bien.then(|| {
            let largo = (0..).take_while(|i| *texto.add(*i) != 0).count();
            std::ffi::OsString::from_wide(std::slice::from_raw_parts(texto, largo)).into()
        });
        CoTaskMemFree(texto.cast());
        ruta
    };
    ruta.unwrap_or_else(|| PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Downloads"))
}

#[cfg(not(windows))]
fn descargas() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Downloads")
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn escoge_fotos_y_quita_el_video_de_las_live() {
        let n = ["IMG_1.HEIC", "IMG_1.MOV", "IMG_1.AAE", "IMG_2.MOV", ".IMG_3.JPG", "IMG_4.png", "nota.txt"];
        assert_eq!(escoger(n.map(String::from).into()), ["IMG_1.HEIC", "IMG_2.MOV", "IMG_4.png"]);
    }

    #[test]
    fn solo_da_fotos() {
        assert!(valida("/DCIM/100APPLE/IMG_1.HEIC").is_ok());
        for mala in ["/DCIM/../Books/a.jpg", "/PhotoData/Photos.sqlite", "/PhotoData/a.jpg", "/DCIM/100APPLE/.x.jpg"] {
            assert!(valida(mala).is_err(), "{mala}");
        }
    }

    #[test]
    fn no_pisa_lo_que_ya_hay() {
        let c = std::env::temp_dir().join(format!("irob-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&c).unwrap();
        assert_eq!(sin_pisar(&c, "a.JPG"), c.join("a.JPG"));
        std::fs::write(c.join("a.JPG"), "").unwrap();
        std::fs::write(c.join("a (2).JPG"), "").unwrap();
        assert_eq!(sin_pisar(&c, "a.JPG"), c.join("a (3).JPG"));
        std::fs::remove_dir_all(&c).unwrap();
    }
}
