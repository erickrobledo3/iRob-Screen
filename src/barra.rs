//! Que la ventana salga en la barra de tareas como iRob Screen y no como el navegador que la dibuja.
//!
//! El navegador le pone una miniatura estirada y su propia identidad. Aquí se cambian el icono, por uno del tamaño
//! exacto, y la identidad, para que al anclarla quede anclada esta app.

use std::{collections::HashMap, ffi::c_void, ptr::null_mut, time::Duration};

use tracing::info;
use windows_sys::{
    Win32::{
        Foundation::{E_NOTIMPL, HWND, LPARAM, PROPERTYKEY},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree},
            LibraryLoader::GetModuleHandleW,
        },
        UI::{
            HiDpi::GetDpiForWindow,
            Shell::PropertiesSystem::SHGetPropertyStoreForWindow,
            WindowsAndMessaging::{
                EnumWindows, GW_OWNER, GetClassNameW, GetWindow, GetWindowThreadProcessId, HICON, ICON_BIG,
                ICON_SMALL, IMAGE_ICON, IsWindowVisible, LoadImageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW,
                WM_GETICON, WM_SETICON,
            },
        },
    },
    core::{BOOL, GUID, HRESULT},
};

/// La misma que llevan los accesos directos que crea el instalador: así Windows los junta en un solo botón.
const IDENTIDAD: &str = "iRobScreen";
/// Número del icono dentro del programa; lo pone build.rs.
const ICONO: usize = 1;

/// Cuida las ventanas de ese proceso mientras exista. El navegador repone su icono cada vez que carga una página.
pub fn cuidar(proceso: u32) {
    std::thread::spawn(move || {
        // SAFETY: se llama una vez, al empezar un hilo propio.
        unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        let mut iconos = HashMap::new();
        // Cada cambio de identidad rehace el botón: si algo la deshace una y otra vez, mejor dejarlo que verlo parpadear.
        let mut intentos = 5;
        loop {
            let ventanas = ventanas_de(proceso);
            for v in &ventanas {
                poner_iconos(*v, &mut iconos);
                if intentos > 0 {
                    match identificar(*v) {
                        Ok(true) => {
                            info!("Ventana identificada en la barra de tareas");
                            intentos -= 1;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            info!("La ventana se queda con la identidad del navegador: {e:#x}");
                            intentos = 0;
                        }
                    }
                }
            }
            // Rápido hasta que aparece, para que casi no se vea el icono del navegador.
            std::thread::sleep(Duration::from_millis(if ventanas.is_empty() { 30 } else { 400 }));
        }
    });
}

struct Busqueda {
    proceso: u32,
    ventanas: Vec<HWND>,
}

pub fn ventanas_de(proceso: u32) -> Vec<HWND> {
    unsafe extern "system" fn mirar(v: HWND, dato: LPARAM) -> BOOL {
        // SAFETY: `dato` es la `Busqueda` de más abajo, viva y sin compartir mientras dura EnumWindows.
        unsafe {
            let b = &mut *(dato as *mut Busqueda);
            let mut suyo = 0;
            GetWindowThreadProcessId(v, &mut suyo);
            if suyo == b.proceso && IsWindowVisible(v) != 0 && GetWindow(v, GW_OWNER).is_null() {
                let mut clase = [0u16; 32];
                let largo = GetClassNameW(v, clase.as_mut_ptr(), clase.len() as i32).max(0) as usize;
                if String::from_utf16_lossy(&clase[..largo]).starts_with("Chrome_WidgetWin") {
                    b.ventanas.push(v);
                }
            }
        }
        1
    }
    let mut b = Busqueda { proceso, ventanas: vec![] };
    // SAFETY: EnumWindows termina antes de que `b` deje de existir.
    unsafe { EnumWindows(Some(mirar), &raw mut b as LPARAM) };
    b.ventanas
}

fn poner_iconos(ventana: HWND, iconos: &mut HashMap<i32, isize>) {
    // SAFETY: los iconos salen de este mismo programa y viven hasta que termina.
    unsafe {
        let ppp = GetDpiForWindow(ventana).max(96) as i32;
        // La barra de tareas usa 24 px a escala 100 %. Con 32, el tamaño habitual, tendría que encogerlo.
        for (cual, base) in [(ICON_BIG, 24), (ICON_SMALL, 16)] {
            let lado = (base * ppp + 48) / 96;
            let icono = *iconos.entry(lado).or_insert_with(|| {
                LoadImageW(GetModuleHandleW(std::ptr::null()), ICONO as *const u16, IMAGE_ICON, lado, lado, 0) as isize
            });
            let mut puesto = 0;
            let r = SendMessageTimeoutW(ventana, WM_GETICON, cual as usize, 0, SMTO_ABORTIFHUNG, 300, &mut puesto);
            if r != 0 && icono != 0 && puesto as HICON != icono as HICON {
                SendMessageTimeoutW(ventana, WM_SETICON, cual as usize, icono, SMTO_ABORTIFHUNG, 300, null_mut());
            }
        }
    }
}

/// Las funciones de IPropertyStore, en su orden.
#[repr(C)]
struct Funciones {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_count: usize,
    get_at: usize,
    get_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut Texto) -> HRESULT,
    set_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *const Texto) -> HRESULT,
    commit: unsafe extern "system" fn(*mut c_void) -> HRESULT,
}

/// PROPVARIANT con un texto.
#[repr(C)]
struct Texto {
    tipo: u16,
    reservado: [u16; 3],
    texto: *const u16,
    resto: usize,
}
const VT_LPWSTR: u16 = 31;
const IID_IPROPERTYSTORE: GUID = GUID::from_u128(0x886d8eeb_8cf2_4446_8d02_cdba1dbdcf99);
const APP_USER_MODEL: GUID = GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3);

/// Devuelve si ha tenido que cambiar algo.
fn identificar(ventana: HWND) -> Result<bool, HRESULT> {
    let programa = std::env::current_exe().unwrap_or_default().to_string_lossy().into_owned();
    // Qué se abre al pulsar el botón anclado, con qué icono y con qué nombre. La identidad va la última porque es la
    // que hace que Windows lea las demás.
    let propiedades =
        [(2, format!("\"{programa}\"")), (3, format!("{programa},0")), (4, "iRob Screen".into()), (5, IDENTIDAD.into())];
    // SAFETY: el almacén se usa solo si Windows lo entrega y se libera una vez; los textos terminan en cero y viven
    // hasta después de cada llamada, que los copia.
    unsafe {
        let mut almacen: *mut c_void = null_mut();
        let r = SHGetPropertyStoreForWindow(ventana, &IID_IPROPERTYSTORE, &mut almacen);
        if r < 0 || almacen.is_null() {
            return Err(r);
        }
        let f = &**(almacen as *const *const Funciones);
        if es_la_nuestra(almacen, f) {
            (f.release)(almacen);
            return Ok(false);
        }
        let mut fallo = 0;
        for (pid, texto) in propiedades {
            let texto: Vec<u16> = texto.encode_utf16().chain([0]).collect();
            let valor = Texto { tipo: VT_LPWSTR, reservado: [0; 3], texto: texto.as_ptr(), resto: 0 };
            let r = (f.set_value)(almacen, &PROPERTYKEY { fmtid: APP_USER_MODEL, pid }, &valor);
            fallo = if r < 0 { r } else { fallo };
        }
        (f.commit)(almacen);
        if fallo == 0 && !es_la_nuestra(almacen, f) {
            fallo = E_NOTIMPL;
        }
        (f.release)(almacen);
        if fallo < 0 { Err(fallo) } else { Ok(true) }
    }
}

unsafe fn es_la_nuestra(almacen: *mut c_void, f: &Funciones) -> bool {
    let mut actual = Texto { tipo: 0, reservado: [0; 3], texto: std::ptr::null(), resto: 0 };
    // SAFETY: quien llama garantiza el almacén. El texto, si lo hay, termina en cero y pasa a ser nuestro: la
    // comparación se detiene en la primera diferencia, así que nunca lee más allá.
    unsafe {
        let r = (f.get_value)(almacen, &PROPERTYKEY { fmtid: APP_USER_MODEL, pid: 5 }, &mut actual);
        if r < 0 || actual.tipo != VT_LPWSTR || actual.texto.is_null() {
            return false;
        }
        let igual = IDENTIDAD.encode_utf16().chain([0]).enumerate().all(|(i, c)| *actual.texto.add(i) == c);
        CoTaskMemFree(actual.texto.cast());
        igual
    }
}

#[cfg(test)]
pub mod pruebas {
    use super::*;
    use windows_sys::{
        Win32::{
            Graphics::Gdi::{BITMAP, GetObjectW},
            UI::WindowsAndMessaging::*,
        },
        w,
    };

    /// Las pruebas con ventanas van de una en una: comparten proceso y se confundirían.
    pub static TURNO: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Hace de navegador: pone su icono al abrir la ventana y otra vez a mitad, como al cargar otra página.
    #[test]
    fn repone_el_icono() {
        let _turno = TURNO.lock();
        let ancho = |i: isize| unsafe {
            let (mut datos, mut mapa): (ICONINFO, BITMAP) = (std::mem::zeroed(), std::mem::zeroed());
            GetIconInfo(i as HICON, &mut datos);
            GetObjectW(datos.hbmColor, size_of::<BITMAP>() as i32, (&raw mut mapa).cast());
            mapa.bmWidth
        };
        unsafe {
            let mut clase: WNDCLASSW = std::mem::zeroed();
            clase.lpfnWndProc = Some(DefWindowProcW);
            clase.lpszClassName = w!("Chrome_WidgetWin_1");
            RegisterClassW(&clase);
            let v = CreateWindowExW(
                0, clase.lpszClassName, w!("x"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 200, 200, null_mut(),
                null_mut(), null_mut(), std::ptr::null(),
            );
            let ajeno = LoadIconW(null_mut(), IDI_WARNING) as isize;
            cuidar(std::process::id());
            for vuelta in 0..2 {
                for cual in [ICON_BIG, ICON_SMALL] {
                    SendMessageW(v, WM_SETICON, cual as usize, ajeno);
                }
                let fin = std::time::Instant::now() + Duration::from_millis(1200);
                let mut m: MSG = std::mem::zeroed();
                while std::time::Instant::now() < fin {
                    while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        DispatchMessageW(&m);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let [grande, chico] = [ICON_BIG, ICON_SMALL].map(|c| SendMessageW(v, WM_GETICON, c as usize, 0));
                assert!(grande != ajeno && chico != ajeno, "vuelta {vuelta}: sigue el icono del navegador");
                assert_eq!((ancho(grande), ancho(chico)), (24, 16), "vuelta {vuelta}");
            }
            DestroyWindow(v);
        }
    }
}
