//! Mide la fluidez mientras algo se mueve, para dejarla en el registro.

use std::time::{Duration, Instant};

/// Con la pantalla quieta el iPhone apenas manda imágenes: esos huecos no cuentan.
const QUIETO: Duration = Duration::from_millis(100);
/// Con menos imágenes que estas no se puede decir nada.
const POCAS: usize = 30;

#[derive(Default)]
pub struct Ritmo {
    anterior: Option<(Instant, u32)>,
    huecos: Vec<Duration>,
    /// Lo que pasó entre imágenes según el reloj del iPhone. Sus unidades no están publicadas.
    capturas: Vec<u32>,
    bytes: usize,
    completas: usize,
    pub cortes: usize,
}

impl Ritmo {
    pub fn llego(&mut self, ahora: Instant, marca: u32, bytes: usize, completa: bool) {
        if let Some((antes, m)) = self.anterior.replace((ahora, marca))
            && ahora - antes < QUIETO
        {
            self.huecos.push(ahora - antes);
            self.capturas.push(marca.wrapping_sub(m));
            self.bytes += bytes;
        }
        self.completas += completa as usize;
    }

    /// Lo medido desde la última vez, si ha habido movimiento.
    pub fn resumen(&mut self) -> Option<String> {
        let mut r = std::mem::take(self);
        self.anterior = r.anterior;
        if r.huecos.len() < POCAS {
            return None;
        }
        let total: Duration = r.huecos.iter().sum();
        let segundos = total.as_secs_f32().max(0.001);
        r.huecos.sort_unstable();
        r.capturas.sort_unstable();
        let en = |parte: usize| r.huecos[(r.huecos.len() - 1) * parte / 100].as_secs_f32() * 1000.0;
        Some(format!(
            "{:.0} imágenes/s durante {segundos:.1} s · cada {:.0} ms, 95 % en {:.0}, peor {:.0} · captura cada {} marcas · \
             {:.1} Mb/s · completas {} · cortes {}",
            r.huecos.len() as f32 / segundos,
            en(50),
            en(95),
            en(100),
            r.capturas[r.capturas.len() / 2],
            r.bytes as f32 * 8.0 / 1e6 / segundos,
            r.completas,
            r.cortes,
        ))
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn cuenta_solo_mientras_hay_movimiento() {
        let t0 = Instant::now();
        let mut r = Ritmo::default();
        for i in 0..61u32 {
            r.llego(t0 + Duration::from_millis(20) * i, i * 1500, 25_000, i == 0);
        }
        // Dos segundos quieto no bajan la media.
        r.llego(t0 + Duration::from_millis(3200), 300_000, 1000, false);
        let s = r.resumen().unwrap();
        assert!(s.starts_with("50 imágenes/s durante 1.2 s · cada 20 ms, 95 % en 20, peor 20 · captura cada 1500 marcas"), "{s}");
        assert!(s.contains("10.0 Mb/s · completas 1 · cortes 0"), "{s}");
        assert!(r.resumen().is_none(), "empieza de nuevo");
    }
}
