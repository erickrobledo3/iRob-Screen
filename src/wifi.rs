//! Encontrar el dispositivo en la red local, sin cable. Es el mismo mecanismo con el que iTunes
//! sincroniza por Wi-Fi: el iPhone se anuncia por Bonjour y acepta a los PC en los que ya confía.

use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};

use idevice::{IdeviceError, IdeviceService, heartbeat::HeartbeatClient};
use tokio::{net::UdpSocket, sync::mpsc, task::JoinHandle};
use tracing::{debug, warn};

use crate::{
    cable::Cable,
    error::{Resultado, con_limite},
};

const SERVICIO: &str = "_apple-mobdev2._tcp.local";
const GRUPO: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(224, 0, 0, 251)), 5353);
const BUSCAR: Duration = Duration::from_millis(2500);

/// Va dando las direcciones de los iPhone y iPad que se anuncian. Se acaba solo.
pub fn anunciados() -> mpsc::Receiver<Ipv4Addr> {
    let (envia, recibe) = mpsc::channel(16);
    // Se pregunta por todas las redes del PC: con una VPN o una máquina virtual, la principal no es la Wi-Fi.
    let mut redes: Vec<Ipv4Addr> = match if_addrs::get_if_addrs() {
        Ok(r) => r.iter().filter(|r| !r.is_loopback()).filter_map(|r| if let IpAddr::V4(i) = r.ip() { Some(i) } else { None }).collect(),
        Err(e) => {
            warn!("No se pueden leer las redes del PC: {e}");
            vec![]
        }
    };
    if redes.is_empty() {
        redes.push(Ipv4Addr::UNSPECIFIED); // la que Windows tenga como principal
    }
    debug!("Busco por Wi-Fi en {redes:?}");
    for propia in redes {
        let envia = envia.clone();
        tokio::spawn(async move {
            if let Ok(Err(e)) = tokio::time::timeout(BUSCAR, preguntar(propia, envia)).await {
                debug!("Sin Bonjour en {propia}: {e}");
            }
        });
    }
    recibe
}

async fn preguntar(propia: Ipv4Addr, envia: mpsc::Sender<Ipv4Addr>) -> std::io::Result<()> {
    let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None)?;
    s.set_multicast_if_v4(&propia)?;
    s.set_nonblocking(true)?;
    // Al preguntar desde un puerto cualquiera responden solo a este PC, y el cortafuegos lo deja pasar.
    s.bind(&SocketAddr::from((propia, 0)).into())?;
    let s = UdpSocket::from_std(s.into())?;
    let pregunta = pregunta();
    let mut vistas = HashSet::new();
    let mut datos = [0u8; 9000];
    let mut repetir = tokio::time::interval(Duration::from_millis(800));
    loop {
        tokio::select! {
            _ = repetir.tick() => { s.send_to(&pregunta, GRUPO).await?; }
            r = s.recv_from(&mut datos) => {
                // Windows avisa así de un envío anterior que nadie recogió; no es un fallo.
                let Ok((n, SocketAddr::V4(de))) = r else { continue };
                let Some(anunciadas) = leer_respuesta(&datos[..n]) else { continue };
                // Suele responder el propio iPhone, pero dormido puede hacerlo otro aparato en su nombre.
                for ip in anunciadas.into_iter().chain([*de.ip()]) {
                    if vistas.insert(ip) && envia.send(ip).await.is_err() {
                        return Ok(());
                    }
                }
            }
        }
    }
}

fn pregunta() -> Vec<u8> {
    let mut p = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for parte in SERVICIO.split('.') {
        p.push(parte.len() as u8);
        p.extend(parte.as_bytes());
    }
    p.extend([0, 0, 12, 0, 1]); // fin del nombre, tipo PTR, clase IN
    p
}

/// Direcciones IPv4 de una respuesta, si es de un iPhone o iPad.
fn leer_respuesta(d: &[u8]) -> Option<Vec<Ipv4Addr>> {
    let u16_en = |i: usize| Some(u16::from_be_bytes([*d.get(i)?, *d.get(i + 1)?]));
    if u16_en(2)? & 0x8000 == 0 {
        return None;
    }
    let mut i = 12;
    for _ in 0..u16_en(4)? {
        i = nombre(d, i)?.1 + 4;
    }
    let (mut es, mut ips) = (false, vec![]);
    for _ in 0..u16_en(6)? as usize + u16_en(8)? as usize + u16_en(10)? as usize {
        let (de, fin) = nombre(d, i)?;
        let (tipo, largo) = (u16_en(fin)?, u16_en(fin + 8)? as usize);
        let valor = d.get(fin + 10..fin + 10 + largo)?;
        match tipo {
            12 => es |= de.eq_ignore_ascii_case(SERVICIO),
            1 => ips.extend(<[u8; 4]>::try_from(valor).ok().map(Ipv4Addr::from)),
            _ => {}
        }
        i = fin + 10 + largo;
    }
    es.then_some(ips)
}

/// Lee un nombre DNS, con sus saltos a partes ya escritas, y dice dónde termina.
fn nombre(d: &[u8], mut i: usize) -> Option<(String, usize)> {
    let (mut partes, mut fin) = (vec![], None);
    // El tope evita dar vueltas sin fin con un paquete mal hecho.
    for _ in 0..64 {
        let largo = *d.get(i)? as usize;
        match largo {
            0 => return Some((partes.join("."), fin.unwrap_or(i + 1))),
            1..64 => {
                partes.push(String::from_utf8_lossy(d.get(i + 1..i + 1 + largo)?).into_owned());
                i += 1 + largo;
            }
            192.. => {
                fin.get_or_insert(i + 2);
                i = (largo & 63) << 8 | *d.get(i + 1)? as usize;
            }
            _ => return None,
        }
    }
    None
}

/// Responde al «latido» del dispositivo. Sin esto corta por Wi-Fi todos los servicios a los pocos
/// segundos, así que se abre antes que ninguno y dura lo que dure la conexión.
pub struct Latido(JoinHandle<()>);

impl Latido {
    pub async fn iniciar(cable: &Cable) -> Resultado<Self> {
        let mut c = con_limite(15, "Conexión por Wi-Fi", HeartbeatClient::connect(cable)).await?;
        Ok(Self(tokio::spawn(async move {
            let motivo: IdeviceError = loop {
                if let Err(e) = c.get_marco(60).await {
                    break e;
                }
                if let Err(e) = c.send_polo().await {
                    break e;
                }
            };
            warn!("Se perdió el latido por Wi-Fi: {motivo}");
        })))
    }
}

impl Drop for Latido {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn respuesta(servicio: &str) -> Vec<u8> {
        let mut r = vec![0, 0, 0x84, 0, 0, 1, 0, 1, 0, 0, 0, 1];
        for parte in servicio.split('.') {
            r.push(parte.len() as u8);
            r.extend(parte.as_bytes());
        }
        r.extend([0, 0, 12, 0, 1]);
        r.extend([0xc0, 12, 0, 12, 0, 1, 0, 0, 0, 10, 0, 6, 3, b'a', b'@', b'b', 0xc0, 12]);
        r.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 10, 0, 4, 192, 168, 1, 23]);
        r
    }

    #[test]
    fn entiende_las_respuestas_de_bonjour() {
        assert_eq!(leer_respuesta(&respuesta(SERVICIO)), Some(vec![Ipv4Addr::new(192, 168, 1, 23)]));
        assert_eq!(leer_respuesta(&respuesta("_airplay._tcp.local")), None, "otros aparatos no interesan");
        assert_eq!(leer_respuesta(&pregunta()), None, "nuestra propia pregunta tampoco");
    }

    #[test]
    fn no_se_rompe_con_respuestas_malas() {
        let buena = respuesta(SERVICIO);
        for n in 0..buena.len() {
            leer_respuesta(&buena[..n]);
            let mut mala = buena.clone();
            mala[n] = 0xff;
            leer_respuesta(&mala);
        }
        // Un nombre que se señala a sí mismo.
        assert_eq!(nombre(&[0xc0, 0], 0), None);
    }
}
