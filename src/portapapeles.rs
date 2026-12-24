//! El portapapeles del dispositivo: texto, imágenes y archivos, en los dos sentidos.

use std::time::Duration;

use axum::body::Bytes;
use idevice::{
    IdeviceError, RsdService as _,
    core_device::{DataInclusionPolicy, PasteboardPayload, PasteboardServiceClient, PasteboardSnapshot},
    xpc,
    xpc::{Dictionary, XPCObject},
};

use crate::{
    error::{Resultado, con_limite},
    tunel::Tunel,
    xpc::Canal,
};

const SERVICIO: &str = "com.apple.coredevice.pasteboardservice";
const GENERAL: &str = "general";

/// Tipos de Apple con su extensión y su tipo de internet, por orden de preferencia al copiar del dispositivo.
const TIPOS: [(&str, &str, &str); 18] = [
    ("com.apple.quicktime-movie", "mov", "video/quicktime"),
    ("public.mpeg-4", "mp4", "video/mp4"),
    ("com.apple.m4v-video", "m4v", "video/mp4"),
    ("com.compuserve.gif", "gif", "image/gif"),
    ("public.jpeg", "jpg", "image/jpeg"),
    ("public.png", "png", "image/png"),
    ("public.heic", "heic", "image/heic"),
    ("public.heif", "heif", "image/heif"),
    ("org.webmproject.webp", "webp", "image/webp"),
    ("public.tiff", "tiff", "image/tiff"),
    ("com.adobe.pdf", "pdf", "application/pdf"),
    ("public.mp3", "mp3", "audio/mpeg"),
    ("com.apple.m4a-audio", "m4a", "audio/mp4"),
    ("public.zip-archive", "zip", "application/zip"),
    ("org.openxmlformats.wordprocessingml.document", "docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("org.openxmlformats.spreadsheetml.sheet", "xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("org.openxmlformats.presentationml.presentation", "pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    ("public.comma-separated-values-text", "csv", "text/csv"),
];

#[derive(Clone)]
pub struct Archivo {
    pub nombre: String,
    pub tipo: &'static str,
    pub datos: Bytes,
}

pub enum Copiado {
    Texto(String),
    Archivos(Vec<Archivo>),
    Nada,
}

/// El tipo de Apple que corresponde a un archivo por su nombre.
fn tipo_apple(nombre: &str) -> &'static str {
    let ext = nombre.rsplit_once('.').map_or(String::new(), |(_, e)| e.to_ascii_lowercase());
    let ext = if ext == "jpeg" { "jpg" } else { &ext };
    TIPOS.iter().find(|t| t.1 == ext).map_or("public.data", |t| t.0)
}

/// Deja unos archivos listos para pegar en el dispositivo.
pub async fn poner(tunel: &Tunel, archivos: &[(String, Bytes)]) -> Resultado<()> {
    let elementos = archivos.iter().map(|(nombre, datos)| {
        let tipo = tipo_apple(nombre);
        let mut d = Dictionary::new();
        d.insert(tipo.into(), xpc!({ "data": datos.to_vec() }));
        xpc!({ "types": vec![tipo], "data": XPCObject::Dictionary(d) })
    });
    let mensaje = xpc!({
        "command": "SET",
        "pasteboardName": GENERAL,
        "items": XPCObject::Array(elementos.collect()),
        "sourceMetadata": XPCObject::Null,
    });
    let mut canal = Canal::abrir(&tunel.red, &tunel.indice, SERVICIO).await?;
    con_limite(300, "Copiar al dispositivo", canal.pedir(mensaje)).await.map(drop)
}

pub async fn poner_texto(tunel: &Tunel, texto: &str) -> Resultado<()> {
    let (mut red, mut indice) = (tunel.red.clone(), tunel.indice.clone());
    con_limite(10, "Pegar", async {
        PasteboardServiceClient::connect_rsd(&mut red, &mut indice).await?.set_text(texto, GENERAL).await
    })
    .await
}

/// Lo que hay copiado. `anterior` es la cuenta de cambios de la última vez: si no ha cambiado, se espera un momento,
/// porque Fotos tarda en copiar.
pub async fn leer(tunel: &Tunel, anterior: &mut Option<i64>) -> Resultado<Copiado> {
    let (mut red, mut indice) = (tunel.red.clone(), tunel.indice.clone());
    con_limite(120, "Copiar", async {
        let mut c = PasteboardServiceClient::connect_rsd(&mut red, &mut indice).await?;
        let mut hay = c.get_with_policy(GENERAL, DataInclusionPolicy::AllPromised).await?;
        for _ in 0..6 {
            if anterior.is_none() || hay.change_count != *anterior {
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            hay = c.get_with_policy(GENERAL, DataInclusionPolicy::AllPromised).await?;
        }
        *anterior = hay.change_count;
        let mut archivos = vec![];
        for (i, tipo) in elegir(&hay) {
            let dentro = hay.items[i].data.iter().find(|e| e.uti == tipo.0).map(|e| &e.payload);
            let datos = match dentro {
                Some(PasteboardPayload::Inline(b)) => Some(b.clone()),
                _ => c.resolve(GENERAL, i as i64, tipo.0).await?,
            };
            if let Some(d) = datos.filter(|d| !d.is_empty()) {
                let base = if tipo.2.starts_with("image") { "Foto" } else if tipo.2.starts_with("video") { "Vídeo" } else { "Archivo" };
                archivos.push(Archivo { nombre: format!("{base} {}.{}", i + 1, tipo.1), tipo: tipo.2, datos: d.into() });
            }
        }
        if !archivos.is_empty() {
            return Ok::<_, IdeviceError>(Copiado::Archivos(archivos));
        }
        let texto = c.get(GENERAL).await?.text();
        Ok(texto.map_or(Copiado::Nada, Copiado::Texto))
    })
    .await
}

/// De cada cosa copiada, el mejor formato de los que entiende un PC.
fn elegir(s: &PasteboardSnapshot) -> Vec<(usize, (&'static str, &'static str, &'static str))> {
    let tiene = |i: usize, uti: &str| s.items[i].types.iter().any(|t| t == uti) || s.items[i].data.iter().any(|e| e.uti == uti);
    (0..s.items.len()).filter_map(|i| Some((i, *TIPOS.iter().find(|t| tiene(i, t.0))?))).collect()
}

#[cfg(test)]
mod pruebas {
    use idevice::core_device::PasteboardItem;

    use super::*;

    #[test]
    fn reconoce_los_archivos_por_su_nombre() {
        let casos = [("a.JPEG", "public.jpeg"), ("b.png", "public.png"), ("c.d.PDF", "com.adobe.pdf"), ("sin", "public.data")];
        for (nombre, tipo) in casos {
            assert_eq!(tipo_apple(nombre), tipo);
        }
    }

    #[test]
    fn elige_un_formato_por_cosa_copiada() {
        let cosa = |index, t: &[&str]| PasteboardItem { index, types: t.iter().map(|t| (*t).into()).collect(), data: vec![] };
        let items = vec![cosa(0, &["public.heic", "public.jpeg"]), cosa(1, &["public.utf8-plain-text"]), cosa(2, &["public.png"])];
        let s = PasteboardSnapshot { pasteboard_name: None, change_count: None, items };
        let e: Vec<_> = elegir(&s).into_iter().map(|(i, t)| (i, t.1)).collect();
        assert_eq!(e, [(0, "jpg"), (2, "png")]);
    }
}
