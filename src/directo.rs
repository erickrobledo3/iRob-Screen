//! Pantalla, sonido y control de un dispositivo con iOS 27 o posterior, sin instalarle nada.

use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

use fdk_aac_rs::decoder::{DecodeFlags, Decoder};
use idevice::{tcp::handle::UdpSocketHandle, xpc, xpc::XPCObject};
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::{
    cable::{Cable, Despierto},
    control,
    emisor::{Emisor, SONIDO},
    error::{Fallo, Resultado},
    hevc::{Receptor, leer_rtp, marca_rtp},
    oferta::{self, Medio},
    ritmo::Ritmo,
    tunel::{PANTALLA, Tunel},
    xpc::Canal,
};

const INFORMACION: &str = "com.apple.coredevice.deviceinfo";
/// El iPhone manda algo cada segundo aunque la pantalla no cambie. Si calla, se cortó.
const SILENCIO_MAXIMO: Duration = Duration::from_secs(5);
/// Si en este tiempo no llega ni una imagen completa, se empieza de nuevo.
const PRIMERA_IMAGEN: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Default)]
struct Pantalla {
    id: i64,
    unico: Option<String>,
    ancho: f64,
    alto: f64,
    giro: i32,
}

fn numero(v: &plist::Value) -> Option<f64> {
    v.as_real().or_else(|| v.as_signed_integer().map(|n| n as f64)).or_else(|| v.as_unsigned_integer().map(|n| n as f64))
}

/// La pantalla propia que está encendida: un iPhone plegable tiene dos.
fn elegir_pantalla(info: &plist::Value) -> Option<Pantalla> {
    let lista = info.as_dictionary()?.get("displays")?.as_array()?;
    let si = |d: &plist::Dictionary, clave: &str| d.get(clave).and_then(|v| v.as_boolean()).unwrap_or(false);
    let d = lista
        .iter()
        .filter_map(|d| d.as_dictionary())
        .filter(|d| !si(d, "external"))
        .max_by_key(|d| (si(d, "active"), si(d, "primary")))?;
    let medidas = d.get("currentMode").and_then(|m| m.as_dictionary()?.get("size")?.as_array());
    let medida = |i: usize| medidas.and_then(|m| numero(m.get(i)?)).unwrap_or(0.0);
    let giro = match d.get("currentOrientation").and_then(|o| o.as_string()) {
        Some("rot90") => 90,
        Some("rot180") => 180,
        Some("rot270") => -90,
        _ => 0,
    };
    Some(Pantalla {
        id: numero(d.get("displayId")?)? as i64,
        unico: d.get("uniqueId").and_then(|u| u.as_string()).map(str::to_owned),
        ancho: medida(0),
        alto: medida(1),
        giro,
    })
}

struct Flujo {
    red: UdpSocketHandle,
    puerto: u16,
    nuestro: u32,
    suyo: u32,
}

impl Flujo {
    async fn iniciar(servicio: &mut Canal, tunel: &Tunel, medio: Medio, sesion: Uuid, pantalla: i64) -> Resultado<Self> {
        let red = tunel.red.bind_udp(0).await?;
        let llamada = Uuid::new_v4().to_string().to_uppercase();
        let oferta = oferta::crear(medio, &llamada, Uuid::new_v4().as_u128() as u32)?;
        let mut opciones = xpc!({
            "AVCMediaStreamNegotiatorAccessNetworkType": { "int": 1i64 },
            "AVCMediaStreamNegotiatorTransportProtocolType": { "int": 2i64 },
            "avcMediaStreamOptionClientSessionID": { "uuid": sesion }
        });
        if let (Medio::Video, XPCObject::Dictionary(o)) = (medio, &mut opciones) {
            o.insert("CoreDeviceVideoDisplayMode".into(), xpc!({ "string": "DisplayByID" }));
            o.insert("VideoStreamForDisplayID".into(), xpc!({ "int": pantalla }));
        }
        let entrada = xpc!({
            "clientSupportedFeatures": 140u64,
            "direction": "output",
            "negotiatorOffer": oferta,
            "options": opciones,
            "receiverIP": tunel.red.host_ip().to_string(),
            "receiverPort": red.local_port() as u64,
            "senderIP": tunel.red.peer_ip().to_string(),
            "timeout": 20u64,
            "type": if medio == Medio::Video { "video" } else { "audio" }
        });
        let r = servicio.invocar("startmediastream", Some("mediastreamstart"), entrada).await?;
        let config = r.as_dictionary().and_then(|d| d.get("connection")?.as_dictionary()?.get("streamConfig")?.as_dictionary());
        let campo = |clave: &str| {
            let n = config.and_then(|c| numero(c.get(clave)?)).map(|n| n as i64);
            n.ok_or_else(|| Fallo::Error(format!("La respuesta de {medio:?} no trae {clave}.")))
        };
        Ok(Self {
            red,
            puerto: campo("SourcePort")? as u16,
            suyo: campo("LocalSSRC")? as u32,
            nuestro: campo("RemoteSSRC")? as u32,
        })
    }

    async fn enviar(&self, b: Vec<u8>) {
        if let Err(e) = self.red.send_to(self.puerto, b).await {
            debug!("No salió un paquete de control: {e}");
        }
    }

    /// Informe de recepción. Sin él, el iPhone corta a los 20 segundos.
    async fn informar(&self, secuencia: u32) {
        let mut b = vec![0x81, 0xC9, 0, 7];
        for n in [self.nuestro, self.suyo, 0, secuencia, 0, 0, 0] {
            b.extend_from_slice(&n.to_be_bytes());
        }
        b.extend_from_slice(&[0x81, 0xCA, 0, 2]);
        b.extend_from_slice(&self.nuestro.to_be_bytes());
        b.extend_from_slice(&[1, 0, 0, 0]);
        self.enviar(b).await;
    }

    async fn pedir_imagen_completa(&self) {
        let mut b = vec![0x81, 0xCE, 0, 2];
        b.extend_from_slice(&self.nuestro.to_be_bytes());
        b.extend_from_slice(&self.suyo.to_be_bytes());
        self.enviar(b).await;
    }
}

/// Decide cuándo pedir una imagen completa.
///
/// Con mucho movimiento el iPhone puede bajar la resolución y la calidad, y solo las recupera en una imagen completa. Como
/// pesa mucho y se nota como un tirón, no se pide en plena marcha salvo que la ventana vea que hace falta: se pide al parar.
struct Peticiones {
    ultima: Option<Instant>,
    pendiente: bool,
    recientes: VecDeque<(Instant, usize)>,
    movimiento: Option<Instant>,
}

impl Peticiones {
    const MINIMO: Duration = Duration::from_millis(700);
    const SEGUNDO: Duration = Duration::from_secs(1);
    const CALMA: Duration = Duration::from_millis(1500);
    const REPOSO: Duration = Duration::from_secs(10);
    const MUCHO: usize = 200_000;

    fn new() -> Self {
        Self { ultima: None, pendiente: true, recientes: VecDeque::new(), movimiento: None }
    }

    fn llego(&mut self, ahora: Instant, clave: bool, bytes: usize) {
        if clave {
            self.pendiente = false;
        } else {
            self.recientes.push_back((ahora, bytes));
        }
    }

    fn toca(&mut self, ahora: Instant) -> bool {
        while self.recientes.front().is_some_and(|(t, _)| ahora - *t > Self::SEGUNDO) {
            self.recientes.pop_front();
        }
        if self.recientes.iter().map(|(_, n)| n).sum::<usize>() >= Self::MUCHO {
            self.movimiento = Some(ahora);
        }
        let desde = self.ultima.map_or(Duration::MAX, |u| ahora - u);
        let toca = match self.movimiento {
            _ if desde < Self::MINIMO => false,
            _ if self.pendiente => true,
            Some(m) => ahora - m >= Self::CALMA,
            None => desde >= Self::REPOSO,
        };
        if toca {
            self.ultima = Some(ahora);
            if self.movimiento.is_some_and(|m| m != ahora) {
                self.movimiento = None;
            }
        }
        toca
    }
}

async fn video(flujo: &Flujo, emisor: &Emisor) -> Resultado<()> {
    let mut receptor = Receptor::new();
    let mut peticiones = Peticiones::new();
    let inicio = Instant::now();
    let (mut ultimo, mut informe, mut hubo_imagen) = (inicio, inicio, false);
    let (mut ritmo, mut medido) = (Ritmo::default(), inicio);
    let mut reloj = tokio::time::interval(Duration::from_millis(100));
    reloj.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            d = flujo.red.recv() => {
                let d = d.map_err(|_| Fallo::Espera("perdido", "Se perdió la conexión con el dispositivo.".into()))?;
                ultimo = Instant::now();
                let Some((secuencia, fin, contenido)) = leer_rtp(&d.data) else { continue };
                let r = receptor.paquete(secuencia, fin, contenido);
                peticiones.pendiente |= r.falta_clave;
                ritmo.cortes += r.falta_clave as usize;
                if let Some(c) = r.config {
                    info!("Vídeo {}", c.codec);
                    emisor.video(&c.codec, &c.hvcc);
                }
                if let Some(i) = r.imagen {
                    if !hubo_imagen {
                        info!("Primera imagen a los {:.1} s", inicio.elapsed().as_secs_f32());
                        hubo_imagen = true;
                    }
                    peticiones.llego(ultimo, i.clave, i.datos.len());
                    let marca = marca_rtp(&d.data);
                    ritmo.llego(ultimo, marca, i.datos.len(), i.clave);
                    emisor.imagen(i.clave, marca, ultimo, &i.datos);
                }
            }
            _ = emisor.falta_imagen.notified() => peticiones.pendiente = true,
            _ = reloj.tick() => {
                let ahora = Instant::now();
                if let (Some(s), true) = (receptor.secuencia(), ahora - informe >= Duration::from_secs(1)) {
                    informe = ahora;
                    flujo.informar(s).await;
                }
                if ahora - medido >= Duration::from_secs(10) {
                    medido = ahora;
                    if let Some(r) = ritmo.resumen() {
                        info!("iPhone: {r}");
                    }
                }
                if ahora - ultimo > SILENCIO_MAXIMO || (!hubo_imagen && ahora - inicio > PRIMERA_IMAGEN) {
                    return Err(Fallo::Error("El dispositivo dejó de enviar la pantalla.".into()));
                }
            }
        }
        if peticiones.toca(Instant::now()) {
            flujo.pedir_imagen_completa().await;
        }
    }
}

/// AAC-ELD, 48 kHz, estéreo, 480 muestras por paquete.
fn descodificador() -> Option<Decoder> {
    Decoder::with_config(&[0xF8, 0xE6, 0x50, 0x00]).inspect_err(|e| warn!("Sin sonido: {e}")).ok()
}

async fn sonido(flujo: Option<&Flujo>, emisor: &Emisor) {
    let (Some(flujo), Some(mut dec)) = (flujo, descodificador()) else {
        return std::future::pending().await;
    };
    let mut secuencia = 0u32;
    let mut fallos = 0;
    let mut pcm = [0i16; 4096];
    let mut reloj = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            d = flujo.red.recv() => {
                let Ok(d) = d else { return std::future::pending().await };
                let Some((s, _, contenido)) = leer_rtp(&d.data) else { continue };
                let atras = (secuencia as u16).wrapping_sub(s);
                if secuencia == 0 || atras > 0x8000 {
                    secuencia = secuencia.wrapping_add(s.wrapping_sub(secuencia as u16) as u32);
                }
                if contenido.is_empty() {
                    continue;
                }
                let leido = dec.fill(contenido).and_then(|_| dec.decode_frame(&mut pcm, DecodeFlags::empty()));
                let muestras = match leido {
                    Ok(f) => f.samples(),
                    Err(e) => {
                        fallos += 1;
                        debug!("Paquete de sonido ilegible: {e}");
                        // Tras un error puede quedarse atascado para siempre.
                        if fallos % 5 == 0 && let Some(nuevo) = descodificador() {
                            dec = nuevo;
                        }
                        continue;
                    }
                };
                if muestras.iter().any(|m| *m != 0) {
                    let b: Vec<u8> = muestras.iter().flat_map(|m| m.to_le_bytes()).collect();
                    emisor.datos(SONIDO, &b);
                }
            }
            _ = reloj.tick() => flujo.informar(secuencia).await,
        }
    }
}

/// Avisa a la ventana cuando el dispositivo gira.
async fn vigilar_giro(info: &mut Canal, emisor: &Emisor, id: i64) {
    if let Err(e) = info.suscribir("displayinfoupdates").await {
        warn!("Sin avisos de giro: {e}");
    }
    loop {
        match info.siguiente().await {
            Ok(novedades) => {
                for p in novedades.iter().filter_map(elegir_pantalla).filter(|p| p.id == id) {
                    emisor.pantalla(p.ancho, p.alto, p.giro);
                }
            }
            Err(e) => {
                debug!("Terminaron los avisos de giro: {e}");
                return std::future::pending().await;
            }
        }
    }
}

/// Muestra la pantalla hasta que se corta (devuelve el motivo) o se cierra la app.
pub async fn mostrar(
    tunel: Tunel,
    cable: &Cable,
    emisor: &Emisor,
    cerrar: &mut watch::Receiver<bool>,
    listo: impl FnOnce(),
) -> Resultado<()> {
    let mut info = Canal::abrir(&tunel.red, &tunel.indice, INFORMACION).await?;
    let datos = info.invocar("getdisplayinfo", None, XPCObject::Dictionary(Default::default())).await?;
    let pantalla = elegir_pantalla(&datos).ok_or_else(|| Fallo::Error("No encuentro la pantalla del dispositivo.".into()))?;
    info!("Pantalla {} de {}x{}", pantalla.id, pantalla.ancho, pantalla.alto);

    let mut servicio = Canal::abrir(&tunel.red, &tunel.indice, PANTALLA).await?;
    let sesion = Uuid::new_v4();
    let audio = match Flujo::iniciar(&mut servicio, &tunel, Medio::Sonido, sesion, pantalla.id).await {
        Ok(f) => Some(f),
        Err(e) => {
            warn!("Sin sonido: {e:?}");
            None
        }
    };
    let imagen = Flujo::iniciar(&mut servicio, &tunel, Medio::Video, sesion, pantalla.id).await?;

    let tunel = Arc::new(tunel);
    let (envia, recibe) = mpsc::channel(256);
    emisor.pantalla(pantalla.ancho, pantalla.alto, pantalla.giro);
    emisor.conectar(envia);
    listo();
    let resultado = tokio::select! {
        r = video(&imagen, emisor) => r,
        _ = sonido(audio.as_ref(), emisor) => Ok(()),
        _ = vigilar_giro(&mut info, emisor, pantalla.id) => Ok(()),
        _ = control::atender(tunel.clone(), recibe, emisor, pantalla.unico) => Ok(()),
        _ = async {
            if let Err(e) = Despierto::mantener(cable).await {
                warn!("La pantalla puede apagarse sola: {e}");
            }
            std::future::pending::<()>().await
        } => Ok(()),
        _ = cerrar.wait_for(|c| *c) => Ok(()),
    };
    emisor.desconectar();
    // Hay que despedirse: si no, el iPhone sigue un rato con la cámara y el micrófono ocupados.
    let despedida = async {
        let mut s = Canal::abrir(&tunel.red, &tunel.indice, PANTALLA).await?;
        s.invocar("stopmediastream", Some("mediastreamstop"), xpc!({ "stopAll": true })).await
    };
    if let Ok(Err(e)) = tokio::time::timeout(Duration::from_secs(2), despedida).await {
        debug!("No se pudo cerrar el vídeo: {e:?}");
    }
    resultado
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn pide_imagenes_completas_con_el_ritmo_que_conviene() {
        let t0 = Instant::now();
        let a = |ms: u64| t0 + Duration::from_millis(ms);
        let mut p = Peticiones::new();
        assert!(p.toca(a(0)), "la primera, nada más empezar");
        assert!(!p.toca(a(600)));
        assert!(p.toca(a(700)), "insiste hasta que llega");
        p.llego(a(800), true, 90_000);
        assert!(!p.toca(a(2000)), "ya la tiene");
        // Un segundo de mucho movimiento, y después calma.
        let mut cuando = vec![];
        for ms in (2000..9000).step_by(50) {
            if ms < 4000 {
                p.llego(a(ms), false, 20_000);
            }
            if p.toca(a(ms)) {
                cuando.push(ms);
            }
        }
        assert_eq!(cuando.len(), 1, "en marcha no: {cuando:?}");
        assert!(cuando[0] > 5500, "cuando ya está quieto: {cuando:?}");
        assert!(p.toca(a(20_000)), "de vez en cuando aunque no pase nada");
    }
}
