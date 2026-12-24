//! La ventana sin marco: se recorta la del navegador para que solo se vea la pantalla, con su sombra.
//!
//! La página dice qué partes se ven (el dispositivo y, al acercar el ratón, los botones) y aquí se le da esa forma a la
//! ventana. El recorte de Windows deja los bordes a escalones, así que debajo va otra ventana, que los clics
//! atraviesan, con el borde suave y la sombra.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::varias;

/// Lo que pide la página. Las medidas van en píxeles de la página; `escala` los convierte en píxeles de pantalla.
#[derive(Deserialize, Debug, Clone)]
#[cfg_attr(not(windows), allow(dead_code))]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Orden {
    /// Partes visibles, cada una con x, y, ancho, alto y radio de las esquinas. `dentro` es el tamaño de la página.
    Forma { piezas: Vec<[f64; 5]>, dentro: [f64; 2], escala: f64 },
    /// Tamaño que necesita la página. `dentro` es el que tiene ahora.
    Tam { ancho: f64, alto: f64, dentro: [f64; 2], escala: f64 },
    /// Arrastrar la ventana mientras siga pulsado el botón del ratón.
    Mover,
    Minimizar,
    Cerrar,
    /// Recordar el tamaño elegido.
    Lado { lado: f64 },
}

/// Lo que se recuerda de una vez para otra.
#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
struct Ajustes {
    lado: Option<f64>,
    /// Cuántos modos de pintar del navegador se han descartado porque Windows no recortaba su ventana.
    nivel: usize,
    /// Versión de la app que descartó esos modos: una nueva vuelve a probarlos.
    version: String,
}

/// Desde Windows 11, si el navegador compone con DirectComposition, el recorte de su ventana no se ve. Al quitárselo
/// vuelve a pintar en una ventana corriente. El segundo modo cambia además su motor de dibujo.
const MODOS: [&[&str]; 2] =
    [&["--disable-direct-composition"], &["--disable-direct-composition", "--disable-skia-graphite"]];

/// Opciones con las que abrir el navegador para que se pueda recortar.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn opciones() -> &'static [&'static str] {
    MODOS.get(ajustes().nivel).copied().unwrap_or_default()
}

const ARCHIVO: (&str, &str) = ("ventana", ".json");

fn leer(ruta: PathBuf) -> Ajustes {
    std::fs::read(ruta).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn ajustes() -> Ajustes {
    let mut a = leer(varias::propio(ARCHIVO.0, ARCHIVO.1));
    if a.version != env!("CARGO_PKG_VERSION") {
        // Lo que ya averiguó la primera ventana vale para las demás.
        let primera = leer(varias::archivo_de(1, ARCHIVO.0, ARCHIVO.1));
        a.nivel = if primera.version == env!("CARGO_PKG_VERSION") { primera.nivel } else { 0 };
        a.version = env!("CARGO_PKG_VERSION").into();
    }
    a
}

fn guardar(a: Ajustes) {
    let _ = std::fs::write(varias::propio(ARCHIVO.0, ARCHIVO.1), serde_json::to_vec(&a).unwrap_or_default());
}

#[derive(Serialize)]
pub struct Situacion {
    /// Este sistema sabe quitar el marco.
    disponible: bool,
    /// Ahora mismo está quitado.
    activa: bool,
    lado: Option<f64>,
}

pub fn situacion() -> Situacion {
    let a = ajustes();
    let disponible = nativa::disponible();
    Situacion { disponible, activa: disponible, lado: a.lado }
}

pub fn pedir(orden: Orden) -> Situacion {
    if let Orden::Lado { lado } = orden {
        guardar(Ajustes { lado: Some(lado.clamp(300.0, 4000.0)), ..ajustes() });
    }
    nativa::mandar(orden);
    situacion()
}

#[cfg(windows)]
pub use nativa::{cuidar, traer_al_frente};
pub use nativa::hay_que_reabrir;

#[cfg(not(windows))]
mod nativa {
    pub fn disponible() -> bool {
        false
    }
    pub fn mandar(_: super::Orden) {}
    pub fn hay_que_reabrir() -> bool {
        false
    }
}

#[cfg(windows)]
mod nativa {
    use std::{
        ptr::{null, null_mut},
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
            mpsc::{Receiver, Sender, TryRecvError, channel},
        },
        time::{Duration, Instant},
    };

    use tracing::{info, warn};
    use windows_sys::{
        Win32::{
            Foundation::{HWND, LPARAM, POINT, RECT, SIZE},
            Graphics::{
                Dwm::{
                    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
                    DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
                },
                Gdi::*,
            },
            System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
            UI::{
                Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
                HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
                Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
                WindowsAndMessaging::*,
            },
        },
        core::{BOOL, w},
    };

    use super::Orden;
    use crate::{barra::ventanas_de, varias};

    static BUZON: Mutex<Option<(Sender<Orden>, u32)>> = Mutex::new(None);
    static FALLO: AtomicBool = AtomicBool::new(false);
    static REABRIR: AtomicBool = AtomicBool::new(false);

    /// Color de la página fuera de las piezas (`body` en marco.css). Si se ve en la pantalla, el recorte no funciona.
    const HUECO: [i32; 3] = [0x0d, 0x0a, 0x10];

    pub fn disponible() -> bool {
        !FALLO.load(Ordering::Relaxed) && BUZON.lock().is_ok_and(|b| b.is_some())
    }

    /// El navegador se ha cerrado para abrirlo otra vez con el siguiente modo.
    pub fn hay_que_reabrir() -> bool {
        REABRIR.swap(false, Ordering::Relaxed)
    }

    pub fn mandar(orden: Orden) {
        if let Ok(b) = BUZON.lock()
            && let Some((salida, hilo)) = b.as_ref()
        {
            let _ = salida.send(orden);
            // SAFETY: solo despierta al hilo; si ya no existe, no pasa nada.
            unsafe { PostThreadMessageW(*hilo, WM_NULL, 0, 0) };
        }
    }

    /// Lleva la ventana de ese navegador mientras exista.
    pub fn cuidar(proceso: u32) {
        if super::ajustes().nivel >= super::MODOS.len() {
            FALLO.store(true, Ordering::Relaxed);
            return;
        }
        let (salida, ordenes) = channel();
        let (listo, espera) = channel();
        std::thread::spawn(move || {
            // SAFETY: funciones sin requisitos; el hilo es propio y tiene su cola de mensajes.
            unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let mut m: MSG = std::mem::zeroed();
                PeekMessageW(&mut m, null_mut(), 0, 0, PM_NOREMOVE);
                let _ = listo.send(GetCurrentThreadId());
            }
            llevar(proceso, &ordenes);
        });
        if let (Ok(hilo), Ok(mut b)) = (espera.recv(), BUZON.lock()) {
            *b = Some((salida, hilo));
        }
    }

    /// Enseña la ventana que ya estaba abierta. Devuelve `false` si no hay ninguna.
    pub fn traer_al_frente(proceso: u32) -> bool {
        let Some(v) = ventanas_de(proceso).first().copied() else { return false };
        // SAFETY: si la ventana se acaba de cerrar, las funciones fallan sin más.
        unsafe {
            if IsIconic(v) != 0 {
                ShowWindow(v, SW_RESTORE);
            }
            SetForegroundWindow(v);
        }
        true
    }

    /// Un rectángulo con las esquinas redondeadas, en píxeles de pantalla.
    #[derive(Clone, Copy, PartialEq, Debug)]
    pub(super) struct Pieza {
        pub x: f64,
        pub y: f64,
        pub ancho: f64,
        pub alto: f64,
        pub radio: f64,
    }

    impl Pieza {
        /// Distancia del punto al borde: negativa por dentro.
        fn distancia(&self, x: f64, y: f64) -> f64 {
            let (mx, my) = (self.ancho / 2.0, self.alto / 2.0);
            let r = self.radio.min(mx).min(my);
            let dx = (x - self.x - mx).abs() - mx + r;
            let dy = (y - self.y - my).abs() - my + r;
            dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
        }
    }

    const CAMBIO_DE_MARCO: u32 = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;

    struct Ventana {
        v: HWND,
        fondo: HWND,
        /// Lo que se ve, respecto a la esquina de la página.
        piezas: Vec<Pieza>,
        dentro: (f64, f64),
        escala: f64,
        /// Lo último que se recortó y dónde caía la página dentro de la ventana.
        recorte: Option<(Vec<Pieza>, (i32, i32))>,
        /// Esquina de la ventana de la sombra respecto a la página, y su tamaño.
        sombra: (i32, i32, i32, i32),
        colocada: bool,
        /// Es una ventana de más y la persona aún no la ha movido ni agrandado: se pone sola al lado de las otras.
        junto_a_otras: bool,
        /// Lo que ocupa el navegador alrededor de la página: izquierda, arriba, derecha y abajo.
        bordes: Option<[i32; 4]>,
        /// Lo que se le ha quitado a su estilo para que Windows no le dibuje borde.
        estilo: u32,
        aparecio: Instant,
        oculta: bool,
        /// Próxima vez que se mira en la pantalla si el recorte se nota, y resultados seguidos.
        mirar: Instant,
        bien: u32,
        mal: u32,
    }

    extern "system" fn despertar(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {}

    fn llevar(proceso: u32, ordenes: &Receiver<Orden>) {
        let fondo = crear_fondo();
        let mut avisos = vec![];
        // SAFETY: `despertar` vive siempre; el aviso llega a la cola de este hilo y es lo que lo despierta.
        unsafe {
            for (de, a) in [
                (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
                (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
                (EVENT_OBJECT_SHOW, EVENT_OBJECT_REORDER),
                (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            ] {
                let quien = if de == EVENT_SYSTEM_FOREGROUND { 0 } else { proceso };
                avisos.push(SetWinEventHook(de, a, null_mut(), Some(despertar), quien, 0, WINEVENT_OUTOFCONTEXT));
            }
        }
        let mut actual: Option<Ventana> = None;
        // Lo último que ha dicho la página: puede hablar antes de que su ventana esté a la vista o mientras está minimizada.
        let (mut tam, mut forma) = (None, None);
        let mut tam_pendiente = false;
        loop {
            // Una ventana minimizada o a medio cambiar puede no salir en la lista: solo cuenta que ya no exista.
            // SAFETY: basta con que sea un identificador, aunque ya no valga.
            if actual.as_ref().is_none_or(|a| unsafe { IsWindow(a.v) } == 0) {
                ocultar(fondo);
                actual = ventanas_de(proceso).first().map(|v| Ventana::nueva(*v, fondo));
                if let Some(a) = &mut actual {
                    // Hasta que la página diga su forma no se enseña nada: así no se ve pasar la ventana normal.
                    a.oculta = recortar(a.v, &[], (0, 0));
                    a.quitar_borde();
                    if varias::puesto() > 1 {
                        poner_delante(a.v);
                    }
                    [tam.clone(), forma.clone()].into_iter().flatten().for_each(|o| a.atender(o));
                }
            }
            loop {
                let orden = match ordenes.try_recv() {
                    Ok(o) => o,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        // Se ha abierto otro navegador, y de ese se encarga otro hilo.
                        // SAFETY: avisos y ventana creados por este hilo.
                        unsafe {
                            avisos.iter().for_each(|a| _ = UnhookWinEvent(*a));
                            DestroyWindow(fondo);
                        }
                        return;
                    }
                };
                // SAFETY: consulta de una ventana que puede haberse cerrado ya.
                let minimizada = actual.as_ref().is_some_and(|a| unsafe { IsIconic(a.v) } != 0);
                match &orden {
                    Orden::Tam { .. } => {
                        tam = Some(orden.clone());
                        // Moverla ahora estropearía el sitio al que tiene que volver.
                        if minimizada {
                            tam_pendiente = true;
                            continue;
                        }
                    }
                    // Minimizada, la página no sabe lo que mide. Al volver lo dirá otra vez.
                    Orden::Forma { .. } if minimizada => continue,
                    Orden::Forma { .. } => forma = Some(orden.clone()),
                    _ => {}
                }
                if let Some(a) = &mut actual {
                    a.atender(orden);
                }
            }
            if let Some(a) = &mut actual {
                // SAFETY: como arriba.
                if tam_pendiente && unsafe { IsIconic(a.v) } == 0 {
                    tam_pendiente = false;
                    tam.clone().into_iter().for_each(|o| a.atender(o));
                }
                a.repasar();
            }
            let pausa = if actual.is_none() { 20 } else { 250 };
            // SAFETY: cola de mensajes de este hilo.
            unsafe {
                MsgWaitForMultipleObjectsEx(0, null(), pausa, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                atender_cola();
            }
        }
    }

    unsafe fn atender_cola() {
        // SAFETY: `m` es nuestro y PeekMessage lo rellena antes de usarlo.
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&m);
            }
        }
    }

    impl Ventana {
        fn nueva(v: HWND, fondo: HWND) -> Self {
            Self {
                v,
                fondo,
                piezas: vec![],
                dentro: (0.0, 0.0),
                escala: 1.0,
                recorte: None,
                sombra: (0, 0, 0, 0),
                colocada: false,
                junto_a_otras: varias::puesto() > 1,
                bordes: None,
                estilo: 0,
                aparecio: Instant::now(),
                oculta: false,
                mirar: Instant::now(),
                bien: 0,
                mal: 0,
            }
        }

        fn atender(&mut self, orden: Orden) {
            match orden {
                Orden::Forma { piezas, dentro, escala } => {
                    self.escala = escala.clamp(0.25, 8.0);
                    let e = self.escala;
                    self.dentro = (dentro[0] * e, dentro[1] * e);
                    self.apuntar_bordes(self.dentro.0, self.dentro.1, e);
                    let nuevas: Vec<Pieza> = piezas
                        .iter()
                        .filter(|p| p.iter().all(|n| n.is_finite() && n.abs() < 1e5) && p[2] > 0.0 && p[3] > 0.0)
                        .map(|p| Pieza { x: p[0] * e, y: p[1] * e, ancho: p[2] * e, alto: p[3] * e, radio: p[4] * e })
                        .collect();
                    if self.piezas != nuevas {
                        self.piezas = nuevas;
                        self.dibujar();
                    }
                }
                Orden::Tam { ancho, alto, dentro, escala } => {
                    // SAFETY: consulta y cambio de una ventana que puede haberse cerrado ya.
                    unsafe {
                        if IsZoomed(self.v) != 0 {
                            ShowWindow(self.v, SW_RESTORE);
                        }
                    }
                    self.apuntar_bordes(dentro[0] * escala, dentro[1] * escala, escala);
                    self.redimensionar(ancho * escala, alto * escala);
                }
                Orden::Mover => self.mover(),
                // SAFETY: mensajes corrientes a una ventana que puede haberse cerrado ya.
                Orden::Minimizar => unsafe {
                    PostMessageW(self.v, WM_SYSCOMMAND, SC_MINIMIZE as usize, 0);
                },
                Orden::Cerrar => unsafe {
                    PostMessageW(self.v, WM_CLOSE, 0, 0);
                },
                Orden::Lado { .. } => self.junto_a_otras = false,
            }
        }

        /// A las ventanas con barra de título Windows 11 les pinta una línea arriba que el recorte no tapa. Sin ese
        /// estilo no la pinta. El navegador puede reponerlo, así que se mira a menudo.
        fn quitar_borde(&mut self) {
            // SAFETY: consulta y cambio de estilo de una ventana; si ya no existe, fallan sin más.
            unsafe {
                let estilo = GetWindowLongPtrW(self.v, GWL_STYLE) as u32;
                let sobra = estilo & (WS_CAPTION | WS_THICKFRAME);
                if sobra != 0 {
                    self.estilo |= sobra;
                    SetWindowLongPtrW(self.v, GWL_STYLE, (estilo & !sobra) as isize);
                    SetWindowPos(self.v, null_mut(), 0, 0, 0, 0, CAMBIO_DE_MARCO);
                }
            }
        }

        fn reponer_borde(&mut self) {
            if self.estilo != 0 {
                // SAFETY: como en `quitar_borde`.
                unsafe {
                    let estilo = GetWindowLongPtrW(self.v, GWL_STYLE) as u32 | self.estilo;
                    SetWindowLongPtrW(self.v, GWL_STYLE, estilo as isize);
                    SetWindowPos(self.v, null_mut(), 0, 0, 0, 0, CAMBIO_DE_MARCO);
                }
                self.estilo = 0;
                self.bordes = None;
            }
        }

        /// Devuelve la ventana a su forma normal.
        fn destapar(&mut self) {
            // SAFETY: sin región, la ventana se ve entera.
            unsafe { SetWindowRgn(self.v, null_mut(), 1) };
            contorno(self.v, true);
            self.reponer_borde();
            self.recorte = None;
            self.oculta = false;
            ocultar(self.fondo);
        }

        /// Lo que ocupa el navegador alrededor de la página, a partir de lo que ella dice que mide. Si ese tamaño no
        /// cuadra con la ventana es que aún se está recolocando, y sigue valiendo lo que se sabía.
        fn apuntar_bordes(&mut self, ancho: f64, alto: f64, escala: f64) {
            // SAFETY: los rectángulos son nuestros.
            unsafe {
                let (mut r, mut c, mut o): (RECT, RECT, POINT) = (std::mem::zeroed(), std::mem::zeroed(), std::mem::zeroed());
                if GetWindowRect(self.v, &mut r) == 0 || GetClientRect(self.v, &mut c) == 0 || IsIconic(self.v) != 0 {
                    return;
                }
                ClientToScreen(self.v, &mut o);
                // La barra del navegador va arriba, dentro de su ventana; la página ocupa el resto.
                let barra = f64::from(c.bottom) - alto;
                if (f64::from(c.right) - ancho).abs() <= 3.0 && (-3.0..=120.0 * escala).contains(&barra) {
                    let bordes = [
                        o.x - r.left,
                        o.y + barra.max(0.0).round() as i32 - r.top,
                        r.right - o.x - c.right,
                        r.bottom - o.y - c.bottom,
                    ];
                    if self.bordes != Some(bordes) {
                        info!("El navegador ocupa {bordes:?} alrededor de la página");
                        self.bordes = Some(bordes);
                    }
                }
            }
        }

        /// Dónde cae la página dentro de la pantalla.
        fn pagina(&self) -> RECT {
            if let Some([izq, arr, der, aba]) = self.bordes {
                // SAFETY: el rectángulo es nuestro.
                let mut r: RECT = unsafe { std::mem::zeroed() };
                if unsafe { GetWindowRect(self.v, &mut r) } != 0 {
                    return RECT { left: r.left + izq, top: r.top + arr, right: r.right - der, bottom: r.bottom - aba };
                }
            }
            // SAFETY: los rectángulos son nuestros; EnumChildWindows termina antes de que `b` deje de existir.
            unsafe {
                let mut b = (RECT { left: 0, top: 0, right: 0, bottom: 0 }, 0i64);
                EnumChildWindows(self.v, Some(buscar_pagina), &raw mut b as LPARAM);
                let r = b.0;
                let cuadra = |n: i32, d: f64| (f64::from(n) - d).abs() <= 3.0;
                let sin_datos = self.dentro.0 == 0.0;
                if b.1 > 0 && (sin_datos || cuadra(r.right - r.left, self.dentro.0) && cuadra(r.bottom - r.top, self.dentro.1)) {
                    return r;
                }
                // El navegador pinta su barra arriba y la página ocupa el resto.
                let (mut c, mut o) = (r, POINT { x: 0, y: 0 });
                GetClientRect(self.v, &mut c);
                ClientToScreen(self.v, &mut o);
                let alto = if sin_datos { c.bottom } else { (self.dentro.1.round() as i32).min(c.bottom) };
                RECT { left: o.x, top: o.y + c.bottom - alto, right: o.x + c.right, bottom: o.y + c.bottom }
            }
        }

        /// Se llama a cada aviso de Windows: mantiene el recorte y lleva la sombra detrás de la ventana.
        fn repasar(&mut self) {
            if self.piezas.is_empty() {
                if self.oculta && self.aparecio.elapsed() > Duration::from_secs(8) {
                    warn!("La página no ha dicho su forma; se enseña la ventana normal");
                    self.destapar();
                }
                return;
            }
            // SAFETY: consultas y cambios de posición de ventanas; si alguna ya no existe, fallan sin más.
            unsafe {
                if IsIconic(self.v) != 0 || IsWindowVisible(self.v) == 0 {
                    ocultar(self.fondo);
                    return;
                }
                self.quitar_borde();
                if MonitorFromWindow(self.v, MONITOR_DEFAULTTONULL).is_null() {
                    let p = self.pagina();
                    warn!("La ventana ha quedado fuera de la pantalla: {}, {}", p.left, p.top);
                    self.colocada = false;
                    self.redimensionar(f64::from(p.right - p.left), f64::from(p.bottom - p.top));
                }
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(self.v, &mut r);
                let p = self.pagina();
                let lugar = (p.left - r.left, p.top - r.top);
                let mut caja: RECT = std::mem::zeroed();
                let sin_recorte = GetWindowRgnBox(self.v, &mut caja) == RGN_ERROR;
                if self.recorte.as_ref().is_none_or(|(q, l)| *q != self.piezas || *l != lugar) || sin_recorte {
                    if !recortar(self.v, &self.piezas, lugar) {
                        warn!("No se puede quitar el marco de esta ventana");
                        FALLO.store(true, Ordering::Relaxed);
                        self.piezas.clear();
                        self.destapar();
                        return;
                    }
                    if self.recorte.is_none() {
                        info!("Ventana sin marco: la página está en {lugar:?}, a escala {}", self.escala);
                    }
                    contorno(self.v, false);
                    self.mirar = Instant::now() + Duration::from_millis(700);
                    self.recorte = Some((self.piezas.clone(), lugar));
                    self.oculta = false;
                }
                self.acompanar(p.left, p.top);
                if self.bien < 4 && Instant::now() >= self.mirar && GetForegroundWindow() == self.v {
                    self.comprobar(p);
                }
            }
        }

        /// Mira en la propia pantalla si los huecos se ven. Hay sistemas que aceptan el recorte y no lo aplican.
        fn comprobar(&mut self, p: RECT) {
            self.mirar = Instant::now() + Duration::from_millis(600);
            let puntos = huecos(&self.piezas, f64::from(p.right - p.left), f64::from(p.bottom - p.top));
            // SAFETY: solo se leen puntos de la pantalla.
            let colores: Vec<u32> = unsafe {
                let pantalla = GetDC(null_mut());
                let c = puntos.iter().map(|(x, y)| GetPixel(pantalla, p.left + x, p.top + y)).filter(|c| *c != CLR_INVALID);
                let c = c.collect();
                ReleaseDC(null_mut(), pantalla);
                c
            };
            match se_ve_el_hueco(&colores) {
                None => {}
                Some(false) => {
                    (self.bien, self.mal) = (self.bien + 1, 0);
                    if self.bien == 1 {
                        info!("El recorte se nota en la pantalla");
                    }
                }
                Some(true) => {
                    (self.bien, self.mal) = (0, self.mal + 1);
                    if self.mal >= 3 {
                        self.siguiente_modo();
                    }
                }
            }
        }

        fn siguiente_modo(&mut self) {
            let mut a = super::ajustes();
            a.nivel += 1;
            warn!("Windows no aplica el recorte en el modo {} del navegador", a.nivel);
            if a.nivel < super::MODOS.len() {
                REABRIR.store(true, Ordering::Relaxed);
                self.atender(Orden::Cerrar);
                // Mientras se cierra no hay que volver a mirar.
                self.mirar = Instant::now() + Duration::from_secs(3600);
            } else {
                FALLO.store(true, Ordering::Relaxed);
                self.piezas.clear();
                self.destapar();
            }
            super::guardar(a);
        }

        /// Pone la sombra en su sitio, justo debajo de la ventana.
        fn acompanar(&self, x: i32, y: i32) {
            let (dx, dy, ancho, alto) = self.sombra;
            // SAFETY: como en `repasar`.
            unsafe {
                let mut f: RECT = std::mem::zeroed();
                GetWindowRect(self.fondo, &mut f);
                let bien = f.left == x + dx && f.top == y + dy && f.right - f.left == ancho && f.bottom - f.top == alto;
                if !bien || GetWindow(self.v, GW_HWNDNEXT) != self.fondo || IsWindowVisible(self.fondo) == 0 {
                    SetWindowPos(self.fondo, self.v, x + dx, y + dy, ancho, alto, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                }
            }
        }

        fn redimensionar(&mut self, ancho: f64, alto: f64) {
            if !(100.0..20_000.0).contains(&ancho) || !(100.0..20_000.0).contains(&alto) {
                return;
            }
            // SAFETY: como en `repasar`.
            unsafe {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(self.v, &mut r);
                let p = self.pagina();
                let t = trabajo(self.v);
                let (ancho, alto) = ((ancho.round() as i32).min(t.right - t.left), (alto.round() as i32).min(t.bottom - t.top));
                // La primera vez, en el centro de la pantalla. Después crece desde su propio centro.
                let c = if self.colocada { p } else { t };
                self.colocada = true;
                let x = ((c.left + c.right - ancho) / 2).clamp(t.left, t.right - ancho);
                let y = altura(t, alto, (c.top + c.bottom - alto) / 2);
                let x = if self.junto_a_otras { al_lado(t, ancho, x, &visibles()) } else { x };
                // Lo que ocupa el marco alrededor de la página puede quedar fuera de la pantalla: no se ve.
                let (izq, arr) = (p.left - r.left, p.top - r.top);
                let (der, aba) = (r.right - p.right, r.bottom - p.bottom);
                SetWindowPos(
                    self.v,
                    null_mut(),
                    x - izq,
                    y - arr,
                    ancho + izq + der,
                    alto + arr + aba,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }

        fn mover(&mut self) {
            self.junto_a_otras = false;
            // Al activarse, la ventana puede haber recuperado su hilo de color.
            contorno(self.v, false);
            // SAFETY: como en `repasar`. El bucle termina al soltar el botón del ratón.
            unsafe {
                let boton = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
                let (mut r, mut inicio): (RECT, POINT) = (std::mem::zeroed(), std::mem::zeroed());
                GetWindowRect(self.v, &mut r);
                GetCursorPos(&mut inicio);
                let p = self.pagina();
                let mut antes = (0, 0);
                while GetAsyncKeyState(i32::from(boton)) < 0 && IsWindow(self.v) != 0 {
                    let mut c = inicio;
                    GetCursorPos(&mut c);
                    let d = (c.x - inicio.x, c.y - inicio.y);
                    if d != antes {
                        antes = d;
                        SetWindowPos(self.v, null_mut(), r.left + d.0, r.top + d.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                        self.acompanar(p.left + d.0, p.top + d.1);
                    }
                    atender_cola();
                    std::thread::sleep(Duration::from_millis(4));
                }
                // Que arriba y abajo quede sitio para los botones, y que a los lados siga a mano.
                let (p, t) = (self.pagina(), trabajo(self.v));
                let (ancho, alto) = (p.right - p.left, p.bottom - p.top);
                let y = altura(t, alto, p.top);
                let x = p.left.min(t.right - ancho / 3).max(t.left - ancho * 2 / 3);
                if (x, y) != (p.left, p.top) {
                    GetWindowRect(self.v, &mut r);
                    let (x, y) = (r.left + x - p.left, r.top + y - p.top);
                    SetWindowPos(self.v, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                }
            }
        }

        /// Prepara la imagen de la sombra y del borde suave para las piezas actuales.
        fn dibujar(&mut self) {
            if self.piezas.is_empty() {
                return;
            }
            let margen = (44.0 * self.escala).ceil();
            let borde = |f: fn(f64, f64) -> f64, v: fn(&Pieza) -> f64| self.piezas.iter().map(v).reduce(f).unwrap_or(0.0);
            let x0 = (borde(f64::min, |p| p.x) - margen).floor();
            let y0 = (borde(f64::min, |p| p.y) - margen).floor();
            let ancho = (borde(f64::max, |p| p.x + p.ancho) + margen - x0).ceil();
            let alto = (borde(f64::max, |p| p.y + p.alto) + margen - y0).ceil();
            let locales: Vec<_> = self.piezas.iter().map(|p| Pieza { x: p.x - x0, y: p.y - y0, ..*p }).collect();
            self.sombra = (x0 as i32, y0 as i32, ancho as i32, alto as i32);
            pintar_fondo(self.fondo, ancho as i32, alto as i32, &pintura(ancho as usize, alto as usize, &locales, self.escala));
        }
    }

    /// Lo que se ve en la pantalla de las demás ventanas de la app: de izquierda a derecha.
    fn visibles() -> Vec<(i32, i32)> {
        let ventanas = varias::otras().into_iter().filter_map(|o| o.proceso).flat_map(ventanas_de);
        // SAFETY: consultas de ventanas de otro proceso; si ya no existen, fallan sin más.
        let partes = ventanas.filter_map(|v| unsafe {
            let (mut r, mut caja): (RECT, RECT) = (std::mem::zeroed(), std::mem::zeroed());
            if IsIconic(v) != 0 || GetWindowRect(v, &mut r) == 0 {
                return None;
            }
            match GetWindowRgnBox(v, &mut caja) {
                RGN_ERROR => Some((r.left, r.right)),
                NULLREGION => None,
                _ => Some((r.left + caja.left, r.left + caja.right)),
            }
        });
        partes.collect()
    }

    /// Sitio de arriba abajo sin salirse. Si ocupa toda la altura sube un píxel, el que se recorta por arriba: así el
    /// ratón, llevado al tope de la pantalla, sigue encima de la ventana.
    fn altura(t: RECT, alto: i32, y: i32) -> i32 {
        if alto >= t.bottom - t.top { t.top - 1 } else { y.clamp(t.top, t.bottom - alto) }
    }

    /// Dónde poner una ventana de ese ancho para que tape lo menos posible a las otras. Si no estorba, donde estaba.
    fn al_lado(t: RECT, ancho: i32, x: i32, otras: &[(i32, i32)]) -> i32 {
        const AIRE: i32 = 12;
        let tapa = |x: i32| otras.iter().map(|(izq, der)| ((x + ancho).min(*der) - x.max(*izq)).max(0)).sum::<i32>();
        let lados = otras.iter().flat_map(|(izq, der)| [der + AIRE, izq - AIRE - ancho]);
        let sitios = std::iter::once(x).chain(lados).chain([t.right - ancho, t.left]).map(|x| x.clamp(t.left, t.right - ancho));
        sitios.min_by_key(|x| tapa(*x)).unwrap_or(x)
    }

    /// Una ventana de más la abre otro programa, y Windows puede dejarla detrás de todo.
    fn poner_delante(v: HWND) {
        // SAFETY: como en `traer_al_frente`.
        unsafe {
            if SetForegroundWindow(v) == 0 || GetForegroundWindow() != v {
                for sitio in [HWND_TOPMOST, HWND_NOTOPMOST] {
                    SetWindowPos(v, sitio, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
        }
    }

    unsafe extern "system" fn buscar_pagina(v: HWND, dato: LPARAM) -> BOOL {
        // SAFETY: `dato` es la pareja de `pagina`, viva y sin compartir mientras dura EnumChildWindows.
        unsafe {
            let mut clase = [0u16; 40];
            let largo = GetClassNameW(v, clase.as_mut_ptr(), clase.len() as i32).max(0) as usize;
            if String::from_utf16_lossy(&clase[..largo]) == "Chrome_RenderWidgetHostHWND" && IsWindowVisible(v) != 0 {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(v, &mut r);
                let area = i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
                let b = &mut *(dato as *mut (RECT, i64));
                if area > b.1 {
                    *b = (r, area);
                }
            }
        }
        1
    }

    /// Puntos de la página que no caen en ninguna pieza ni cerca de su borde.
    fn huecos(piezas: &[Pieza], ancho: f64, alto: f64) -> Vec<(i32, i32)> {
        let paso = |n: u32, largo: f64| f64::from(n).mul_add((largo - 8.0) / 24.0, 4.0);
        let red = (0..=24).flat_map(|i| (0..=24).map(move |j| (paso(i, ancho), paso(j, alto))));
        red.filter(|(x, y)| piezas.iter().all(|p| p.distancia(*x, *y) > 4.0)).map(|(x, y)| (x as i32, y as i32)).collect()
    }

    /// `None` si hay muy pocos puntos para saberlo.
    fn se_ve_el_hueco(colores: &[u32]) -> Option<bool> {
        let igual = |c: &&u32| (0..3).all(|i| ((**c >> (8 * i)) as i32 & 0xff).abs_diff(HUECO[i as usize]) <= 1);
        (colores.len() >= 8).then(|| colores.iter().filter(igual).count() * 10 >= colores.len() * 8)
    }

    /// Windows 11 dibuja un hilo de color y redondea las ventanas por su cuenta: aquí sobra. La barra de título va en
    /// negro porque, al mover la ventana, su borde de arriba puede asomar un instante.
    fn contorno(v: HWND, normal: bool) {
        let (esquinas, borde, titulo) = if normal { (0, 0xffff_ffff, 0xffff_ffff) } else { (1, 0xffff_fffe, 0) };
        let valores: [(i32, u32); 4] = [
            (DWMWA_USE_IMMERSIVE_DARK_MODE, 1),
            (DWMWA_WINDOW_CORNER_PREFERENCE, esquinas),
            (DWMWA_BORDER_COLOR, borde),
            (DWMWA_CAPTION_COLOR, titulo),
        ];
        for (cual, valor) in valores {
            // SAFETY: `valor` mide 4 bytes y vive durante la llamada; Windows 10 no los conoce y los rechaza.
            unsafe { DwmSetWindowAttribute(v, cual as u32, (&raw const valor).cast(), 4) };
        }
    }

    fn trabajo(v: HWND) -> RECT {
        // SAFETY: con DEFAULTTONEAREST siempre hay un monitor.
        unsafe {
            let mut m: MONITORINFO = std::mem::zeroed();
            m.cbSize = size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(MonitorFromWindow(v, MONITOR_DEFAULTTONEAREST), &mut m);
            m.rcWork
        }
    }

    /// Deja visibles solo esas piezas. Sin ninguna, la ventana no se ve.
    fn recortar(v: HWND, piezas: &[Pieza], lugar: (i32, i32)) -> bool {
        // SAFETY: las regiones son nuestras; la total pasa a ser de Windows si SetWindowRgn va bien.
        unsafe {
            let total = CreateRectRgn(0, 0, 0, 0);
            for p in piezas {
                // Un píxel menos por lado: el borde a escalones queda sobre el negro de la ventana de debajo.
                let (x, y) = (p.x + f64::from(lugar.0), p.y + f64::from(lugar.1));
                let (x0, y0) = ((x + 1.0).round() as i32, (y + 1.0).round() as i32);
                let (x1, y1) = ((x + p.ancho - 1.0).round() as i32, (y + p.alto - 1.0).round() as i32);
                let d = ((p.radio - 1.0).max(0.0) * 2.0).round() as i32;
                let r = CreateRoundRectRgn(x0, y0, x1 + 1, y1 + 1, d, d);
                CombineRgn(total, total, r, RGN_OR);
                DeleteObject(r);
            }
            let bien = SetWindowRgn(v, total, 1) != 0;
            if !bien {
                DeleteObject(total);
            }
            bien
        }
    }

    unsafe extern "system" fn proceso_fondo(v: HWND, m: u32, w: usize, l: isize) -> isize {
        // SAFETY: se pasa tal cual a Windows.
        unsafe { DefWindowProcW(v, m, w, l) }
    }

    /// La ventana de la sombra: ni sale en la barra de tareas ni recibe clics.
    fn crear_fondo() -> HWND {
        // SAFETY: la clase y los textos son estáticos.
        unsafe {
            let modulo = GetModuleHandleW(null());
            let mut c: WNDCLASSW = std::mem::zeroed();
            c.lpfnWndProc = Some(proceso_fondo);
            c.hInstance = modulo;
            c.lpszClassName = w!("iRobScreenSombra");
            RegisterClassW(&c);
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                c.lpszClassName,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                modulo,
                null(),
            )
        }
    }

    fn ocultar(fondo: HWND) {
        // SAFETY: ventana propia.
        unsafe { ShowWindow(fondo, SW_HIDE) };
    }

    /// Todo es negro; lo que cambia es la opacidad: el borde suave de cada pieza y la sombra del dispositivo.
    pub(super) fn pintura(ancho: usize, alto: usize, piezas: &[Pieza], escala: f64) -> Vec<u32> {
        let mut p = vec![0u32; ancho * alto];
        for (y, fila) in p.chunks_exact_mut(ancho).enumerate() {
            for (x, punto) in fila.iter_mut().enumerate() {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let mut opaco = 0.0f64;
                for (i, pieza) in piezas.iter().enumerate() {
                    opaco = opaco.max((0.5 - pieza.distancia(px, py)).clamp(0.0, 1.0));
                    if opaco >= 1.0 {
                        break;
                    }
                    // La del dispositivo es más ancha y cae hacia abajo; la de los botones, corta.
                    let (largo, caida, fuerza) = if i == 0 { (34.0, 9.0, 0.5) } else { (14.0, 3.0, 0.35) };
                    let d = (pieza.distancia(px, py - caida * escala) / (largo * escala)).max(0.0);
                    if d < 1.0 {
                        opaco = opaco.max(fuerza * (1.0 - d).powi(3));
                    }
                }
                *punto = ((opaco * 255.0).round() as u32) << 24;
            }
        }
        p
    }

    fn pintar_fondo(fondo: HWND, ancho: i32, alto: i32, puntos: &[u32]) {
        // SAFETY: el mapa de bits mide justo `ancho`×`alto` puntos de 32 bits, los mismos que se copian.
        unsafe {
            let mut b: BITMAPINFO = std::mem::zeroed();
            b.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: ancho,
                biHeight: -alto,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut datos = null_mut();
            let lienzo = CreateCompatibleDC(null_mut());
            let mapa = CreateDIBSection(null_mut(), &b, DIB_RGB_COLORS, &mut datos, null_mut(), 0);
            if !mapa.is_null() && !datos.is_null() && puntos.len() == ancho as usize * alto as usize {
                std::ptr::copy_nonoverlapping(puntos.as_ptr(), datos.cast::<u32>(), puntos.len());
                let previo = SelectObject(lienzo, mapa);
                let mezcla = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let (tam, cero) = (SIZE { cx: ancho, cy: alto }, POINT { x: 0, y: 0 });
                UpdateLayeredWindow(fondo, null_mut(), null(), &tam, lienzo, &cero, 0, &mezcla, ULW_ALPHA);
                SelectObject(lienzo, previo);
            }
            DeleteObject(mapa);
            DeleteDC(lienzo);
        }
    }

    #[cfg(test)]
    mod pruebas {
        use super::*;

        fn esperar(ms: u64) {
            let fin = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < fin {
                // SAFETY: cola de este hilo.
                unsafe { atender_cola() };
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// Hace de navegador, con su barra de 33 píxeles arriba y la página debajo, y comprueba el recorte y la sombra.
        #[test]
        fn quita_el_marco() {
            let _turno = crate::barra::pruebas::TURNO.lock();
            // SAFETY: ventanas propias de la prueba.
            unsafe {
                for clase in [w!("Chrome_WidgetWin_1"), w!("Chrome_RenderWidgetHostHWND")] {
                    let mut c: WNDCLASSW = std::mem::zeroed();
                    c.lpfnWndProc = Some(DefWindowProcW);
                    c.hbrBackground = CreateSolidBrush(0x00c08040);
                    c.lpszClassName = clase;
                    RegisterClassW(&c);
                }
                let crear = |clase, estilo, x, y, ancho, alto, padre| {
                    CreateWindowExW(0, clase, w!("x"), estilo | WS_VISIBLE, x, y, ancho, alto, padre, null_mut(), null_mut(), null())
                };
                let v = crear(w!("Chrome_WidgetWin_1"), WS_POPUP, 100, 50, 560, 700, null_mut());
                let hija = crear(w!("Chrome_RenderWidgetHostHWND"), WS_CHILD, 0, 33, 560, 667, v);
                cuidar(std::process::id());
                esperar(400);
                // Lo que se dice sin ventana a la vista no se pierde.
                ShowWindow(v, SW_HIDE);
                esperar(400);
                mandar(Orden::Tam { ancho: 380.0, alto: 700.0, dentro: [560.0, 667.0], escala: 1.0 });
                esperar(300);
                ShowWindow(v, SW_SHOW);
                esperar(500);
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(v, &mut r);
                assert_eq!(r.right - r.left, 380, "el tamaño pedido antes de aparecer");
                let mut caja: RECT = std::mem::zeroed();
                assert_eq!(GetWindowRgnBox(v, &mut caja), NULLREGION, "no debe verse hasta saber la forma");

                mandar(Orden::Tam { ancho: 400.0, alto: 800.0, dentro: [380.0, 700.0], escala: 1.0 });
                esperar(300);
                GetWindowRect(v, &mut r);
                assert_eq!((r.right - r.left, r.bottom - r.top), (400, 833));
                // El navegador recoloca su página al cambiar de tamaño.
                MoveWindow(hija, 0, 33, 400, 800, 1);
                mandar(Orden::Forma {
                    piezas: vec![[20.0, 48.0, 360.0, 688.0, 50.0], [60.0, 740.0, 280.0, 54.0, 27.0]],
                    dentro: [400.0, 800.0],
                    escala: 1.0,
                });
                esperar(500);
                let forma = CreateRectRgn(0, 0, 0, 0);
                GetWindowRgn(v, forma);
                let se_ve = |x, y| PtInRegion(forma, x, y + 33) != 0;
                assert!(se_ve(200, 400) && se_ve(200, 765), "se ven el dispositivo y los botones");
                assert!(!se_ve(200, -20) && !se_ve(200, 20), "no se ven la barra del navegador ni el hueco de arriba");
                assert!(!se_ve(23, 51) && !se_ve(5, 400), "ni las esquinas ni los lados");
                let fondo = FindWindowW(w!("iRobScreenSombra"), null());
                let mut f: RECT = std::mem::zeroed();
                GetWindowRect(fondo, &mut f);
                GetWindowRect(v, &mut r);
                assert_eq!((f.left, f.top), (r.left + 20 - 44, r.top + 33 + 48 - 44), "la sombra rodea al dispositivo");
                assert!(IsWindowVisible(fondo) != 0);

                // La medida interna del navegador puede ir atrasada, y la de la página también si se pide dos veces seguidas.
                MoveWindow(hija, 0, 33, 400, 300, 1);
                for (ancho, alto) in [(700.0, 500.0), (900.0, 650.0), (400.0, 800.0)] {
                    mandar(Orden::Tam { ancho, alto, dentro: [400.0, 800.0], escala: 1.0 });
                    esperar(200);
                    GetWindowRect(v, &mut r);
                    assert_eq!((f64::from(r.right - r.left), f64::from(r.bottom - r.top)), (ancho, alto + 33.0));
                }
                ShowWindow(v, SW_MAXIMIZE);
                esperar(200);
                mandar(Orden::Tam { ancho: 400.0, alto: 800.0, dentro: [1200.0, 967.0], escala: 1.0 });
                esperar(400);
                GetWindowRect(v, &mut r);
                assert_eq!((r.right - r.left, r.bottom - r.top, IsZoomed(v)), (400, 833, 0), "sale de maximizada");
                GetWindowRect(fondo, &mut f);

                SetWindowPos(v, null_mut(), r.left + 30, r.top + 40, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
                esperar(400);
                let mut g: RECT = std::mem::zeroed();
                GetWindowRect(fondo, &mut g);
                assert_eq!((g.left - f.left, g.top - f.top), (30, 40), "la sombra sigue a la ventana");
                if std::env::var_os("MIRAR").is_some() {
                    esperar(4000);
                }

                // Minimizada, la página puede creer que mide casi nada. Al volver, todo debe estar como antes.
                let como = || {
                    let (mut r, mut caja): (RECT, RECT) = (std::mem::zeroed(), std::mem::zeroed());
                    GetWindowRect(v, &mut r);
                    let tipo = GetWindowRgnBox(v, &mut caja);
                    (tipo, [r.left, r.top, r.right, r.bottom], [caja.left, caja.top, caja.right, caja.bottom])
                };
                let antes = como();
                for (quitar, volver) in [(SW_MINIMIZE, SW_RESTORE), (SW_HIDE, SW_SHOW)] {
                    ShowWindow(v, quitar);
                    esperar(400);
                    mandar(Orden::Tam { ancho: 500.0, alto: 900.0, dentro: [160.0, 20.0], escala: 1.0 });
                    mandar(Orden::Forma { piezas: vec![[0.0, 0.0, 10.0, 10.0, 5.0]], dentro: [160.0, 20.0], escala: 1.0 });
                    esperar(300);
                    mandar(Orden::Tam { ancho: 400.0, alto: 800.0, dentro: [160.0, 20.0], escala: 1.0 });
                    mandar(Orden::Forma {
                        piezas: vec![[20.0, 48.0, 360.0, 688.0, 50.0], [60.0, 740.0, 280.0, 54.0, 27.0]],
                        dentro: [400.0, 800.0],
                        escala: 1.0,
                    });
                    esperar(100);
                    ShowWindow(v, volver);
                    esperar(500);
                    assert_eq!(como(), antes, "vuelve igual");
                    ShowWindow(v, quitar);
                    esperar(400);
                    ShowWindow(v, volver);
                    esperar(500);
                    assert_eq!(como(), antes, "vuelve igual aunque la página no diga nada");
                    assert!(IsWindowVisible(fondo) != 0);
                }
                // Si algo la saca de la pantalla, vuelve al centro.
                SetWindowPos(v, null_mut(), -9000, -9000, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
                esperar(400);
                let (t, (_, r, _)) = (trabajo(v), como());
                assert_eq!((r[0], r[2] - r[0], r[3] - r[1]), ((t.left + t.right - 400) / 2, 400, 833), "vuelve a la pantalla");

                DestroyWindow(v);
                esperar(400);
                assert_eq!(IsWindowVisible(fondo), 0, "la sombra se va con la ventana");
            }
        }

        #[test]
        fn se_pone_al_lado_de_las_otras() {
            let t = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
            assert_eq!(al_lado(t, 400, 760, &[]), 760, "sola, donde estaba");
            assert_eq!(al_lado(t, 400, 760, &[(100, 500)]), 760, "sin estorbar, donde estaba");
            assert_eq!(al_lado(t, 400, 760, &[(760, 1160)]), 1172, "a la derecha");
            assert_eq!(al_lado(t, 400, 760, &[(1100, 1900)]), 688, "si no cabe, a la izquierda");
            assert_eq!(al_lado(t, 400, 760, &[(560, 960), (972, 1372)]), 148, "la tercera también");
            assert_eq!(al_lado(t, 800, 560, &[(300, 1700)]), 0, "si no hay sitio, donde menos tapa");
            assert_eq!([altura(t, 800, -50), altura(t, 800, 100), altura(t, 800, 900)], [0, 100, 232]);
            assert_eq!(altura(t, 1032, 0), -1, "a toda la altura, sin hueco arriba");
        }

        #[test]
        fn quita_y_repone_el_borde() {
            let _turno = crate::barra::pruebas::TURNO.lock();
            // SAFETY: ventana propia de la prueba.
            unsafe {
                let mut c: WNDCLASSW = std::mem::zeroed();
                c.lpfnWndProc = Some(DefWindowProcW);
                c.lpszClassName = w!("ConBarra");
                RegisterClassW(&c);
                let nada = null_mut();
                let v = CreateWindowExW(0, w!("ConBarra"), w!("x"), WS_OVERLAPPEDWINDOW, 50, 50, 500, 500, nada, nada, nada, null());
                let estilo = || GetWindowLongPtrW(v, GWL_STYLE) as u32;
                let antes = estilo();
                let mut a = Ventana::nueva(v, nada);
                a.quitar_borde();
                assert_eq!(estilo() & (WS_CAPTION | WS_THICKFRAME), 0);
                assert_ne!(estilo() & WS_MINIMIZEBOX, 0, "se puede seguir minimizando");
                a.quitar_borde();
                a.reponer_borde();
                assert_eq!(estilo(), antes);
                DestroyWindow(v);
            }
        }

        #[test]
        fn sabe_si_el_recorte_se_nota() {
            let p = [Pieza { x: 10.0, y: 48.0, ancho: 380.0, alto: 780.0, radio: 50.0 }];
            let h = huecos(&p, 400.0, 893.0);
            assert!(h.len() > 40 && h.iter().all(|(x, y)| *y < 48 || *y > 828 || *x < 30 || *x > 370));
            let hueco = 0x0010_0a0d;
            assert_eq!(se_ve_el_hueco(&vec![hueco; h.len()]), Some(true));
            assert_eq!(se_ve_el_hueco(&vec![0x000c_0c0c; h.len()]), Some(false), "el fondo de la consola de Windows");
            assert_eq!(se_ve_el_hueco(&[hueco; 3]), None);
        }

        #[test]
        fn la_sombra_es_suave() {
            let p = [Pieza { x: 40.0, y: 40.0, ancho: 100.0, alto: 200.0, radio: 30.0 }];
            let m = pintura(180, 300, &p, 1.0);
            let opaco = |x: usize, y: usize| m[y * 180 + x] >> 24;
            assert_eq!(opaco(90, 140), 255);
            assert_eq!(opaco(0, 0), 0);
            assert!(opaco(90, 245) > opaco(90, 255) && opaco(90, 255) > opaco(90, 265));
            assert!((0..180).any(|x| (130..250).contains(&opaco(x, 45))), "el borde redondo no va a escalones");
        }
    }
}
