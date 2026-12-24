//! La ventana de la app: un navegador tipo Chrome en modo aplicación, que ya trae el descodificador de vídeo.

use std::{path::PathBuf, process::Stdio};

/// Navegadores que saben abrir una página como ventana de aplicación, por orden de preferencia.
const NAVEGADORES: [(&str, &str); 5] = [
    ("chrome.exe", r"Google\Chrome\Application"),
    ("msedge.exe", r"Microsoft\Edge\Application"),
    ("brave.exe", r"BraveSoftware\Brave-Browser\Application"),
    ("vivaldi.exe", r"Vivaldi\Application"),
    ("chrome.exe", r"Chromium\Application"),
];

fn buscar_navegador() -> Option<PathBuf> {
    if let Some(n) = std::env::var_os("ESPEJO_NAVEGADOR") {
        return Some(n.into());
    }
    let bases = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].map(std::env::var_os);
    let habituales = NAVEGADORES
        .iter()
        .flat_map(|(exe, carpeta)| bases.iter().flatten().map(move |b| PathBuf::from(b).join(carpeta).join(exe)));
    // Si está en otra carpeta o en otro disco, su instalador lo dejó apuntado en Windows.
    let apuntados = NAVEGADORES.iter().filter_map(|(exe, _)| ruta_apuntada(exe));
    habituales.chain(apuntados).find(|p| p.is_file())
}

#[cfg(windows)]
fn ruta_apuntada(exe: &str) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let clave: Vec<u16> =
        format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe}").encode_utf16().chain([0]).collect();
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|raiz| {
        let mut texto = [0u16; 1024];
        let mut bytes = size_of_val(&texto) as u32;
        // SAFETY: la clave termina en cero y `bytes` dice cuánto cabe en `texto`.
        let r = unsafe {
            RegGetValueW(
                raiz,
                clave.as_ptr(),
                std::ptr::null(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                texto.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        let largo = texto.iter().position(|c| *c == 0)?;
        let ruta = std::ffi::OsString::from_wide(&texto[..largo]);
        (r == 0 && largo > 0).then(|| ruta.to_string_lossy().trim_matches('"').into())
    })
}

#[cfg(not(windows))]
fn ruta_apuntada(_exe: &str) -> Option<PathBuf> {
    None
}

/// Al desarrollar, opciones de más para el navegador.
fn opciones_de_prueba() -> Vec<String> {
    let texto = if cfg!(debug_assertions) { std::env::var("ESPEJO_OPCIONES").unwrap_or_default() } else { String::new() };
    texto.split_whitespace().map(Into::into).collect()
}

/// Abre la ventana y vuelve cuando la persona la cierra.
pub async fn abrir(url: &str, mut al_abrir: impl FnMut(u32)) -> Result<(), String> {
    abrir_una(url, &mut al_abrir).await?;
    while crate::marco::hay_que_reabrir() {
        tracing::info!("Se abre otra vez el navegador con otro modo de pintar");
        abrir_una(url, &mut al_abrir).await?;
    }
    Ok(())
}

async fn abrir_una(url: &str, al_abrir: &mut impl FnMut(u32)) -> Result<(), String> {
    let navegador = buscar_navegador().ok_or("Para mostrar la ventana hace falta Brave, Google Chrome, Microsoft Edge o Vivaldi.")?;
    // Con un perfil propio, el proceso dura exactamente lo que dura la ventana.
    let mut perfil = std::ffi::OsString::from("--user-data-dir=");
    perfil.push(crate::varias::propio("navegador", ""));
    let mut hijo = tokio::process::Command::new(&navegador)
        .arg(format!("--app={url}"))
        .arg(perfil)
        .args(["--no-first-run", "--no-default-browser-check", "--disable-background-mode", "--window-size=560,980", "--force-dark-mode"])
        .args(crate::marco::opciones())
        .args(opciones_de_prueba())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("No se pudo abrir {}: {e}", navegador.display()))?;
    if let Some(proceso) = hijo.id() {
        #[cfg(windows)]
        {
            crate::marco::cuidar(proceso);
            crate::barra::cuidar(proceso);
        }
        al_abrir(proceso);
    }
    hijo.wait().await.map(drop).map_err(|e| e.to_string())
}

/// Muestra un aviso aunque no haya ventana.
pub fn avisar(texto: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_SETFOREGROUND, MessageBoxW};
        let ancho = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (texto, titulo) = (ancho(texto), ancho("iRob Screen"));
        // SAFETY: las dos cadenas terminan en cero y siguen vivas durante la llamada.
        unsafe { MessageBoxW(std::ptr::null_mut(), texto.as_ptr(), titulo.as_ptr(), MB_ICONINFORMATION | MB_SETFOREGROUND) };
    }
    #[cfg(not(windows))]
    eprintln!("{texto}");
}

/// Marca de que la app está abierta. La consulta también el instalador antes de actualizar.
/// Devuelve `false` si ya había otra; la marca desaparece al terminar el proceso.
pub fn soy_la_primera() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::{
            Win32::{
                Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
                System::Threading::CreateMutexW,
            },
            w,
        };
        // SAFETY: el nombre es una cadena estática terminada en cero.
        unsafe {
            CreateMutexW(std::ptr::null(), 0, w!("EspejoIphoneAbierto"));
            GetLastError() != ERROR_ALREADY_EXISTS
        }
    }
    #[cfg(not(windows))]
    true
}
