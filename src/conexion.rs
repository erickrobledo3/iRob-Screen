//! Ofrece los dispositivos disponibles y lleva el elegido desde «recién enchufado» hasta «pantalla en marcha».
//!
//! Cada vuelta repite las comprobaciones desde el principio, así que da igual que se desenchufe, se
//! reinicie o se quede a medias: la siguiente vuelta retoma donde toque.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::Serialize;
use tokio::sync::watch;
use tracing::info;

use crate::{
    agente::{self, Agente},
    cable::{self, Datos, Hallado},
    directo,
    emisor::Emisor,
    error::{Fallo, Resultado},
    fotos::Galeria,
    tunel::Tunel,
    varias::{self, Reserva},
    wifi::Latido,
};

const PAUSA: Duration = Duration::from_secs(3);
/// Reiniciar el vídeo muy seguido puede dejar atascado el servicio del iPhone.
const PAUSA_TRAS_CORTE: Duration = Duration::from_secs(15);

#[derive(Serialize, Clone, Debug)]
pub struct Aparato {
    pub nombre: String,
    pub version: String,
    pub via: &'static str,
    pub id: String,
    pub tipo: &'static str,
    /// Se está viendo en otra ventana de la app.
    pub ocupado: bool,
}

impl Aparato {
    fn de((cable, datos): &Hallado) -> Self {
        Self {
            nombre: datos.nombre.clone(),
            version: datos.version.clone(),
            via: if cable.es_wifi() { "Wi-Fi" } else { "USB" },
            id: cable.udid().to_owned(),
            tipo: if datos.modelo.starts_with("iPad") { "iPad" } else { "iPhone" },
            ocupado: false,
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Estado {
    pub paso: &'static str,
    pub detalle: String,
    pub dispositivo: Option<Aparato>,
    pub url: Option<&'static str>,
    pub disponibles: Vec<Aparato>,
}

pub struct Conexion {
    estado: Mutex<Estado>,
    /// Dispositivo que se quiere ver. Sin ninguno, solo se enseña la lista.
    elegido: watch::Sender<Option<String>>,
    /// Se tiene hasta que se termina de desconectar, para que otra ventana no lo tome a medias.
    reserva: Mutex<Option<Reserva>>,
    pub emisor: Emisor,
    pub agente: Mutex<Option<Arc<Agente>>>,
    galeria: Mutex<Option<Arc<Galeria>>>,
}

impl Conexion {
    pub fn new() -> Self {
        let estado = Estado { paso: "explorando", detalle: String::new(), dispositivo: None, url: None, disponibles: vec![] };
        Self { elegido: watch::Sender::new(None), reserva: Mutex::new(None), estado: Mutex::new(estado), emisor: Emisor::new(), agente: Mutex::new(None), galeria: Mutex::new(None) }
    }

    pub fn estado(&self) -> Estado {
        self.estado.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn poner(&self, paso: &'static str, detalle: &str, url: Option<&'static str>) {
        let mut e = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if e.paso != paso || e.detalle != detalle {
            info!("{paso} {detalle}");
        }
        (e.paso, e.detalle, e.url) = (paso, detalle.to_owned(), url);
    }

    fn poner_aparato(&self, a: Option<Aparato>) {
        self.estado.lock().unwrap_or_else(|e| e.into_inner()).dispositivo = a;
    }

    fn guardar_agente(&self, a: Option<Arc<Agente>>) {
        *self.agente.lock().unwrap_or_else(|e| e.into_inner()) = a;
    }

    fn guardar_galeria(&self, g: Option<Arc<Galeria>>) {
        *self.galeria.lock().unwrap_or_else(|e| e.into_inner()) = g;
    }

    pub fn galeria(&self) -> Result<Arc<Galeria>, String> {
        let g = self.galeria.lock().unwrap_or_else(|e| e.into_inner()).clone();
        g.ok_or_else(|| "El dispositivo no está conectado.".into())
    }

    /// Empieza a mostrar uno de los dispositivos de la lista.
    pub fn elegir(&self, id: &str) -> Result<(), String> {
        let Some(a) = self.estado().disponibles.into_iter().find(|a| a.id == id) else {
            return Err("Ese dispositivo ya no está disponible.".into());
        };
        let mut reserva = self.reserva.lock().unwrap_or_else(|e| e.into_inner());
        if reserva.as_ref().is_none_or(|r| r.udid != id) {
            *reserva = Some(varias::reservar(id).ok_or("Ese dispositivo ya está abierto en otra ventana.")?);
        }
        info!("Elegido un {} por {}", a.tipo, a.via);
        self.poner_aparato(Some(a));
        self.poner("preparando", "", None);
        self.elegido.send_replace(Some(id.to_owned()));
        Ok(())
    }

    /// Deja de mostrar el dispositivo y vuelve a la lista.
    pub fn parar(&self) {
        if self.elegido.send_replace(None).is_some() {
            info!("Transmisión parada");
            self.poner_aparato(None);
            self.poner("explorando", "", None);
        }
    }

    fn soltar_reserva(&self) {
        let mut reserva = self.reserva.lock().unwrap_or_else(|e| e.into_inner());
        if self.elegido.borrow().is_none() {
            *reserva = None;
        }
    }

    pub async fn mantener(&self, mut cerrar: watch::Receiver<bool>) {
        let mut cambio = self.elegido.subscribe();
        while !*cerrar.borrow() {
            let elegido = cambio.borrow_and_update().clone();
            let Some(udid) = elegido else {
                self.soltar_reserva();
                tokio::select! {
                    _ = self.ofrecer() => {}
                    _ = cambio.changed() => {}
                    _ = cerrar.wait_for(|c| *c) => {}
                }
                continue;
            };
            let inicio = Instant::now();
            // Al parar o cerrar se avisa a `conectar`, que durante el vídeo tiene que despedirse del iPhone.
            let (terminar, mut fin) = watch::channel(false);
            let fallo = tokio::select! {
                f = self.conectar(&udid, &mut fin) => f.err(),
                _ = async {
                    tokio::select! {
                        _ = cerrar.wait_for(|c| *c) => {}
                        _ = cambio.changed() => {}
                    }
                    terminar.send_replace(true);
                    tokio::time::sleep(Duration::from_secs(3)).await;
                } => None,
            };
            self.guardar_agente(None);
            self.guardar_galeria(None);
            if *terminar.borrow() {
                continue;
            }
            let se_veia = self.estado().paso == "listo";
            match fallo {
                Some(Fallo::Espera(paso, detalle)) => self.poner_de(&udid, paso, &detalle, None),
                Some(Fallo::Error(detalle)) => self.poner_de(&udid, "error", &detalle, None),
                None => {}
            }
            let pausa = if se_veia && inicio.elapsed() < Duration::from_secs(60) && self.estado().paso == "error" {
                PAUSA_TRAS_CORTE
            } else {
                PAUSA
            };
            tokio::select! {
                _ = tokio::time::sleep(pausa) => {}
                _ = cerrar.wait_for(|c| *c) => {}
                _ = cambio.changed() => {}
            }
        }
    }

    /// Mantiene al día la lista de dispositivos mientras no se elige ninguno.
    async fn ofrecer(&self) {
        let mut en_red: Vec<Hallado> = vec![];
        loop {
            let (por_cable, fallo) = cable::por_usb(None).await;
            // Mientras se vuelve a mirar en la red siguen valiendo los de antes.
            en_red.retain(|h| !por_cable.iter().any(|c| c.0.udid() == h.0.udid()));
            self.listar(&por_cable, &en_red);
            let mut nuevos: Vec<Hallado> = vec![];
            cable::por_wifi(
                |u| !por_cable.iter().any(|h| h.0.udid() == u),
                |h| {
                    en_red.retain(|v| v.0.udid() != h.0.udid());
                    en_red.push(h.clone());
                    nuevos.push(h);
                    self.listar(&por_cable, &en_red);
                },
            )
            .await;
            en_red = nuevos;
            self.listar(&por_cable, &en_red);
            if por_cable.is_empty() && en_red.is_empty() {
                match fallo {
                    Some(Fallo::Espera(paso, detalle)) => self.poner_sin_elegir(paso, &detalle),
                    Some(Fallo::Error(detalle)) => self.poner_sin_elegir("buscando", &detalle),
                    None => self.poner_sin_elegir("buscando", ""),
                }
            }
            tokio::time::sleep(PAUSA).await;
        }
    }

    fn listar(&self, por_cable: &[Hallado], en_red: &[Hallado]) {
        let mut lista: Vec<Aparato> = por_cable.iter().chain(en_red).map(Aparato::de).collect();
        lista.iter_mut().for_each(|a| a.ocupado = varias::en_uso(&a.id));
        // Siempre en el mismo orden, para que no se muevan justo al ir a pulsar.
        lista.sort_by(|a, b| (&a.nombre, &a.id).cmp(&(&b.nombre, &b.id)));
        let hay = !lista.is_empty();
        self.estado.lock().unwrap_or_else(|e| e.into_inner()).disponibles = lista;
        if hay {
            self.poner_sin_elegir("elegir", "");
        }
    }

    fn poner_sin_elegir(&self, paso: &'static str, detalle: &str) {
        if self.elegido.borrow().is_none() {
            self.poner(paso, detalle, None);
        }
    }

    /// Cambia el estado solo si se sigue queriendo ver ese dispositivo.
    fn poner_de(&self, udid: &str, paso: &'static str, detalle: &str, url: Option<&'static str>) {
        if self.elegido.borrow().as_deref() == Some(udid) {
            self.poner(paso, detalle, url);
        }
    }

    async fn conectar(&self, udid: &str, fin: &mut watch::Receiver<bool>) -> Resultado<()> {
        let Some(hallado) = cable::buscar(udid).await? else {
            return Fallo::espera("perdido");
        };
        let aparato = Aparato::de(&hallado);
        let (mut cable, mut datos) = hallado;
        if self.elegido.borrow().as_deref() == Some(udid) {
            if self.estado().paso == "preparando" {
                info!("Encontrado {} con la versión {} por {}", datos.modelo, datos.version, aparato.via);
            }
            self.poner_aparato(Some(aparato));
        }
        if datos.numeros() < (17, 4) {
            return Fallo::espera("version_antigua");
        }

        let mut sesion = cable.confiar(|| self.poner_de(udid, "confiar", "", None)).await?;
        let activo = sesion.get_value(Some("DeveloperModeStatus"), Some("com.apple.security.mac.amfi")).await?;
        if activo.as_boolean() != Some(true) {
            if self.estado().paso != "modo_desarrollador" {
                cable.mostrar_modo_desarrollador().await?;
            }
            return Fallo::espera("modo_desarrollador");
        }
        if let Ok(chip) = sesion.get_value(Some("UniqueChipID"), None).await {
            datos.chip = chip.as_unsigned_integer().unwrap_or(0);
        }
        let _latido = if cable.es_wifi() {
            Some(Latido::iniciar(&cable).await?)
        } else {
            cable.permitir_wifi(&mut sesion).await;
            None
        };
        drop(sesion);

        // Al reintentar, las instrucciones que se están leyendo siguen a la vista.
        if !["error", "falta_agente"].contains(&self.estado().paso) {
            self.poner_de(udid, "preparando", "", None);
        }
        self.guardar_galeria(Some(Arc::new(Galeria::new(cable.clone()))));
        if datos.numeros() >= (27, 0) {
            let tunel = Tunel::con_pantalla(&cable).await?;
            let listo = || self.poner_de(udid, "listo", "", Some("/pantalla"));
            directo::mostrar(tunel, &cable, &self.emisor, fin, listo).await
        } else {
            self.con_agente(cable, datos, fin).await
        }
    }

    async fn con_agente(&self, cable: cable::Cable, datos: Datos, fin: &mut watch::Receiver<bool>) -> Resultado<()> {
        crate::tunel::montar_imagen(&cable, &datos).await?;
        let udid = cable.udid().to_owned();
        let (agente, prueba) = agente::iniciar(cable).await?;
        self.guardar_agente(Some(Arc::new(agente)));
        self.poner_de(&udid, "listo", "", Some("/agente"));
        tokio::select! {
            r = prueba.wait() => {
                let motivo = r.err().map(|e| e.to_string()).unwrap_or_default();
                Err(Fallo::Espera("perdido", format!("WebDriverAgent se cerró. {motivo}")))
            }
            _ = fin.wait_for(|c| *c) => Ok(()),
        }
    }
}
