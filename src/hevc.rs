//! Del flujo RTP del iPhone a imágenes HEVC listas para el descodificador del navegador.

/// Lo que el iPhone añade tras cada imagen. No es parte del vídeo.
const FINAL_NAL: [u8; 14] = [0x04, 0xf0, 0x0a, 0xc0, 0, 0, 0x03, 0, 0, 0x04, 0xec, 0x0a, 0xb0, 0x03];
const MAX_IMAGEN: usize = 16 << 20;

pub struct Imagen {
    pub clave: bool,
    /// Cada NAL precedido de su longitud en cuatro bytes.
    pub datos: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Config {
    pub codec: String,
    pub hvcc: Vec<u8>,
}

#[derive(Default)]
pub struct Receptor {
    ultimo: Option<u16>,
    vueltas: u32,
    fragmento: Vec<u8>,
    imagen: Vec<Vec<u8>>,
    parametros: [Vec<u8>; 3],
    config: Option<Config>,
    /// Hasta la próxima imagen clave no se puede descodificar nada.
    esperando_clave: bool,
    descartar: bool,
    ocupado: usize,
}

#[derive(Default)]
pub struct Resultado {
    pub config: Option<Config>,
    pub imagen: Option<Imagen>,
    /// Hay que pedir al iPhone una imagen clave.
    pub falta_clave: bool,
}

/// Devuelve (número de secuencia, marca de fin, contenido) si es un paquete RTP y no de control.
pub fn leer_rtp(d: &[u8]) -> Option<(u16, bool, &[u8])> {
    if d.len() < 12 || d[0] >> 6 != 2 || (64..=95).contains(&(d[1] & 0x7F)) {
        return None;
    }
    let mut inicio = 12 + 4 * (d[0] & 15) as usize;
    if d[0] & 0x10 != 0 {
        let largo = d.get(inicio + 2..inicio + 4)?;
        inicio += 4 + 4 * u16::from_be_bytes([largo[0], largo[1]]) as usize;
    }
    let relleno = if d[0] & 0x20 != 0 { *d.last()? as usize } else { 0 };
    let contenido = d.get(inicio..d.len().checked_sub(relleno)?)?;
    Some((u16::from_be_bytes([d[2], d[3]]), d[1] & 0x80 != 0, contenido))
}

/// El reloj del iPhone cuando capturó la imagen de ese paquete.
pub fn marca_rtp(d: &[u8]) -> u32 {
    d.get(4..8).map_or(0, |m| u32::from_be_bytes([m[0], m[1], m[2], m[3]]))
}

fn tipo_nal(b: u8) -> u8 {
    b >> 1 & 0x3F
}

impl Receptor {
    pub fn new() -> Self {
        Self { esperando_clave: true, ..Self::default() }
    }

    /// El número de secuencia más alto, contando las vueltas del contador de 16 bits.
    pub fn secuencia(&self) -> Option<u32> {
        self.ultimo.map(|u| self.vueltas << 16 | u as u32)
    }

    pub fn paquete(&mut self, secuencia: u16, fin: bool, contenido: &[u8]) -> Resultado {
        let mut r = Resultado::default();
        let esperado = self.ultimo.map(|u| u.wrapping_add(1));
        if let Some(e) = esperado {
            if secuencia.wrapping_sub(e) > 0x8000 {
                return r; // repetido o atrasado: ya se dio por perdido
            }
            if self.ultimo.is_some_and(|u| secuencia < u) {
                self.vueltas += 1;
            }
            if secuencia != e {
                r.falta_clave = self.cortar();
            }
        }
        self.ultimo = Some(secuencia);

        if !self.descartar && self.desmontar(contenido).is_none() {
            r.falta_clave |= self.cortar();
        }
        if fin {
            if self.descartar {
                self.descartar = false;
            } else {
                self.cerrar_imagen(&mut r);
            }
            self.vaciar();
        }
        r
    }

    fn vaciar(&mut self) {
        self.imagen.clear();
        self.fragmento.clear();
        self.ocupado = 0;
    }

    /// Falta un trozo: se tira la imagen en curso y todas las que dependen de ella.
    fn cortar(&mut self) -> bool {
        self.vaciar();
        self.descartar = true;
        !std::mem::replace(&mut self.esperando_clave, true)
    }

    /// RFC 7798: un NAL entero, varios juntos (48) o un trozo de uno (49).
    fn desmontar(&mut self, c: &[u8]) -> Option<()> {
        self.ocupado += c.len();
        if c.len() < 2 || self.ocupado > MAX_IMAGEN {
            return None;
        }
        match tipo_nal(c[0]) {
            48 => {
                let mut resto = &c[2..];
                while !resto.is_empty() {
                    let largo = u16::from_be_bytes([*resto.first()?, *resto.get(1)?]) as usize;
                    let nal = resto.get(2..2 + largo)?;
                    self.imagen.push(nal.to_vec());
                    resto = &resto[2 + largo..];
                }
            }
            49 => {
                let marca = *c.get(2)?;
                if marca & 0x80 != 0 {
                    self.fragmento = vec![c[0] & 0x81 | (marca & 0x3F) << 1, c[1]];
                } else if self.fragmento.is_empty() {
                    return None;
                }
                self.fragmento.extend_from_slice(&c[3..]);
                if marca & 0x40 != 0 {
                    self.imagen.push(std::mem::take(&mut self.fragmento));
                }
            }
            _ => self.imagen.push(c.to_vec()),
        }
        Some(())
    }

    fn cerrar_imagen(&mut self, r: &mut Resultado) {
        let (mut clave, mut hay_imagen) = (false, false);
        let mut datos = Vec::with_capacity(self.ocupado + 16);
        for nal in std::mem::take(&mut self.imagen) {
            let nal = nal.strip_suffix(&FINAL_NAL).unwrap_or(&nal);
            match nal.first().map(|b| tipo_nal(*b)) {
                Some(t @ 32..=34) => self.parametros[t as usize - 32] = nal.to_vec(),
                Some(t) => {
                    clave |= (19..=21).contains(&t);
                    hay_imagen |= t < 32;
                }
                None => continue,
            }
            datos.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            datos.extend_from_slice(nal);
        }
        if clave && self.parametros.iter().all(|p| !p.is_empty()) {
            let nueva = crear_config(&self.parametros);
            if nueva.is_some() && nueva != self.config {
                self.config = nueva.clone();
                r.config = nueva;
            }
        }
        if !hay_imagen {
            return;
        }
        if self.esperando_clave && (!clave || self.config.is_none()) {
            r.falta_clave = true;
            return;
        }
        self.esperando_clave = false;
        r.imagen = Some(Imagen { clave, datos });
    }
}

struct Bits<'a> {
    datos: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn leer(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            let b = self.datos.get(self.pos / 8)? >> (7 - self.pos % 8) & 1;
            v = v << 1 | b as u32;
            self.pos += 1;
        }
        Some(v)
    }

    /// Número en código Exp-Golomb.
    fn golomb(&mut self) -> Option<u32> {
        let mut ceros = 0;
        while self.leer(1)? == 0 {
            ceros += 1;
            if ceros > 31 {
                return None;
            }
        }
        Some((1u32 << ceros) - 1 + self.leer(ceros)?)
    }
}

/// Construye la ficha `hvcC` (ISO 14496-15) y el nombre del códec a partir de VPS, SPS y PPS.
fn crear_config(parametros: &[Vec<u8>; 3]) -> Option<Config> {
    // Dentro de un NAL, 00 00 03 oculta un 00 00: hay que quitar ese 03 antes de leer.
    let mut sps = Vec::with_capacity(parametros[1].len());
    let mut ceros = 0;
    for &b in &parametros[1] {
        if ceros >= 2 && b == 3 {
            ceros = 0;
            continue;
        }
        ceros = if b == 0 { ceros + 1 } else { 0 };
        sps.push(b);
    }
    let general: [u8; 12] = sps.get(3..15)?.try_into().ok()?;
    let subcapas = sps[2] >> 1 & 7;

    let mut b = Bits { datos: &sps, pos: 15 * 8 };
    if subcapas > 0 {
        let marcas: Vec<_> = (0..subcapas).map(|_| Some((b.leer(1)?, b.leer(1)?))).collect::<Option<_>>()?;
        b.pos += 2 * (8 - subcapas as usize);
        for (perfil, nivel) in marcas {
            b.pos += 88 * perfil as usize + 8 * nivel as usize;
        }
    }
    b.golomb()?; // identificador
    let croma = b.golomb()?;
    if croma == 3 {
        b.leer(1)?;
    }
    b.golomb()?; // ancho
    b.golomb()?; // alto
    if b.leer(1)? == 1 {
        for _ in 0..4 {
            b.golomb()?;
        }
    }
    let (luz, color) = (b.golomb()?, b.golomb()?);

    let mut hvcc = vec![1];
    hvcc.extend_from_slice(&general);
    hvcc.extend_from_slice(&[0xF0, 0, 0xFC, 0xFC | croma as u8 & 3, 0xF8 | luz as u8 & 7, 0xF8 | color as u8 & 7, 0, 0]);
    hvcc.extend_from_slice(&[(subcapas + 1) << 3 | 3, 3]);
    for (i, nal) in parametros.iter().enumerate() {
        hvcc.extend_from_slice(&[32 + i as u8, 0, 1]);
        hvcc.extend_from_slice(&u16::try_from(nal.len()).ok()?.to_be_bytes());
        hvcc.extend_from_slice(nal);
    }

    let espacio = ["", "A", "B", "C"][(general[0] >> 6) as usize];
    let compatible = u32::from_be_bytes(general[1..5].try_into().ok()?).reverse_bits();
    let gama = if general[0] & 0x20 != 0 { 'H' } else { 'L' };
    let mut codec = format!("hev1.{espacio}{}.{compatible:X}.{gama}{}", general[0] & 31, general[11]);
    let limites = &general[5..11];
    let usados = limites.iter().rposition(|x| *x != 0).map_or(0, |i| i + 1);
    for l in &limites[..usados] {
        codec += &format!(".{l:X}");
    }
    Some(Config { codec, hvcc })
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    fn con_parametros() -> (Receptor, Vec<u8>) {
        let hvcc = hex(include_str!("../tests/hvcc.hex").trim());
        let mut r = Receptor::new();
        let mut resto = &hvcc[23..];
        let mut sec = 65533u16;
        while !resto.is_empty() {
            let largo = u16::from_be_bytes([resto[3], resto[4]]) as usize;
            let s = r.paquete(sec, false, &resto[5..5 + largo]);
            assert!(s.imagen.is_none());
            sec = sec.wrapping_add(1);
            resto = &resto[5 + largo..];
        }
        (r, hvcc)
    }

    #[test]
    fn reconstruye_la_ficha_del_video() {
        let (mut r, hvcc) = con_parametros();
        let s = r.paquete(0, true, &[19 << 1, 1, 9, 9]);
        let c = s.config.unwrap();
        assert_eq!(c.codec, "hev1.1.6.L150.90");
        assert_eq!(c.hvcc, hvcc);
        let i = s.imagen.unwrap();
        assert!(i.clave);
        assert!(i.datos.ends_with(&[0, 0, 0, 4, 38, 1, 9, 9]));
        assert_eq!(r.secuencia(), Some(0x10000)); // el contador dio la vuelta
    }

    #[test]
    fn une_los_trozos_y_quita_el_final_del_iphone() {
        let (mut r, _) = con_parametros();
        r.paquete(0, true, &[19 << 1, 1, 9]);
        assert!(r.paquete(1, false, &[49 << 1, 1, 0x80 | 1, 5, 6]).imagen.is_none());
        let mut fin = vec![49 << 1, 1, 0x40 | 1, 7];
        fin.extend_from_slice(&FINAL_NAL);
        let i = r.paquete(2, true, &fin).imagen.unwrap();
        assert!(!i.clave);
        assert_eq!(i.datos, [0, 0, 0, 5, 2, 1, 5, 6, 7]);
    }

    #[test]
    fn tras_perder_un_paquete_espera_a_la_siguiente_clave() {
        let (mut r, _) = con_parametros();
        r.paquete(0, true, &[19 << 1, 1, 9]);
        let s = r.paquete(2, true, &[2, 1, 9]);
        assert!(s.falta_clave && s.imagen.is_none());
        assert!(r.paquete(3, true, &[2, 1, 9]).imagen.is_none());
        assert!(r.paquete(2, true, &[2, 1, 9]).imagen.is_none()); // repetido
        let i = r.paquete(4, true, &[19 << 1, 1, 9]).imagen.unwrap();
        assert!(i.clave);
        assert!(r.paquete(5, true, &[2, 1, 9]).imagen.is_some());
    }

    #[test]
    fn no_se_rompe_con_paquetes_malos() {
        let mut r = Receptor::new();
        for c in [&[][..], &[96], &[96, 1, 0, 200, 1], &[98, 1], &[98, 1, 0x41, 1], &[66, 1], &[66, 1, 1]] {
            for fin in [false, true] {
                let sec = r.ultimo.map_or(0, |u| u + 1);
                assert!(r.paquete(sec, fin, c).imagen.is_none());
            }
        }
        for d in [&[][..], &[0x80; 11], &[0x90; 12], &[0xBF; 13], &[0x80, 200, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]] {
            assert!(leer_rtp(d).is_none());
        }
        assert_eq!(leer_rtp(&[0x80, 0xE4, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 7]), Some((258, true, &[7][..])));
    }
}
