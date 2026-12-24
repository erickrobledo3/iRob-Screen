//! Encontrar el dispositivo, por USB o por Wi-Fi, y conseguir que confíe en este PC.

use std::{collections::HashSet, net::Ipv4Addr, path::PathBuf, pin::Pin, sync::Arc, time::Duration};

use idevice::{
    Idevice, IdeviceError, IdeviceService,
    amfi::AmfiClient,
    lockdown::LockdownClient,
    pairing_file::PairingFile,
    provider::{IdeviceProvider, UsbmuxdProvider},
    usbmuxd::{Connection, UsbmuxdAddr},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::JoinSet,
};
use tracing::{debug, info, warn};

use crate::{
    error::{Fallo, Resultado, con_limite},
    registro::carpeta_datos,
    wifi,
};

const NOMBRE: &str = "espejo-iphone";
/// Tiempo para leer el aviso, desbloquear y escribir el código.
const ESPERA_CONFIAR: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
enum Via {
    Usb(Arc<UsbmuxdProvider>),
    Wifi(Ipv4Addr),
}

/// La conexión con el dispositivo. Lleva su propia ficha de confianza porque en algunos PC el
/// servicio de Apple se niega a guardarla (error 183).
#[derive(Debug, Clone)]
pub struct Cable {
    via: Via,
    udid: String,
    ficha: Option<PairingFile>,
}

type Futuro<T> = Pin<Box<dyn Future<Output = Result<T, IdeviceError>> + Send>>;

impl IdeviceProvider for Cable {
    fn connect(&self, puerto: u16) -> Futuro<Idevice> {
        match &self.via {
            Via::Usb(usb) => usb.connect(puerto),
            Via::Wifi(ip) => {
                let ip = *ip;
                Box::pin(async move {
                    let abrir = tokio::time::timeout(Duration::from_secs(4), TcpStream::connect((ip, puerto)));
                    let s = abrir.await.map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
                    s.set_nodelay(true)?;
                    Ok(Idevice::new(Box::new(s), NOMBRE))
                })
            }
        }
    }

    fn label(&self) -> &str {
        NOMBRE
    }

    fn get_pairing_file(&self) -> Futuro<PairingFile> {
        let ficha = self.ficha.clone().ok_or(IdeviceError::InvalidHostID);
        Box::pin(async { ficha })
    }
}

#[derive(Debug, Clone, Default)]
pub struct Datos {
    pub nombre: String,
    pub version: String,
    pub modelo: String,
    pub chip: u64,
}

impl Datos {
    /// Versión principal y secundaria, por ejemplo (27, 2).
    pub fn numeros(&self) -> (u32, u32) {
        let mut p = self.version.split('.').map(|x| x.parse().unwrap_or(0));
        (p.next().unwrap_or(0), p.next().unwrap_or(0))
    }
}

fn direccion() -> UsbmuxdAddr {
    if std::env::var_os("USBMUXD_SOCKET_ADDRESS").is_some()
        && let Ok(d) = UsbmuxdAddr::from_env_var()
    {
        return d;
    }
    UsbmuxdAddr::default()
}

pub type Hallado = (Cable, Datos);

/// Busca un dispositivo concreto, primero en el cable y después en la red.
pub async fn buscar(udid: &str) -> Resultado<Option<Hallado>> {
    let (por_cable, fallo) = por_usb(Some(udid)).await;
    if let Some(h) = por_cable.into_iter().next() {
        return Ok(Some(h));
    }
    let mut hallado = None;
    por_wifi(|u| u == udid, |h| hallado = Some(h)).await;
    match (hallado, fallo) {
        (None, Some(e @ Fallo::Error(_))) => Err(e),
        (h, _) => Ok(h),
    }
}

/// Los dispositivos enchufados y, si alguno no responde o falta el servicio de Apple, el motivo.
pub async fn por_usb(solo: Option<&str>) -> (Vec<Hallado>, Option<Fallo>) {
    let Ok(Ok(mut servicio)) = tokio::time::timeout(Duration::from_secs(5), direccion().connect(0)).await else {
        return (vec![], Some(Fallo::Espera("falta_itunes", String::new())));
    };
    let lista = match con_limite(10, "Servicio de Apple", servicio.get_devices()).await {
        Ok(l) => l,
        Err(e) => return (vec![], Some(e)),
    };
    let (mut hallados, mut fallo) = (vec![], None);
    for d in lista.into_iter().filter(|d| d.connection_type == Connection::Usb) {
        if solo.is_some_and(|u| u != d.udid) {
            continue;
        }
        let usb = d.to_provider(direccion(), NOMBRE);
        let cable = Cable { udid: usb.udid.clone(), via: Via::Usb(usb.into()), ficha: None };
        let leer = async { leer_datos(&mut LockdownClient::connect(&cable).await?).await };
        match con_limite(15, "Datos del dispositivo", leer).await {
            Ok(datos) => hallados.push((cable, datos)),
            Err(e) => fallo = Some(e),
        }
    }
    (hallados, fallo)
}

/// Busca en la red los dispositivos que ya confiaron en este PC por el cable: solo ellos responden.
/// Va avisando de cada uno según aparece.
pub async fn por_wifi(interesa: impl Fn(&str) -> bool, mut avisar: impl FnMut(Hallado)) {
    let fichas: Arc<Vec<(String, PairingFile)>> = Arc::new(
        rutas_fichas()
            .into_iter()
            .filter_map(|p| Some((p.file_stem()?.to_str()?.to_owned(), p)))
            .filter(|(udid, _)| interesa(udid))
            .filter_map(|(udid, p)| Some((udid, PairingFile::read_from_file(&p).ok()?)))
            .collect(),
    );
    if fichas.is_empty() {
        return;
    }
    // Las direcciones de otras veces suelen seguir valiendo, y sirven en redes que no dejan pasar los anuncios.
    let conocidas = direcciones();
    let mut pruebas = JoinSet::new();
    let probar = |pruebas: &mut JoinSet<_>, ip: Ipv4Addr| {
        let fichas = fichas.clone();
        pruebas.spawn(async move { probar_wifi(ip, &fichas).await.map(|h| (ip, h)) });
    };
    let mut vistas: HashSet<Ipv4Addr> = conocidas.iter().copied().collect();
    for ip in &vistas {
        probar(&mut pruebas, *ip);
    }
    let mut anunciados = wifi::anunciados();
    let mut hallados: Vec<(String, Ipv4Addr)> = vec![];
    let recoger = async {
        while hallados.len() < fichas.len() {
            tokio::select! {
                Some(ip) = anunciados.recv() => if vistas.insert(ip) {
                    probar(&mut pruebas, ip);
                },
                Some(r) = pruebas.join_next() => if let Ok(Some((ip, h))) = r
                    && !hallados.iter().any(|(u, _)| *u == h.0.udid)
                {
                    hallados.push((h.0.udid.clone(), ip));
                    avisar(h);
                },
                else => break,
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(6), recoger).await;
    recordar(hallados.into_iter().map(|(_, ip)| ip), &conocidas);
}

fn rutas_fichas() -> Vec<PathBuf> {
    let carpeta = std::fs::read_dir(carpeta_confianza()).into_iter().flatten().flatten();
    carpeta.map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "plist")).collect()
}

/// Direcciones en las que ya se encontró algún dispositivo, la más reciente primero.
fn direcciones() -> Vec<Ipv4Addr> {
    let texto = std::fs::read_to_string(ruta_direcciones()).unwrap_or_default();
    texto.lines().filter_map(|l| l.trim().parse().ok()).collect()
}

fn recordar(nuevas: impl Iterator<Item = Ipv4Addr>, conocidas: &[Ipv4Addr]) {
    let mut todas: Vec<Ipv4Addr> = vec![];
    for ip in nuevas.chain(conocidas.iter().copied()) {
        if !todas.contains(&ip) {
            todas.push(ip);
        }
    }
    todas.truncate(6);
    if todas != conocidas {
        let texto: String = todas.iter().map(|ip| format!("{ip}\n")).collect();
        if let Err(e) = std::fs::write(ruta_direcciones(), texto) {
            warn!("No se pudo recordar la dirección: {e}");
        }
    }
}

async fn probar_wifi(ip: Ipv4Addr, fichas: &[(String, PairingFile)]) -> Option<Hallado> {
    for (udid, ficha) in fichas {
        let cable = Cable { via: Via::Wifi(ip), udid: udid.clone(), ficha: Some(ficha.clone()) };
        let probar = async { leer_datos(&mut cable.sesion(ficha).await?).await };
        match tokio::time::timeout(Duration::from_secs(8), probar).await {
            Ok(Ok(datos)) => return Some((cable, datos)),
            // Es el dispositivo de otra persona, o la ficha de otro nuestro.
            Ok(Err(IdeviceError::InvalidHostID | IdeviceError::Rustls(_))) => {}
            r => {
                debug!("{ip} no responde: {r:?}");
                return None;
            }
        }
    }
    None
}

async fn leer_datos(l: &mut LockdownClient) -> Result<Datos, IdeviceError> {
    let valores = l.get_value(None, None).await?;
    let texto = |clave: &str| {
        let v = valores.as_dictionary().and_then(|d| d.get(clave)).and_then(|v| v.as_string());
        v.unwrap_or_default().to_owned()
    };
    let mut datos = Datos {
        nombre: texto("DeviceName"),
        version: texto("ProductVersion"),
        modelo: texto("ProductType"),
        chip: 0,
    };
    if datos.nombre.is_empty() {
        datos.nombre = "Dispositivo".into();
    }
    Ok(datos)
}

fn carpeta_confianza() -> PathBuf {
    carpeta_datos().join("confianza")
}

/// Dirección escrita a mano, para redes que no dejan pasar los anuncios. La prueba la siguiente búsqueda.
pub fn anotar_wifi(ip: &str) -> Result<(), String> {
    let ip: Ipv4Addr = ip.trim().parse().map_err(|_| "Escribe la dirección completa, como 192.168.1.23.")?;
    if !ip.is_private() && !ip.is_link_local() {
        return Err("Esa dirección no es de tu red local.".into());
    }
    if rutas_fichas().is_empty() {
        return Err("Conéctalo antes una vez por USB para dar permiso a este PC.".into());
    }
    recordar([ip].into_iter(), &direcciones());
    Ok(())
}

fn ruta_direcciones() -> PathBuf {
    carpeta_confianza().join("wifi.txt")
}

impl Cable {
    pub fn udid(&self) -> &str {
        &self.udid
    }

    pub fn es_wifi(&self) -> bool {
        matches!(self.via, Via::Wifi(_))
    }

    fn ruta_ficha(&self) -> PathBuf {
        carpeta_confianza().join(format!("{}.plist", self.udid()))
    }

    /// Guarda la ficha para la próxima vez, que puede ser sin cable.
    fn guardar_ficha(&self, ficha: &PairingFile) {
        let guardado = ficha.clone().serialize().map_err(Fallo::from).and_then(|b| {
            std::fs::create_dir_all(carpeta_confianza())?;
            Ok(std::fs::write(self.ruta_ficha(), b)?)
        });
        if let Err(e) = guardado {
            warn!("No se pudo guardar la confianza; habrá que aceptarla otra vez: {e:?}");
        }
    }

    /// Hace que el dispositivo acepte también por la red a los PC en los que confía.
    pub async fn permitir_wifi(&self, l: &mut LockdownClient) {
        const DONDE: &str = "com.apple.mobile.wireless_lockdown";
        const QUE: &str = "EnableWifiConnections";
        if l.get_value(Some(QUE), Some(DONDE)).await.is_ok_and(|v| v.as_boolean() == Some(true)) {
            return;
        }
        match l.set_value(QUE, true.into(), Some(DONDE)).await {
            Ok(()) => info!("La próxima vez se podrá conectar por Wi-Fi"),
            Err(e) => warn!("No se pudo permitir la conexión por Wi-Fi: {e}"),
        }
    }

    async fn sesion(&self, ficha: &PairingFile) -> Result<LockdownClient, IdeviceError> {
        let mut l = LockdownClient::connect(self).await?;
        l.start_session(ficha).await?;
        Ok(l)
    }

    /// Consigue una ficha que el dispositivo acepte. `avisar` se llama antes de que pregunte «¿Confiar?».
    pub async fn confiar(&mut self, avisar: impl FnOnce()) -> Resultado<LockdownClient> {
        if let (Via::Wifi(_), Some(ficha)) = (&self.via, &self.ficha) {
            // Ya se comprobó al encontrarlo, y por la red no se puede pedir una nueva.
            return con_limite(20, "Conexión segura", self.sesion(ficha)).await;
        }
        // Primero la nuestra; si no vale, la que haya guardado iTunes.
        for propia in [true, false] {
            let ficha = if propia {
                PairingFile::read_from_file(self.ruta_ficha()).ok()
            } else {
                match direccion().connect(1).await {
                    Ok(mut s) => s.get_pair_record(self.udid()).await.ok(),
                    Err(_) => None,
                }
            };
            let Some(ficha) = ficha else { continue };
            match con_limite(20, "Conexión segura", async { Ok::<_, Fallo>(self.sesion(&ficha).await) }).await? {
                Ok(l) => {
                    if !propia {
                        self.guardar_ficha(&ficha);
                    }
                    self.ficha = Some(ficha);
                    return Ok(l);
                }
                // Solo estas dos quieren decir que la ficha ya no vale; lo demás es otro problema.
                Err(IdeviceError::InvalidHostID | IdeviceError::Rustls(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }

        avisar();
        let buid = match direccion().connect(2).await {
            Ok(mut s) => s.get_buid().await.ok(),
            Err(_) => None,
        };
        let nuevo = || uuid::Uuid::new_v4().to_string().to_uppercase();
        let mut l = LockdownClient::connect(self).await?;
        let espera = tokio::time::timeout(ESPERA_CONFIAR, l.pair(nuevo(), buid.unwrap_or_else(nuevo), Some("iRob Screen")));
        let Ok(ficha) = espera.await else {
            return Fallo::espera("confiar");
        };
        let ficha = ficha?;
        self.guardar_ficha(&ficha);
        info!("El dispositivo confía en este PC");
        let l = con_limite(20, "Conexión segura", self.sesion(&ficha)).await?;
        self.ficha = Some(ficha);
        Ok(l)
    }

    /// Hace que «Modo de desarrollador» aparezca en Ajustes: está oculto hasta que un PC lo pide.
    pub async fn mostrar_modo_desarrollador(&self) -> Resultado<()> {
        con_limite(20, "Modo de desarrollador", async {
            AmfiClient::connect(self).await?.reveal_developer_mode_option_in_ui().await
        })
        .await
    }
}

/// Impide que la pantalla se apague mientras se está viendo. Termina solo si falla.
pub struct Despierto(Box<dyn idevice::ReadWrite>);

impl IdeviceService for Despierto {
    fn service_name() -> std::borrow::Cow<'static, str> {
        "com.apple.mobile.assertion_agent".into()
    }

    async fn from_stream(conexion: Idevice) -> Result<Self, IdeviceError> {
        conexion.get_socket().map(Self).ok_or(IdeviceError::NoEstablishedConnection)
    }
}

impl Despierto {
    pub async fn mantener(cable: &Cable) -> Result<(), IdeviceError> {
        let mut s = Self::connect(cable).await?.0;
        loop {
            let mut d = plist::Dictionary::new();
            for (clave, valor) in [
                ("CommandKey", "CommandCreateAssertion"),
                ("AssertionTypeKey", "PreventUserIdleSystemSleep"),
                ("AssertionNameKey", "iRob Screen"),
            ] {
                d.insert(clave.into(), valor.into());
            }
            d.insert("AssertionTimeoutKey".into(), 300.into());
            let mut b = Vec::new();
            plist::to_writer_xml(&mut b, &d)?;
            s.write_u32(b.len() as u32).await?;
            s.write_all(&b).await?;
            s.flush().await?;
            let largo = s.read_u32().await?;
            tokio::io::copy(&mut (&mut s).take(largo as u64), &mut tokio::io::sink()).await?;
            tokio::time::sleep(Duration::from_secs(120)).await;
        }
    }
}
