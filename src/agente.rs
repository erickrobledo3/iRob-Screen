//! Control por WebDriverAgent, para iOS 17.4 a 26.

use std::{
    io::{Cursor, Read, Write},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::body::Bytes;
use idevice::{
    IdeviceService,
    dvt::xctest::{TestConfig, WdaBridgedRunHandle, XCUITestService},
    installation_proxy::InstallationProxyClient,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, mpsc};
use tracing::info;

use crate::{
    cable::Cable,
    descarga::descargar,
    error::{Fallo, Resultado, con_limite},
    registro::carpeta_datos,
};

/// Compilación oficial para dispositivos reales, publicada por el proyecto Appium.
const ORIGEN: &str =
    "https://github.com/appium/WebDriverAgent/releases/download/v16.15.3/WebDriverAgentRunner-Runner.zip";
const HUELLA: &str = "2176793538d902f6b1e61291e9997f68d306541f222ea715d256a7c6ce9d4fc5";
const EJECUTABLE: &str = "WebDriverAgentRunner-Runner";
const MAX_PUNTOS: usize = 25;

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Punto {
    pub x: f64,
    pub y: f64,
    /// Milisegundos.
    pub t: f64,
}

#[derive(Default)]
struct Sesion {
    id: Option<String>,
    medidas: Option<(f64, f64, Instant)>,
}

pub struct Agente {
    http: ureq::Agent,
    control: String,
    video: String,
    /// El iPhone solo atiende un gesto a la vez.
    sesion: Mutex<Sesion>,
}

fn cliente() -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .build()
        .into()
}

/// Arranca el agente instalado en el dispositivo y espera a que responda.
pub async fn iniciar(cable: Cable) -> Resultado<(Agente, WdaBridgedRunHandle)> {
    let mut instaladas = con_limite(20, "Lista de apps", InstallationProxyClient::connect(&cable)).await?;
    let apps = con_limite(60, "Lista de apps", instaladas.get_apps(Some("User"), None)).await?;
    // Al firmarlo cambia el identificador, pero no el nombre del ejecutable.
    let propio = |d: &plist::Value| d.as_dictionary().and_then(|d| d.get("CFBundleExecutable")?.as_string()) == Some(EJECUTABLE);
    let Some(id) = apps.iter().find(|(_, d)| propio(d)).map(|(id, _)| id.clone()) else {
        return Fallo::espera("falta_agente");
    };
    info!("Arrancando {id}");
    let config = TestConfig::from_installation_proxy(&mut instaladas, &id, None).await?;
    let servicio = XCUITestService::new(Arc::new(cable));
    let marcha = servicio.run_until_wda_ready_with_bridge(config, Duration::from_secs(90)).await?;
    let agente = Agente {
        http: cliente(),
        control: marcha.wda_url().trim_end_matches('/').to_owned(),
        video: marcha.mjpeg_url().to_owned(),
        sesion: Mutex::default(),
    };
    agente.abrir_sesion(&mut *agente.sesion.lock().await).await?;
    Ok((agente, marcha))
}

impl Agente {
    async fn pedir(&self, ruta: String, datos: Option<Value>, s: &mut Sesion) -> Result<Value, String> {
        let (http, url) = (self.http.clone(), format!("{}{ruta}", self.control));
        let tarea = tokio::task::spawn_blocking(move || {
            let limite = Some(Duration::from_secs(30));
            let r = match datos {
                Some(d) => http
                    .post(&url)
                    .config()
                    .timeout_global(limite)
                    .build()
                    .content_type("application/json")
                    .send(d.to_string()),
                None => http.get(&url).config().timeout_global(limite).build().call(),
            };
            let mut r = r.map_err(|e| format!("El agente no responde ({e})."))?;
            let estado = r.status();
            let texto = r.body_mut().read_to_string().map_err(|e| e.to_string())?;
            let v: Value = serde_json::from_str(&texto).map_err(|_| "El agente dio una respuesta que no entiendo.")?;
            Ok::<_, String>((estado, v["value"].clone()))
        });
        let (estado, valor) = tarea.await.map_err(|e| e.to_string())??;
        if estado.is_success() {
            return Ok(valor);
        }
        if valor["error"] == "invalid session id" {
            s.id = None;
        }
        let mensaje = valor["message"].as_str().map(str::to_owned);
        Err(mensaje.unwrap_or_else(|| format!("El agente respondió con el error {estado}.")))
    }

    async fn abrir_sesion(&self, s: &mut Sesion) -> Result<String, String> {
        let r = self.pedir("/session".into(), Some(json!({"capabilities": {"alwaysMatch": {}}})), s).await?;
        let id = r["sessionId"].as_str().ok_or("El agente no abrió la sesión.")?.to_owned();
        let ajustes = json!({"settings": {
            "mjpegServerFramerate": 30,
            "mjpegServerScreenshotQuality": 50,
            "mjpegScalingFactor": 60,
            "mjpegFixOrientation": true,
            // Sin esto espera a que terminen las animaciones antes de cada toque.
            "waitForIdleTimeout": 0,
            "animationCoolOffTimeout": 0
        }});
        self.pedir(format!("/session/{id}/appium/settings"), Some(ajustes), s).await?;
        s.id = Some(id.clone());
        Ok(id)
    }

    async fn en_sesion(&self, ruta: &str, datos: Value, s: &mut Sesion) -> Result<(), String> {
        for _ in 0..2 {
            let id = match &s.id {
                Some(id) => id.clone(),
                None => self.abrir_sesion(s).await?,
            };
            match self.pedir(ruta.replace("{sesion}", &id), Some(datos.clone()), s).await {
                Ok(_) => return Ok(()),
                Err(e) if s.id.is_some() => return Err(e),
                Err(_) => {} // la sesión caducó: se abre otra y se repite una vez
            }
        }
        Err("El agente no mantiene la sesión.".into())
    }

    pub async fn gesto(&self, puntos: &[Punto]) -> Result<(), String> {
        let mut s = self.sesion.lock().await;
        // Se vuelve a consultar a menudo porque cambia al girar el dispositivo.
        let (ancho, alto) = match s.medidas {
            Some((a, b, cuando)) if cuando.elapsed() < Duration::from_secs(2) => (a, b),
            _ => {
                let r = self.pedir("/wda/screen".into(), None, &mut s).await?;
                let medida = |c: &str| r["screenSize"][c].as_f64().ok_or("El agente no dice cuánto mide la pantalla.");
                let (a, b) = (medida("width")?, medida("height")?);
                s.medidas = Some((a, b, Instant::now()));
                (a, b)
            }
        };
        self.en_sesion("/session/{sesion}/actions", acciones(puntos, ancho, alto), &mut s).await
    }

    pub async fn escribir(&self, texto: &str) -> Result<(), String> {
        let letras: Vec<String> = texto.chars().map(String::from).collect();
        let mut s = self.sesion.lock().await;
        self.en_sesion("/session/{sesion}/wda/keys", json!({"value": letras}), &mut s).await
    }

    pub async fn boton(&self, nombre: &str) -> Result<(), String> {
        let (ruta, datos) = match nombre {
            "inicio" => ("/wda/homescreen", json!({})),
            "bloquear" => ("/wda/lock", json!({})),
            "encender" => ("/wda/unlock", json!({})),
            "subir_volumen" => ("/session/{sesion}/wda/pressButton", json!({"name": "volumeUp"})),
            "bajar_volumen" => ("/session/{sesion}/wda/pressButton", json!({"name": "volumeDown"})),
            _ => return Err("Ese botón no existe.".into()),
        };
        let mut s = self.sesion.lock().await;
        self.en_sesion(ruta, datos, &mut s).await
    }

    /// Tipo de contenido y trozos del vídeo, según van llegando.
    pub async fn ver(&self) -> Result<(String, mpsc::Receiver<Result<Bytes, std::io::Error>>), String> {
        let (http, url) = (self.http.clone(), self.video.clone());
        let r = tokio::task::spawn_blocking(move || http.get(&url).call()).await.map_err(|e| e.to_string())?;
        let r = r.map_err(|e| format!("No llega el vídeo ({e})."))?;
        let tipo = r.headers().get("content-type").and_then(|t| t.to_str().ok()).unwrap_or("image/jpeg").to_owned();
        let (envia, recibe) = mpsc::channel(8);
        tokio::task::spawn_blocking(move || {
            let mut lector = r.into_body().into_reader();
            let mut b = vec![0; 64 << 10];
            while let Ok(n @ 1..) = lector.read(&mut b) {
                if envia.blocking_send(Ok(Bytes::copy_from_slice(&b[..n]))).is_err() {
                    break;
                }
            }
        });
        Ok((tipo, recibe))
    }
}

/// Convierte un trazo del ratón (x e y de 0 a 1) en un toque real.
fn acciones(puntos: &[Punto], ancho: f64, alto: f64) -> Value {
    let puntos: Vec<Punto> = if puntos.len() > MAX_PUNTOS {
        let paso = (puntos.len() - 1) as f64 / (MAX_PUNTOS - 1) as f64;
        (0..MAX_PUNTOS).map(|i| puntos[(i as f64 * paso).round() as usize]).collect()
    } else {
        puntos.to_vec()
    };
    let mover = |p: &Punto, ms: f64| {
        let decima = |v: f64, tope: f64| (v.clamp(0.0, 1.0) * (tope - 1.0) * 10.0).round() / 10.0;
        json!({"type": "pointerMove", "duration": ms.round() as i64, "x": decima(p.x, ancho), "y": decima(p.y, alto)})
    };
    let pausa = |ms: f64| json!({"type": "pause", "duration": ms.round() as i64});
    let mut pasos = vec![mover(&puntos[0], 0.0), json!({"type": "pointerDown", "button": 0})];
    let quieto = puntos.iter().all(|p| (p.x, p.y) == (puntos[0].x, puntos[0].y));
    if quieto {
        // Un clic muy rápido puede durar 1 ms, y iOS no lo reconocería como toque.
        pasos.push(pausa((puntos[puntos.len() - 1].t - puntos[0].t).clamp(50.0, 5000.0)));
    } else {
        for p in puntos.windows(2) {
            let ms = (p[1].t - p[0].t).clamp(1.0, 5000.0);
            pasos.push(if (p[0].x, p[0].y) == (p[1].x, p[1].y) { pausa(ms) } else { mover(&p[1], ms) });
        }
    }
    pasos.push(json!({"type": "pointerUp", "button": 0}));
    json!({"actions": [{"type": "pointer", "id": "dedo", "parameters": {"pointerType": "touch"}, "actions": pasos}]})
}

/// Descarga el agente, si no está ya, y lo deja como un .ipa listo para firmar.
pub async fn preparar_ipa() -> Result<PathBuf, String> {
    let destino = carpeta_datos().join("WebDriverAgent.ipa");
    if destino.exists() {
        return Ok(destino);
    }
    let datos = descargar(ORIGEN.into()).await?;
    let huella: String = Sha256::digest(&datos).iter().map(|b| format!("{b:02x}")).collect();
    if huella != HUELLA {
        return Err("La descarga de WebDriverAgent no coincide con la versión esperada; no la uso.".into());
    }
    let salida = destino.clone();
    let tarea = move || -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let parcial = salida.with_extension("parcial");
        std::fs::write(&parcial, crear_ipa(&datos)?)?;
        Ok(std::fs::rename(parcial, salida)?)
    };
    let r = tokio::task::spawn_blocking(tarea).await.map_err(|e| e.to_string())?;
    r.map(|_| destino).map_err(|e| format!("No se pudo preparar el archivo: {e}"))
}

fn crear_ipa(origen: &[u8]) -> zip::result::ZipResult<Vec<u8>> {
    let mut origen = zip::ZipArchive::new(Cursor::new(origen))?;
    let mut ipa = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..origen.len() {
        let mut e = origen.by_index(i)?;
        let nombre = e.name().to_owned();
        if !nombre.starts_with(&format!("{EJECUTABLE}.app/")) || nombre.contains(".dSYM/") {
            continue;
        }
        let opciones = zip::write::SimpleFileOptions::default().unix_permissions(e.unix_mode().unwrap_or(0o755) & 0o777);
        if e.is_dir() {
            ipa.add_directory(format!("Payload/{nombre}"), opciones)?;
            continue;
        }
        let mut b = Vec::new();
        e.read_to_end(&mut b)?;
        ipa.start_file(format!("Payload/{nombre}"), opciones)?;
        ipa.write_all(&b)?;
    }
    Ok(ipa.finish()?.into_inner())
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn p(x: f64, y: f64, t: f64) -> Punto {
        Punto { x, y, t }
    }

    #[test]
    fn un_clic_rapido_es_un_toque() {
        let a = acciones(&[p(0.5, 0.5, 0.0), p(0.5, 0.5, 1.0)], 101.0, 201.0);
        let pasos = &a["actions"][0]["actions"];
        assert_eq!(pasos[0], json!({"type": "pointerMove", "duration": 0, "x": 50.0, "y": 100.0}));
        assert_eq!(pasos[2], json!({"type": "pause", "duration": 50}));
        assert_eq!(pasos.as_array().unwrap().len(), 4);
    }

    #[test]
    fn un_trazo_largo_se_resume_sin_perder_los_extremos() {
        let puntos: Vec<_> = (0..200).map(|i| p(i as f64 / 199.0, 0.2, i as f64 * 5.0)).collect();
        let a = acciones(&puntos, 101.0, 201.0);
        let pasos = a["actions"][0]["actions"].as_array().unwrap();
        assert_eq!(pasos.len(), MAX_PUNTOS + 2);
        assert_eq!(pasos[MAX_PUNTOS]["x"], 100.0);
        let total: i64 = pasos.iter().filter_map(|p| p["duration"].as_i64()).sum();
        assert!((990..=1000).contains(&total), "{total}");
    }

    #[test]
    fn el_ipa_lleva_solo_la_app() {
        let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for n in ["Info.plist", "x.dSYM/y"] {
            z.start_file(format!("{EJECUTABLE}.app/{n}"), zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"hola").unwrap();
        }
        z.start_file("otro.txt", zip::write::SimpleFileOptions::default()).unwrap();
        let ipa = crear_ipa(&z.finish().unwrap().into_inner()).unwrap();
        let ipa = zip::ZipArchive::new(Cursor::new(ipa)).unwrap();
        assert_eq!(ipa.file_names().collect::<Vec<_>>(), [format!("Payload/{EJECUTABLE}.app/Info.plist")]);
    }

    /// Agente de mentira: la primera sesión caduca enseguida, como hace el de verdad.
    #[tokio::test]
    async fn maneja_el_agente_y_reabre_la_sesion_si_caduca() {
        use axum::{Json, Router, extract::Request, http::StatusCode};
        let pedidos = Arc::new(std::sync::Mutex::new(Vec::<(String, Value)>::new()));
        let p2 = pedidos.clone();
        let app = Router::new().fallback(move |r: Request| {
            let p2 = p2.clone();
            async move {
                let ruta = r.uri().path().to_owned();
                let cuerpo = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                let mut p = p2.lock().unwrap();
                p.push((ruta.clone(), serde_json::from_slice(&cuerpo).unwrap_or_default()));
                let sesiones = p.iter().filter(|(r, _)| r == "/session").count();
                match ruta.as_str() {
                    "/session" => (StatusCode::OK, Json(json!({"value": {"sessionId": format!("s{sesiones}")}}))),
                    "/wda/screen" => {
                        (StatusCode::OK, Json(json!({"value": {"screenSize": {"width": 101, "height": 201}}})))
                    }
                    "/session/s1/actions" => {
                        (StatusCode::NOT_FOUND, Json(json!({"value": {"error": "invalid session id", "message": "x"}})))
                    }
                    "/wda/lock" => {
                        (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"value": {"error": "y", "message": "No se puede"}})))
                    }
                    _ => (StatusCode::OK, Json(json!({"value": null}))),
                }
            }
        });
        let oyente = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let control = format!("http://{}", oyente.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(oyente, app).await });

        let http = cliente();
        let a = Agente { http, video: control.clone(), control, sesion: Mutex::default() };
        a.gesto(&[p(0.0, 0.0, 0.0), p(1.0, 1.0, 100.0)]).await.unwrap();
        a.escribir("ñ!").await.unwrap();
        a.boton("inicio").await.unwrap();
        assert_eq!(a.boton("bloquear").await.unwrap_err(), "No se puede");
        assert!(a.boton("otro").await.is_err());
        let (_, mut trozos) = a.ver().await.unwrap();
        assert!(trozos.recv().await.unwrap().is_ok());

        let p = pedidos.lock().unwrap();
        let rutas: Vec<&str> = p.iter().map(|(r, _)| r.as_str()).collect();
        assert_eq!(
            rutas,
            ["/wda/screen", "/session", "/session/s1/appium/settings", "/session/s1/actions", "/session",
             "/session/s2/appium/settings", "/session/s2/actions", "/session/s2/wda/keys", "/wda/homescreen", "/wda/lock", "/"]
        );
        assert_eq!(p[6].1["actions"][0]["actions"][2], json!({"type": "pointerMove", "duration": 100, "x": 100.0, "y": 200.0}));
        assert_eq!(p[7].1, json!({"value": ["ñ", "!"]}));
    }
}
