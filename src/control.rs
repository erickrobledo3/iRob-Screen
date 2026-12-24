//! Toques, teclado, botones, giro y portapapeles.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use idevice::{
    IdeviceError, RsdService as _,
    core_device::{OrientationServiceClient, RotationDirection},
    xpc,
    xpc::XPCObject,
};
use serde_json::json;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::{
    dedo,
    emisor::{Boton, Emisor, Entrada, Giro},
    error::{Fallo, Resultado, con_limite},
    portapapeles::{self, Copiado},
    tunel::Tunel,
    xpc::{Canal, FUNCION},
};

const SUPERFICIE: &str = "com.apple.coredevice.hid.universalhidservice";
const BOTONES: &str = "com.apple.coredevice.hid.indigo";
const PANTALLA_TACTIL: u64 = 257;
const TECLADO: u64 = 0x1_0000_2001;

/// Teclado USB corriente de 240 teclas, en el formato que describe el estándar HID.
const DESCRIPCION_TECLADO: [u8; 68] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01, 0x95, 0x08, 0x75,
    0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x05, 0x07, 0x19, 0x00, 0x29, 0xff, 0x15, 0x00, 0x26, 0xff,
    0x00, 0x95, 0x06, 0x75, 0x08, 0x81, 0x00, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x95, 0x05,
    0x75, 0x01, 0x91, 0x02, 0x95, 0x01, 0x75, 0x03, 0x91, 0x01, 0xc0,
];

/// Reloj de 48 bits que acompaña a cada toque o tecla. Con él calcula el iPhone la velocidad del dedo, así que tiene que
/// decir cuándo se hizo el gesto y no cuándo sale de aquí: si la conexión se atasca, salen varios juntos.
fn hora(cuando: Instant) -> [u8; 6] {
    static INICIO: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let n = cuando.duration_since(*INICIO.get_or_init(|| cuando)).as_nanos() as u64 + 1_000_000_000;
    let b = n.to_le_bytes();
    [b[0], b[1], b[2], b[3], b[4], b[5]]
}

fn informe_toque(x: u16, y: u16, fin: bool, cuando: Instant) -> Vec<u8> {
    let mut b = vec![0; 58];
    b[..4].copy_from_slice(&[0x09, 1, 5, if fin { 0x02 } else { 0xC2 }]);
    b[4..6].copy_from_slice(&x.to_le_bytes());
    b[6..8].copy_from_slice(&y.to_le_bytes());
    b[40] = 2;
    b[44..50].copy_from_slice(&hora(cuando));
    b
}

fn informe_teclas(pulsadas: &[u8]) -> Vec<u8> {
    let mut b = vec![0; 39];
    b[0] = 1;
    for u in pulsadas.iter().filter(|u| **u < 240) {
        b[1 + *u as usize / 8] |= 1 << (u % 8);
    }
    b[31..37].copy_from_slice(&hora(Instant::now()));
    b
}

/// Los informes con los que pasar de unas teclas pulsadas a otras. Mayúsculas, Comando y demás tienen que ir por
/// delante: si llegan a la vez que la letra, el dispositivo lee antes la letra y sale en minúscula.
fn pasos(antes: &[u8], ahora: &[u8]) -> Vec<Vec<u8>> {
    let modificador = |t: &&u8| **t >= 0xE0;
    let siguen: Vec<u8> = ahora.iter().filter(|t| !modificador(t) && antes.contains(t)).copied().collect();
    let con = |de: &[u8]| de.iter().filter(modificador).chain(&siguen).copied().collect::<Vec<u8>>();
    let mut pasos = vec![antes.to_vec()];
    for p in [con(antes), con(ahora), ahora.to_vec()] {
        if pasos.last().is_none_or(|u| informe_teclas(u)[..31] != informe_teclas(&p)[..31]) {
            pasos.push(p);
        }
    }
    pasos.split_off(1)
}

fn peticion(contenido: XPCObject) -> XPCObject {
    xpc!({
        "featureIdentifier": format!("{FUNCION}remote.universalhidservice"),
        "messageType": "Request",
        "payload": contenido
    })
}

fn crear_teclado() -> XPCObject {
    peticion(xpc!({
        "createService": { "_0": {
            "DeviceUsagePairs": [{ "DeviceUsage": 6i64, "DeviceUsagePage": 1i64 }],
            "PrimaryUsage": 6u64,
            "PrimaryUsagePage": 1u64,
            "Product": "Teclado de iRob Screen",
            "ProductID": 0x250i64,
            "VendorID": 0x5aci64,
            "_CoreDevice_codablePropertyStorage": {
                "Manufacturer": { "string": "iRob Screen" },
                "Product": { "string": "Teclado de iRob Screen" },
                "ProductID": { "int": 0x250i64 },
                "VendorID": { "int": 0x5aci64 },
                "PrimaryUsage": { "int": 6i64 },
                "PrimaryUsagePage": { "int": 1i64 },
                "DeviceUsagePairs": { "array": [{ "dictionary": {
                    "DeviceUsage": { "int": 6i64 },
                    "DeviceUsagePage": { "int": 1i64 }
                } }] },
                "Transport": { "string": "USB" },
                "ReportDescriptor": { "data": DESCRIPCION_TECLADO.to_vec() },
                "UniversalControlVirtualService": { "bool": true },
                "_ServiceID": { "uint": TECLADO }
            },
            "_ServiceID": TECLADO
        } }
    }))
}

/// Pantalla táctil y teclado, que comparten conexión.
struct Superficie {
    canal: Canal,
    tactil: u64,
    teclado: Option<u64>,
    pulsadas: Vec<u8>,
}

fn entero(v: &plist::Value) -> Option<u64> {
    v.as_unsigned_integer().or_else(|| v.as_signed_integer().and_then(|n| n.try_into().ok()))
}

impl Superficie {
    async fn abrir(tunel: &Tunel, pantalla: Option<&str>) -> Resultado<Self> {
        let mut canal = Canal::abrir(&tunel.red, &tunel.indice, SUPERFICIE).await?;
        let vacio = XPCObject::Dictionary(Default::default());
        let lista = con_limite(10, "Pantalla táctil", canal.pedir(peticion(xpc!({ "connectedServices": vacio })))).await?;
        let servicios = lista.get("connectedServices").and_then(|s| s.as_array());
        let propia = servicios.into_iter().flatten().filter_map(|s| s.as_dictionary()).find(|s| {
            pantalla.is_some() && s.get("displayUUID").and_then(|u| u.as_string()) == pantalla
        });
        let tactil = propia.and_then(|s| entero(s.get("_ServiceID")?)).unwrap_or(PANTALLA_TACTIL);
        info!("Toques a la superficie {tactil}");
        Ok(Self { canal, tactil, teclado: None, pulsadas: vec![] })
    }

    async fn enviar(&mut self, servicio: u64, informe: Vec<u8>) -> Resultado<()> {
        Ok(self.canal.enviar(peticion(xpc!({ "send": { "_0": informe, "_1": servicio } }))).await?)
    }

    async fn ejecutar(&mut self, e: &Entrada, cuando: Instant) -> Resultado<()> {
        match e {
            Entrada::Tocar { x, y, fin, .. } => {
                self.enviar(self.tactil, informe_toque(*x, *y, *fin, cuando)).await
            }
            Entrada::Teclas { pulsadas } => {
                let teclado = match self.teclado {
                    Some(t) => t,
                    None => {
                        let r = con_limite(10, "Teclado", self.canal.pedir(crear_teclado())).await?;
                        // El iPhone tarda un momento en darse cuenta de que tiene un teclado nuevo.
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        *self.teclado.insert(r.get("serviceID").and_then(entero).unwrap_or(TECLADO))
                    }
                };
                for (i, p) in pasos(&self.pulsadas, pulsadas).into_iter().enumerate() {
                    if i > 0 {
                        tokio::time::sleep(Duration::from_millis(12)).await;
                    }
                    self.enviar(teclado, informe_teclas(&p)).await?;
                }
                self.pulsadas.clone_from(pulsadas);
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

async fn superficies(tunel: &Tunel, mut cola: mpsc::Receiver<(Instant, Entrada)>, pantalla: Option<String>) {
    let mut abierta: Option<Superficie> = None;
    while let Some((cuando, e)) = cola.recv().await {
        for intento in 0..2 {
            if abierta.is_none() {
                abierta = Superficie::abrir(tunel, pantalla.as_deref()).await.inspect_err(|e| warn!("Sin control: {e:?}")).ok();
            }
            let Some(s) = &mut abierta else { break };
            match s.ejecutar(&e, cuando).await {
                Ok(()) => break,
                Err(fallo) => {
                    warn!("Se reabre el control (intento {intento}): {fallo:?}");
                    abierta = None;
                }
            }
        }
    }
}

async fn pulsar(canal: &mut Canal, boton: Boton) -> Result<(), IdeviceError> {
    let (codigo, tiempo, veces) = match boton {
        Boton::Inicio => (0x40u64, 50, 1),
        Boton::Apps => (0x40, 50, 2),
        Boton::Bloquear => (0x30, 50, 1),
        Boton::SubirVolumen => (0xE9, 50, 1),
        Boton::BajarVolumen => (0xEA, 50, 1),
        Boton::Siri => (0xCF, 1000, 1),
    };
    for vez in 0..veces {
        if vez > 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        for estado in [1u64, 2] {
            canal
                .enviar(xpc!({
                    "featureIdentifier": format!("{FUNCION}remote.hid.button"),
                    "messageType": "IndigoButtonEvent",
                    "payload": { "state": estado, "usagePage": 0x0Cu64, "usageCode": codigo }
                }))
                .await?;
            if estado == 1 {
                tokio::time::sleep(Duration::from_millis(tiempo)).await;
            }
        }
    }
    Ok(())
}

fn quejarse(que: &str, r: Resultado<()>, emisor: &Emisor) {
    if let Err(fallo) = r {
        warn!("No se pudo {que}: {fallo:?}");
        let texto = match fallo {
            Fallo::Espera(_, t) | Fallo::Error(t) => t,
        };
        emisor.texto(json!({"t": "aviso", "texto": texto}));
    }
}

async fn ordenes(tunel: &Tunel, mut cola: mpsc::Receiver<Entrada>, emisor: &Emisor) {
    let mut botones: Option<Canal> = None;
    while let Some(e) = cola.recv().await {
        quejarse("hacer lo pedido", orden(tunel, &mut botones, &e).await, emisor);
    }
}

/// Copiar y pegar va aparte: con un vídeo puede tardar, y mientras los botones tienen que responder.
async fn copias(tunel: &Tunel, mut cola: mpsc::Receiver<Entrada>, emisor: &Emisor) {
    let mut anterior = None;
    while let Some(e) = cola.recv().await {
        let r = match e {
            Entrada::Pegar { texto } => portapapeles::poner_texto(tunel, &texto).await.map(|()| emisor.texto(json!({"t": "pegado"}))),
            Entrada::Archivos(a) => {
                let cuantos = a.0.len();
                info!("Se mandan {cuantos} archivos al dispositivo");
                portapapeles::poner(tunel, &a.0).await.map(|()| emisor.texto(json!({"t": "pegado", "archivos": cuantos})))
            }
            _ => portapapeles::leer(tunel, &mut anterior).await.map(|c| match c {
                Copiado::Nada => {}
                Copiado::Texto(texto) => emisor.texto(json!({"t": "copiado", "texto": texto})),
                Copiado::Archivos(a) => {
                    let lista: Vec<_> = a.iter().map(|a| json!({"nombre": a.nombre, "tipo": a.tipo})).collect();
                    emisor.guardar_copiados(a);
                    emisor.texto(json!({"t": "archivos", "lista": lista, "llave": crate::servidor::llave()}));
                }
            }),
        };
        quejarse("copiar o pegar", r, emisor);
    }
}

async fn orden(tunel: &Tunel, botones: &mut Option<Canal>, e: &Entrada) -> Resultado<()> {
    let (mut red, mut indice) = (tunel.red.clone(), tunel.indice.clone());
    match e {
        Entrada::Boton { nombre } => {
            if let Some(c) = botones
                && pulsar(c, *nombre).await.is_ok()
            {
                return Ok(());
            }
            let c = botones.insert(Canal::abrir(&tunel.red, &tunel.indice, BOTONES).await?);
            Ok(pulsar(c, *nombre).await?)
        }
        Entrada::Girar { hacia } => {
            let hacia = match hacia {
                Giro::Izquierda => RotationDirection::Left,
                Giro::Derecha => RotationDirection::Right,
            };
            con_limite(10, "Girar", async {
                OrientationServiceClient::connect_rsd(&mut red, &mut indice).await?.rotate(hacia).await
            })
            .await
            .map(drop)
        }
        _ => Ok(()),
    }
}

/// Reparte lo que hace la persona. Los botones van aparte para no frenar los toques.
pub async fn atender(tunel: Arc<Tunel>, mut entradas: mpsc::Receiver<Entrada>, emisor: &Emisor, pantalla: Option<String>) {
    let (a_superficie, cola_superficie) = mpsc::channel(256);
    let (a_ordenes, cola_ordenes) = mpsc::channel(16);
    let (a_copias, cola_copias) = mpsc::channel(4);
    let (a_dedo, avisos) = std::sync::mpsc::channel();
    let salida = a_superficie.clone();
    std::thread::spawn(move || dedo::repartir(&avisos, &salida));
    let repartir = async {
        // Se queda aquí para que el hilo termine con la conexión.
        let a_dedo = a_dedo;
        while let Some(e) = entradas.recv().await {
            match e {
                Entrada::Tocar { .. } => drop(a_dedo.send((Instant::now(), e))),
                Entrada::Teclas { .. } => drop(a_superficie.send((Instant::now(), e)).await),
                Entrada::Pegar { .. } | Entrada::Copiar | Entrada::Archivos(_) => drop(a_copias.try_send(e)),
                _ => drop(a_ordenes.try_send(e)),
            }
        }
    };
    tokio::join!(
        repartir,
        superficies(&tunel, cola_superficie, pantalla),
        ordenes(&tunel, cola_ordenes, emisor),
        copias(&tunel, cola_copias, emisor)
    );
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn informes_iguales_a_los_que_acepta_un_iphone_real() {
        let toque = informe_toque(1000, 2000, false, Instant::now());
        assert_eq!(toque[..8], [0x09, 1, 5, 0xc2, 0xe8, 3, 0xd0, 7]);
        let teclas = informe_teclas(&[4, 0xE1]);
        assert_eq!(teclas.len(), 39);
        assert_eq!((teclas[1], teclas[1 + 28]), (0x10, 0x02));
    }

    #[test]
    fn el_toque_lleva_la_hora_del_gesto() {
        let t = Instant::now();
        let hora = |cuando| {
            let b = informe_toque(0, 0, false, cuando);
            b[44..50].iter().rev().fold(0u64, |n, b| n << 8 | *b as u64)
        };
        // Aunque los dos salgan a la vez.
        let antes = hora(t + Duration::from_millis(20));
        assert_eq!(hora(t + Duration::from_millis(28)) - antes, 8_000_000);
    }

    #[test]
    fn la_mayuscula_llega_antes_que_la_letra() {
        const M: u8 = 0xE1;
        assert_eq!(pasos(&[], &[M, 4]), [vec![M], vec![M, 4]]);
        assert_eq!(pasos(&[M, 4], &[]), [vec![M], vec![]], "y se suelta después");
        assert_eq!(pasos(&[], &[4]), [vec![4]]);
        assert_eq!(pasos(&[4], &[]), [Vec::<u8>::new()]);
        assert_eq!(pasos(&[4], &[M, 4, 5]), [vec![M, 4], vec![M, 4, 5]], "escribiendo deprisa");
        assert_eq!(pasos(&[M, 4], &[5]), [vec![M], vec![], vec![5]]);
        assert!(pasos(&[4, 5], &[5, 4]).is_empty());
    }
}
