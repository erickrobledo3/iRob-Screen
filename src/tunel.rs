//! Túnel de red con el dispositivo y activación de sus funciones de desarrollador.

use std::{path::PathBuf, time::Duration};

use idevice::{
    IdeviceError, IdeviceService,
    core_device_proxy::CoreDeviceProxy,
    cryptexd::{self, CryptexdClient},
    mobile_image_mounter::ImageMounter,
    rsd::RsdHandshake,
    tcp::handle::AdapterHandle,
};
use idevice::RsdService as _;
use tracing::info;

use crate::{
    cable::{Cable, Datos},
    descarga::descargar,
    error::{Fallo, Resultado, con_limite},
    registro::carpeta_datos,
};

pub const PANTALLA: &str = "com.apple.coredevice.displayservice";
const IMAGEN_CRYPTEX: &str = "com.apple.MobileAsset.DDI";
/// Copia pública de los archivos de Xcode, en una versión fija que se sabe que funciona.
const ORIGEN: &str =
    "https://raw.githubusercontent.com/doronz88/DeveloperDiskImage/ddi-27C47.1/PersonalizedImages/";

pub struct Tunel {
    pub red: AdapterHandle,
    pub indice: RsdHandshake,
}

impl Tunel {
    pub async fn abrir(cable: &Cable) -> Resultado<Self> {
        con_limite(30, "Túnel", async {
            let proxy = CoreDeviceProxy::connect(cable).await?;
            let puerto = proxy.tunnel_info().server_rsd_port;
            let mut red = proxy.create_software_tunnel()?.to_async_handle();
            let indice = RsdHandshake::new(red.connect(puerto).await?).await?;
            Ok::<_, IdeviceError>(Self { red, indice })
        })
        .await
    }

    pub fn tiene(&self, servicio: &str) -> bool {
        self.indice.services.contains_key(servicio)
    }

    /// Abre el túnel y, si hace falta, instala antes el componente de Apple que da acceso a la pantalla.
    pub async fn con_pantalla(cable: &Cable) -> Resultado<Self> {
        let mut t = Self::abrir(cable).await?;
        if t.tiene(PANTALLA) {
            return Ok(t);
        }
        t.instalar_componente().await?;
        // Los servicios nuevos solo salen en el índice de una conexión nueva, y tardan un poco.
        for _ in 0..10 {
            drop(t);
            tokio::time::sleep(Duration::from_secs(1)).await;
            t = Self::abrir(cable).await?;
            if t.tiene(PANTALLA) {
                return Ok(t);
            }
        }
        Err(Fallo::Error("El componente de Apple se instaló, pero no se activó. Reinicia el iPhone y vuelve a probar.".into()))
    }

    async fn instalar_componente(&mut self) -> Resultado<()> {
        let archivos =
            ["Image.dmg", "Image.dmg.trustcache", "Image.dmg.cryptex_info", "Image.dmg.root_hash", "BuildManifest.plist"];
        let carpeta = archivos_de_apple("Xcode_iOS_DDI_Cryptex", &archivos).await?;
        let componente = cryptexd::Cryptex1Assets::load(&carpeta).await?;
        let previo =
            con_limite(30, "Componente de Apple", cryptexd::installed_ddi(&mut self.red, &mut self.indice)).await?;
        if previo.is_some() {
            // Está instalado pero no activo: hay que ponerlo de nuevo.
            info!("Reinstalando el componente de Apple");
            con_limite(60, "Componente de Apple", async {
                let c = CryptexdClient::connect_rsd(&mut self.red, &mut self.indice).await?;
                c.uninstall(IMAGEN_CRYPTEX, None).await
            })
            .await?;
        }
        let instalado = con_limite(
            240,
            "Instalar el componente de Apple",
            cryptexd::install_ddi(&mut self.red, &mut self.indice, &componente),
        )
        .await?;
        info!("Instalado {} {}", instalado.identifier, instalado.version);
        Ok(())
    }
}

/// Antes de iOS 27 el componente se carga con el servicio de imágenes, por el cable y sin túnel.
pub async fn montar_imagen(cable: &Cable, datos: &Datos) -> Resultado<()> {
    let mut montador = con_limite(20, "Imágenes", ImageMounter::connect(cable)).await?;
    // El iPhone responde con un error cuando no hay ninguna montada.
    if montador.lookup_image("Personalized").await.is_ok_and(|firma| !firma.is_empty()) {
        return Ok(());
    }
    let carpeta =
        archivos_de_apple("Xcode_iOS_DDI_Personalized", &["Image.dmg", "Image.dmg.trustcache", "BuildManifest.plist"]).await?;
    let leer = |n: &str| std::fs::read(carpeta.join(n));
    let (imagen, confianza, manifiesto) = (leer("Image.dmg")?, leer("Image.dmg.trustcache")?, leer("BuildManifest.plist")?);
    let mut montador = con_limite(20, "Imágenes", ImageMounter::connect(cable)).await?;
    con_limite(
        240,
        "Activar las funciones de desarrollador",
        montador.mount_personalized(cable, imagen, confianza, &manifiesto, None, datos.chip),
    )
    .await
}

/// Descarga los archivos una sola vez. El último de la lista se guarda al final: si está, están todos.
async fn archivos_de_apple(nombre: &str, archivos: &[&str]) -> Resultado<PathBuf> {
    let carpeta = carpeta_datos().join(nombre);
    if archivos.last().is_some_and(|u| carpeta.join(u).exists()) {
        return Ok(carpeta);
    }
    info!("Descargando {nombre}");
    std::fs::create_dir_all(&carpeta)?;
    for a in archivos {
        let datos = descargar(format!("{ORIGEN}{nombre}/{a}")).await?;
        let parcial = carpeta.join(format!("{a}.parcial"));
        std::fs::write(&parcial, datos)?;
        std::fs::rename(parcial, carpeta.join(a))?;
    }
    Ok(carpeta)
}
