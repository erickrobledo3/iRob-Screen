//! Punto de encuentro entre el dispositivo y la ventana. Vive aunque el cable se desconecte.

use std::{sync::Mutex, time::Instant};

use axum::extract::ws::Utf8Bytes;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, mpsc};

use crate::portapapeles::Archivo;

/// Primer byte de cada mensaje binario.
pub const CLAVE: u8 = 0;
pub const CAMBIO: u8 = 1;
pub const SONIDO: u8 = 2;

#[derive(Clone)]
pub enum Mensaje {
    Datos(axum::body::Bytes),
    Texto(Utf8Bytes),
}

/// Lo que la persona hace en la ventana.
#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Entrada {
    /// Posición del dedo, de 0 a 65535 en cada eje. `fin` lo levanta. `ms` es cuándo fue, según el reloj de la ventana.
    Tocar {
        x: u16,
        y: u16,
        fin: bool,
        #[serde(default)]
        ms: Option<f64>,
    },
    /// Todas las teclas que siguen pulsadas, con su código USB.
    Teclas { pulsadas: Vec<u8> },
    Boton { nombre: Boton },
    Girar { hacia: Giro },
    Pegar { texto: String },
    Copiar,
    /// Archivos que se han soltado sobre la ventana.
    #[serde(skip)]
    Archivos(Archivos),
    /// La ventana necesita una imagen completa para seguir.
    Imagen,
    /// Cómo de fluido se ve, para el registro.
    Ritmo(RitmoVentana),
}

/// Tiempos en milisegundos: el habitual, el que no pasa el 95 % y, en los huecos, el peor.
#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct RitmoVentana {
    imagenes: f32,
    hueco: [f32; 3],
    descodificar: [f32; 2],
    dibujar: [f32; 2],
    saltadas: u32,
    colchon: f32,
    modo: String,
}

impl std::fmt::Display for RitmoVentana {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ([h, h95, peor], [de, de95], [di, di95]) = (self.hueco, self.descodificar, self.dibujar);
        write!(
            f,
            "{:.0} imágenes/s · cada {h:.0} ms, 95 % en {h95:.0}, peor {peor:.0} · descodificar {de:.1} ({de95:.1}) · \
             dibujar {di:.1} ({di95:.1}) con {:.10} · saltadas {} · colchón {:.0} ms",
            self.imagenes, self.modo, self.saltadas, self.colchon
        )
    }
}

/// Nombre y contenido.
#[derive(Clone, PartialEq, Default)]
pub struct Archivos(pub Vec<(String, axum::body::Bytes)>);

impl std::fmt::Debug for Archivos {
    // El contenido no pinta nada en el registro.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} archivos", self.0.len())
    }
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Boton {
    Inicio,
    Apps,
    Bloquear,
    SubirVolumen,
    BajarVolumen,
    Siri,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Giro {
    Izquierda,
    Derecha,
}

#[derive(Default)]
struct Actual {
    video: Option<Utf8Bytes>,
    pantalla: Option<Utf8Bytes>,
    entradas: Option<mpsc::Sender<Entrada>>,
}

pub struct Emisor {
    inicio: Instant,
    salida: broadcast::Sender<Mensaje>,
    actual: Mutex<Actual>,
    pub falta_imagen: Notify,
    /// Lo último que se copió en el dispositivo, para arrastrarlo a Windows.
    pub copiados: Mutex<Vec<Archivo>>,
}

impl Emisor {
    pub fn new() -> Self {
        Self {
            inicio: Instant::now(),
            salida: broadcast::channel(256).0,
            actual: Mutex::default(),
            falta_imagen: Notify::new(),
            copiados: Mutex::default(),
        }
    }

    fn actual(&self) -> std::sync::MutexGuard<'_, Actual> {
        self.actual.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lo que necesita saber una ventana recién abierta, y todo lo que venga después.
    pub fn escuchar(&self) -> (Vec<Mensaje>, broadcast::Receiver<Mensaje>) {
        let a = self.actual();
        let previos = [&a.pantalla, &a.video].into_iter().flatten().cloned().map(Mensaje::Texto).collect();
        (previos, self.salida.subscribe())
    }

    pub fn datos(&self, tipo: u8, contenido: &[u8]) {
        if self.salida.receiver_count() > 0 {
            let mut b = Vec::with_capacity(contenido.len() + 1);
            b.push(tipo);
            b.extend_from_slice(contenido);
            let _ = self.salida.send(Mensaje::Datos(b.into()));
        }
    }

    /// Una imagen lleva delante cuándo la capturó el iPhone y cuándo llegó aquí, en décimas de milisegundo, para enseñarla
    /// a su ritmo.
    pub fn imagen(&self, clave: bool, marca: u32, llegada: Instant, contenido: &[u8]) {
        let mut b = Vec::with_capacity(contenido.len() + 8);
        b.extend_from_slice(&marca.to_be_bytes());
        b.extend_from_slice(&(((llegada - self.inicio).as_micros() / 100) as u32).to_be_bytes());
        b.extend_from_slice(contenido);
        self.datos(if clave { CLAVE } else { CAMBIO }, &b);
    }

    pub fn texto(&self, v: Value) {
        let _ = self.salida.send(Mensaje::Texto(v.to_string().into()));
    }

    pub fn video(&self, codec: &str, hvcc: &[u8]) {
        let ficha: String = hvcc.iter().map(|b| format!("{b:02x}")).collect();
        let t: Utf8Bytes = json!({"t": "video", "codec": codec, "ficha": ficha}).to_string().into();
        let mut a = self.actual();
        a.video = Some(t.clone());
        let _ = self.salida.send(Mensaje::Texto(t));
    }

    pub fn pantalla(&self, ancho: f64, alto: f64, giro: i32) {
        let t: Utf8Bytes = json!({"t": "pantalla", "ancho": ancho, "alto": alto, "giro": giro}).to_string().into();
        let mut a = self.actual();
        if a.pantalla.as_ref() != Some(&t) {
            a.pantalla = Some(t.clone());
            let _ = self.salida.send(Mensaje::Texto(t));
        }
    }

    pub fn conectar(&self, entradas: mpsc::Sender<Entrada>) {
        self.actual().entradas = Some(entradas);
    }

    pub fn desconectar(&self) {
        *self.actual() = Actual::default();
        self.guardar_copiados(vec![]);
    }

    pub fn guardar_copiados(&self, archivos: Vec<Archivo>) {
        *self.copiados.lock().unwrap_or_else(|e| e.into_inner()) = archivos;
    }

    pub async fn entrada(&self, e: Entrada) {
        if e == Entrada::Imagen {
            self.falta_imagen.notify_one();
            return;
        }
        let destino = self.actual().entradas.clone();
        if let Some(d) = destino {
            let _ = d.send(e).await;
        }
    }
}
