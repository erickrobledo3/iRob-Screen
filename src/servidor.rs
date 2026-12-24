//! Página local: el asistente de conexión y las dos pantallas.

use std::sync::{Arc, OnceLock};

use axum::{
    serve::ListenerExt,
    Json, Router,
    body::Body,
    extract::{
        DefaultBodyLimit, Multipart, Path, Query, Request, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use tokio::{net::TcpListener, sync::broadcast::error::RecvError};
use tokio_stream::wrappers::ReceiverStream;
use tracing::{debug, info, warn};

use crate::{
    agente::{self, Agente, Punto},
    cable,
    conexion::Conexion,
    emisor::{Archivos, CLAVE, Entrada, Mensaje},
    fotos, marco, varias,
};

type Compartido = State<Arc<Conexion>>;

struct Error(StatusCode, String);

impl From<String> for Error {
    fn from(e: String) -> Self {
        Self(StatusCode::BAD_GATEWAY, e)
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"detail": self.1}))).into_response()
    }
}

/// Quien llega aquí controla el teléfono: se rechaza cualquier otra web abierta en el navegador.
fn de_esta_pagina(cabeceras: &HeaderMap, ruta: &str, host: &str) -> bool {
    let valor = |c| cabeceras.get(c).map(|v: &HeaderValue| v.to_str().unwrap_or("?"));
    valor(header::HOST) == Some(host)
        && valor(header::ORIGIN).is_none_or(|o| o.strip_prefix("http://") == Some(host))
        && (ruta == "/" || matches!(valor(header::HeaderName::from_static("sec-fetch-site")), None | Some("none" | "same-origin")))
}

/// Al soltar una foto en Windows, la descarga la pide el navegador y no la página. En vez de por su origen se reconoce
/// por esta clave, que solo sabe la página.
pub fn llave() -> &'static str {
    static LLAVE: OnceLock<String> = OnceLock::new();
    LLAVE.get_or_init(|| uuid::Uuid::new_v4().simple().to_string())
}

fn con_llave(peticion: &Request, host: &str) -> bool {
    let u = peticion.uri();
    let clave = u.query().into_iter().flat_map(|q| q.split('&')).find_map(|p| p.strip_prefix("llave="));
    u.path().starts_with("/arrastrar/")
        && peticion.method() == axum::http::Method::GET
        && peticion.headers().get(header::HOST).is_some_and(|h| h == host)
        && clave == Some(llave())
}

async fn vigilar(State(host): State<Arc<str>>, peticion: Request, seguir: Next) -> Response {
    if !con_llave(&peticion, &host) && !de_esta_pagina(peticion.headers(), peticion.uri().path(), &host) {
        return Error(StatusCode::FORBIDDEN, "Petición de otra página rechazada.".into()).into_response();
    }
    let mut r = seguir.run(peticion).await;
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

pub async fn atender(oyente: TcpListener, conexion: Arc<Conexion>) -> std::io::Result<()> {
    let host: Arc<str> = oyente.local_addr()?.to_string().into();
    let app = Router::new()
        .route("/", get(|| async { Html(include_str!("web/index.html")) }))
        .route("/pantalla", get(|| async { Html(include_str!("web/pantalla.html")) }))
        .route("/agente", get(|| async { Html(include_str!("web/agente.html")) }))
        .route("/icono.png", get(|| async {
            ([(header::CONTENT_TYPE, "image/png")], include_bytes!("web/icono.png").as_slice())
        }))
        .route("/pestana.png", get(|| async {
            ([(header::CONTENT_TYPE, "image/png")], include_bytes!("web/pestana.png").as_slice())
        }))
        .route("/marco.css", get(|| async { ([(header::CONTENT_TYPE, "text/css")], include_str!("web/marco.css")) }))
        .route("/marco.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript")], include_str!("web/marco.js")) }))
        .route("/pintor.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript")], include_str!("web/pintor.js")) }))
        .route("/fotos.css", get(|| async { ([(header::CONTENT_TYPE, "text/css")], include_str!("web/fotos.css")) }))
        .route("/fotos.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript")], include_str!("web/fotos.js")) }))
        .route("/fotos", get(lista_fotos))
        .route("/fotos/mini", get(miniatura))
        .route("/fotos/guardar", post(guardar_fotos))
        .route("/arrastrar/foto/{nombre}", get(original))
        .route("/arrastrar/copiado/{n}/{nombre}", get(copiado))
        .route("/enviar", post(enviar).layer(DefaultBodyLimit::max(MAXIMO)))
        .route(
            "/ventana",
            get(|| async { Json(marco::situacion()) }).post(|Json(o): Json<marco::Orden>| async { Json(marco::pedir(o)) }),
        )
        .route("/estado", get(|State(c): Compartido| async move { Json(c.estado()) }))
        .route("/canal", get(|ws: WebSocketUpgrade, State(c): Compartido| async move {
            ws.max_message_size(4 << 20).on_upgrade(move |s| canal(s, c))
        }))
        .route("/elegir", post(|State(c): Compartido, id: String| async move { c.elegir(&id).map_err(Error::from) }))
        .route("/parar", post(|State(c): Compartido| async move { c.parar() }))
        .route("/otra", post(|| async { varias::abrir_otra().map_err(Error::from) }))
        .route("/preparar-ipa", post(preparar_ipa))
        .route("/wifi", post(|ip: String| async move { cable::anotar_wifi(&ip).map_err(Error::from) }))
        .route("/agente/video", get(video_agente))
        .route("/agente/gesto", post(gesto))
        .route("/agente/texto", post(texto))
        .route("/agente/boton/{nombre}", post(boton))
        .layer(middleware::from_fn_with_state(host, vigilar))
        .with_state(conexion);
    // Sin esto Windows junta los envíos pequeños, y las imágenes llegan a la ventana de dos en dos.
    let oyente = oyente.tap_io(|s| drop(s.set_nodelay(true)));
    axum::serve(oyente, app).await
}

/// Una ventana con la pantalla abierta: le llega vídeo y sonido, y manda toques y teclas.
async fn canal(mut ws: WebSocket, conexion: Arc<Conexion>) {
    let emisor = &conexion.emisor;
    let (previos, mut novedades) = emisor.escuchar();
    for m in previos {
        if let Mensaje::Texto(t) = m
            && ws.send(Message::Text(t)).await.is_err()
        {
            return;
        }
    }
    emisor.falta_imagen.notify_one();
    // Hasta la primera imagen completa, lo demás no se puede descodificar.
    let mut al_dia = false;
    loop {
        tokio::select! {
            n = novedades.recv() => {
                let m = match n {
                    Ok(Mensaje::Texto(t)) => Message::Text(t),
                    Ok(Mensaje::Datos(b)) => {
                        al_dia |= b[0] == CLAVE;
                        if b[0] == crate::emisor::CAMBIO && !al_dia {
                            continue;
                        }
                        Message::Binary(b)
                    }
                    Err(RecvError::Lagged(n)) => {
                        debug!("La ventana va atrasada; se saltan {n} mensajes");
                        al_dia = false;
                        emisor.falta_imagen.notify_one();
                        continue;
                    }
                    Err(RecvError::Closed) => return,
                };
                if ws.send(m).await.is_err() {
                    return;
                }
            }
            r = ws.recv() => match r {
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<Entrada>(&t) {
                    Ok(Entrada::Ritmo(r)) => info!("Ventana: {r}"),
                    Ok(e) => emisor.entrada(e).await,
                    Err(e) => warn!("Orden que no entiendo: {e}"),
                },
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
        }
    }
}

/// Todo lo que se manda de una vez pasa por la memoria del PC y la del dispositivo.
const MAXIMO: usize = 300 << 20;

#[derive(Deserialize)]
struct Desde {
    #[serde(default)]
    desde: usize,
}

async fn lista_fotos(State(c): Compartido, Query(q): Query<Desde>) -> Result<Response, Error> {
    let p = c.galeria()?.listar(q.desde).await?;
    Ok(Json(json!({"pagina": p, "llave": llave()})).into_response())
}

#[derive(Deserialize)]
struct Ruta {
    ruta: String,
}

async fn miniatura(State(c): Compartido, Query(q): Query<Ruta>) -> Result<Response, Error> {
    match c.galeria()?.mini(&q.ruta).await? {
        Some(b) => Ok(([(header::CONTENT_TYPE, "image/jpeg")], b).into_response()),
        None => Err(Error(StatusCode::NOT_FOUND, "Sin miniatura.".into())),
    }
}

async fn original(State(c): Compartido, Query(q): Query<Ruta>) -> Result<Response, Error> {
    let (largo, trozos) = c.galeria()?.abrir(&q.ruta).await?;
    let cabeceras = [
        (header::CONTENT_TYPE, fotos::tipo(&q.ruta).to_owned()),
        (header::CONTENT_LENGTH, largo.to_string()),
        (header::CONTENT_DISPOSITION, "attachment".into()),
    ];
    Ok((cabeceras, Body::from_stream(ReceiverStream::new(trozos))).into_response())
}

async fn guardar_fotos(State(c): Compartido, Json(rutas): Json<Vec<String>>) -> Result<Json<String>, Error> {
    let carpeta = c.galeria()?.guardar(&rutas).await?;
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(&carpeta).spawn();
    Ok(Json(carpeta.display().to_string()))
}

/// Lo que se copió en el dispositivo. El nombre de la dirección es solo para quien descarga.
async fn copiado(State(c): Compartido, Path((n, _)): Path<(usize, String)>) -> Result<Response, Error> {
    let a = c.emisor.copiados.lock().unwrap_or_else(|e| e.into_inner()).get(n).cloned();
    let a = a.ok_or_else(|| Error(StatusCode::NOT_FOUND, "Ya no está copiado.".into()))?;
    Ok(([(header::CONTENT_TYPE, a.tipo)], a.datos).into_response())
}

/// Recibe lo que se suelta sobre la ventana y lo deja listo para pegar en el dispositivo.
async fn enviar(State(c): Compartido, mut partes: Multipart) -> Result<(), Error> {
    let demasiado = |e: axum::extract::multipart::MultipartError| {
        let texto = if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            format!("Es demasiado grande: caben {} MB cada vez.", MAXIMO >> 20)
        } else {
            e.body_text()
        };
        Error(e.status(), texto)
    };
    let mut archivos = vec![];
    while let Some(p) = partes.next_field().await.map_err(demasiado)? {
        let nombre = p.file_name().unwrap_or("archivo").to_owned();
        archivos.push((nombre, p.bytes().await.map_err(demasiado)?));
    }
    if !archivos.is_empty() {
        c.emisor.entrada(Entrada::Archivos(Archivos(archivos))).await;
    }
    Ok(())
}

async fn preparar_ipa() -> Result<Response, Error> {
    let ruta = agente::preparar_ipa().await?;
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(ruta.parent().unwrap_or(&ruta)).spawn();
    Ok(Json(json!({"ruta": ruta})).into_response())
}

fn agente_listo(c: &Conexion) -> Result<Arc<Agente>, Error> {
    let a = c.agente.lock().unwrap_or_else(|e| e.into_inner()).clone();
    a.ok_or_else(|| Error(StatusCode::SERVICE_UNAVAILABLE, "El dispositivo no está conectado.".into()))
}

async fn video_agente(State(c): Compartido) -> Result<Response, Error> {
    let (tipo, trozos) = agente_listo(&c)?.ver().await?;
    Ok(([(header::CONTENT_TYPE, tipo)], Body::from_stream(ReceiverStream::new(trozos))).into_response())
}

#[derive(Deserialize)]
struct Gesto {
    puntos: Vec<Punto>,
}

async fn gesto(State(c): Compartido, Json(g): Json<Gesto>) -> Result<Json<()>, Error> {
    if g.puntos.is_empty() || g.puntos.len() > 5000 {
        return Err(Error(StatusCode::UNPROCESSABLE_ENTITY, "El gesto no es válido.".into()));
    }
    Ok(Json(agente_listo(&c)?.gesto(&g.puntos).await?))
}

#[derive(Deserialize)]
struct Texto {
    texto: String,
}

async fn texto(State(c): Compartido, Json(t): Json<Texto>) -> Result<Json<()>, Error> {
    if t.texto.is_empty() || t.texto.len() > 20_000 {
        return Err(Error(StatusCode::UNPROCESSABLE_ENTITY, "El texto está vacío o es demasiado largo.".into()));
    }
    Ok(Json(agente_listo(&c)?.escribir(&t.texto).await?))
}

async fn boton(State(c): Compartido, Path(nombre): Path<String>) -> Result<Json<()>, Error> {
    Ok(Json(agente_listo(&c)?.boton(&nombre).await?))
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn solo_entra_nuestra_pagina() {
        let prueba = |pares: &[(&'static str, &'static str)], ruta| {
            let h = pares.iter().map(|(c, v)| (header::HeaderName::from_static(c), HeaderValue::from_static(v))).collect();
            de_esta_pagina(&h, ruta, "127.0.0.1:5000")
        };
        let host = ("host", "127.0.0.1:5000");
        assert!(prueba(&[host], "/estado"));
        assert!(prueba(&[host, ("origin", "http://127.0.0.1:5000"), ("sec-fetch-site", "same-origin")], "/canal"));
        assert!(prueba(&[host, ("sec-fetch-site", "cross-site")], "/"));
        assert!(!prueba(&[host, ("origin", "https://otra.com")], "/canal"));
        assert!(!prueba(&[host, ("sec-fetch-site", "cross-site")], "/estado"));
        assert!(!prueba(&[("host", "otra.com")], "/"));
    }
}
