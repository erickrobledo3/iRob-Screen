//! La oferta de vídeo o sonido que espera el iPhone: un plist con un mensaje protobuf comprimido.
//!
//! Los valores son los que manda la app de Apple a un iPhone real. Los números de campo van tal cual
//! porque el formato no está publicado y no tienen un nombre oficial.

use std::io::Write;

use flate2::{Compression, write::ZlibEncoder};
use idevice::IdeviceError;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Medio {
    Video,
    Sonido,
}

const TOPES_VIDEO: [(u64, u64, Option<u64>); 10] = [
    (4074, 0, Some(16384)),
    (0, 75_000_000, Some(524_288)),
    (0, 40_000_000, Some(12_288)),
    (16, 4100, None),
    (0, 20_000_000, Some(98_304)),
    (4, 6500, None),
    (0, 6_000_000, Some(131_072)),
    (0, 100_000_000, Some(1_048_576)),
    (0, 60_000_000, Some(262_144)),
    (1, 299, None),
];
const TOPES_SONIDO: [(u64, u64, Option<u64>); 10] = [
    (4074, 0, Some(16384)),
    (1, 299, None),
    (0, 60_000_000, Some(262_144)),
    (4, 6500, None),
    (0, 20_000_000, Some(98_304)),
    (0, 100_000_000, Some(1_048_576)),
    (0, 40_000_000, Some(12_288)),
    (0, 6_000_000, Some(131_072)),
    (16, 4100, None),
    (0, 75_000_000, Some(524_288)),
];

#[derive(Default)]
struct Protobuf(Vec<u8>);

impl Protobuf {
    fn varint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.0.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.0.push(v as u8);
    }

    fn numero(mut self, campo: u64, v: u64) -> Self {
        self.varint(campo << 3);
        self.varint(v);
        self
    }

    fn bytes(mut self, campo: u64, v: &[u8]) -> Self {
        self.varint(campo << 3 | 2);
        self.varint(v.len() as u64);
        self.0.extend_from_slice(v);
        self
    }

    /// El identificador de sesión ocupa siempre cinco bytes, aunque quepa en menos.
    fn sesion(mut self, v: u32) -> Self {
        self.varint(1 << 3);
        for i in 0..5 {
            let siete = (v as u64 >> (7 * i)) as u8 & 0x7F;
            self.0.push(if i < 4 { siete | 0x80 } else { siete });
        }
        self
    }
}

fn banco(tipo: u64, parejas: u64, ultimo: u64) -> Vec<u8> {
    let mut b = Protobuf::default().numero(1, tipo);
    for i in 0..parejas {
        let nivel = Protobuf::default().numero(1, 1).numero(2, 1 + i % 2).numero(3, 50115).numero(4, 0);
        b = b.bytes(2, &nivel.0);
    }
    b.bytes(3, b"FLS;SW:1;").numero(4, ultimo).0
}

fn descripcion(medio: Medio, sesion: u32) -> Vec<u8> {
    let (campo, ajustes, topes, hora) = match medio {
        Medio::Video => (
            5,
            Protobuf::default()
                .sesion(sesion)
                .numero(2, 0)
                .bytes(3, &banco(123, 4, 1)) // HEVC
                .bytes(3, &banco(100, 2, 14)) // H.264
                .numero(7, 0)
                .numero(8, 63)
                .numero(10, 1)
                .numero(12, 1),
            TOPES_VIDEO,
            17_137_042_128_614_416_384,
        ),
        Medio::Sonido => (
            3,
            Protobuf::default().sesion(sesion).numero(2, 0).numero(3, 0).numero(4, 24191).numero(5, 0).numero(6, 0),
            TOPES_SONIDO,
            17_137_179_377_605_574_656,
        ),
    };
    let mut p = Protobuf::default()
        .numero(1, 1)
        .numero(2, 1)
        .bytes(campo, &ajustes.0)
        .bytes(6, b"Viceroy 1.7.0")
        .numero(8, 0);
    for (clase, tope, reserva) in topes {
        let mut t = Protobuf::default().numero(1, clase).numero(2, tope);
        if let Some(r) = reserva {
            t = t.numero(3, r);
        }
        p = p.bytes(9, &t.0);
    }
    p.numero(13, hora).numero(14, 2).numero(16, 0).numero(18, 1).0
}

pub fn crear(medio: Medio, llamada: &str, sesion: u32) -> Result<Vec<u8>, IdeviceError> {
    let (modo, modelo) = match medio {
        Medio::Video => (5, "Mac15,9"),
        Medio::Sonido => (6, "Mac16,11"),
    };
    let equipo = Protobuf::default()
        .numero(1, 0)
        .numero(2, 1)
        .bytes(3, modelo.as_bytes())
        .bytes(4, b"2205.3.1")
        .bytes(5, b"25F80");
    let mut z = ZlibEncoder::new(Vec::new(), Compression::new(9));
    z.write_all(&descripcion(medio, sesion))?;

    let mut d = plist::Dictionary::new();
    d.insert("avcMediaStreamNegotiatorMediaBlob".into(), plist::Value::Data(z.finish()?));
    d.insert("avcMediaStreamNegotiatorMode".into(), modo.into());
    d.insert("avcMediaStreamOptionCallID".into(), llamada.into());
    d.insert("avcMediaStreamOptionRemoteEndpointInfo".into(), plist::Value::Data(equipo.0));
    let mut salida = Vec::new();
    plist::Value::Dictionary(d).to_writer_binary(&mut salida)?;
    Ok(salida)
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn coincide_con_la_oferta_que_acepta_un_iphone_real() {
        for (medio, esperado) in [
            (Medio::Video, include_str!("../tests/oferta_video.hex")),
            (Medio::Sonido, include_str!("../tests/oferta_sonido.hex")),
        ] {
            let hex: String = descripcion(medio, 0x1234_5678).iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(hex, esperado.trim(), "{medio:?}");
        }
    }
}
