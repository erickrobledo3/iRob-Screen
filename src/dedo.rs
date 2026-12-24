//! Reparte el movimiento del dedo a 120 posiciones por segundo, que es lo que lee un iPhone.
//!
//! El ratón avisa cuando quiere y la ventana al ritmo del monitor. Tal cual, en cada imagen del dispositivo caería unas
//! veces más recorrido y otras menos, y la lista avanzaría a tirones. Aquí se guarda el camino unos milisegundos y se
//! vuelve a leer a intervalos iguales.

use std::{
    collections::VecDeque,
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};

use tokio::sync::mpsc::Sender;

use crate::emisor::Entrada;

const VECES: u64 = 120;
/// Lo que se promedia cada posición, en milisegundos. El ratón va de píxel en píxel, y al ampliarlo se nota.
const MEDIA: f64 = 6.0;
/// Entre estos límites, la espera es la que haga falta para que haya llegado ya el siguiente punto.
const ESPERA: (f64, f64) = (4.0, 22.0);
/// Con más tiempo sin moverse, estaba parado.
const PARADO: f64 = 25.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Punto {
    ms: f64,
    x: f64,
    y: f64,
}

/// El recorrido de un dedo desde que se pone hasta que se levanta. Los tiempos, en milisegundos: `ms` según la ventana y
/// `ahora` según el programa.
struct Camino {
    puntos: VecDeque<Punto>,
    /// Lo menos que ha tardado un aviso en llegar, con la diferencia entre los dos relojes.
    desfase: f64,
    necesita: VecDeque<f64>,
    espera: f64,
    leido: f64,
    fin: bool,
}

impl Camino {
    fn nuevo(ahora: f64, ms: f64, x: u16, y: u16, espera: f64) -> Self {
        let p = Punto { ms, x: x.into(), y: y.into() };
        Self { puntos: [p].into(), desfase: ahora - ms, necesita: VecDeque::new(), espera, leido: ms, fin: false }
    }

    fn ultimo(&self) -> Punto {
        *self.puntos.back().expect("siempre queda un punto")
    }

    fn llega(&mut self, ahora: f64, ms: f64, x: u16, y: u16, fin: bool) {
        let antes = self.ultimo();
        let ms = ms.max(antes.ms + 0.01);
        self.desfase = self.desfase.min(ahora - ms);
        if ms - antes.ms > PARADO {
            self.puntos.push_back(Punto { ms: ms - 1000.0 / VECES as f64, ..antes });
        } else {
            self.necesita.push_back(ahora - self.desfase - antes.ms);
            if self.necesita.len() > 40 {
                self.necesita.pop_front();
            }
        }
        self.puntos.push_back(Punto { ms, x: x.into(), y: y.into() });
        self.fin |= fin;
    }

    fn en(&self, ms: f64) -> (f64, f64) {
        let i = self.puntos.partition_point(|p| p.ms <= ms);
        let Some(b) = self.puntos.get(i) else { return (self.ultimo().x, self.ultimo().y) };
        let Some(a) = i.checked_sub(1).map(|i| self.puntos[i]) else { return (b.x, b.y) };
        let k = (ms - a.ms) / (b.ms - a.ms);
        (a.x + (b.x - a.x) * k, a.y + (b.y - a.y) * k)
    }

    /// Ya se ha leído todo lo que ha llegado.
    fn al_dia(&self) -> bool {
        self.leido - MEDIA >= self.ultimo().ms
    }

    /// Dónde está el dedo en este paso.
    fn paso(&mut self, ahora: f64) -> (u16, u16) {
        // El segundo peor: un tropiezo suelto no merece ir más tarde.
        let mut n: Vec<f64> = self.necesita.iter().copied().collect();
        n.sort_by(f64::total_cmp);
        if let Some(peor) = n.len().checked_sub(2).map(|i| n[i]) {
            let meta = (peor + 0.5).clamp(ESPERA.0, ESPERA.1);
            // Poco a poco: cambiarla de golpe sería otro tirón.
            self.espera += (meta - self.espera).clamp(-0.15, 0.8);
        }
        self.leido = self.leido.max(ahora - self.desfase - self.espera);
        while self.puntos.len() > 2 && self.puntos[1].ms < self.leido - MEDIA {
            self.puntos.pop_front();
        }
        let (mut x, mut y) = (0.0, 0.0);
        for i in 0..4 {
            let p = self.en(self.leido - MEDIA * f64::from(i) / 3.0);
            x += p.0 / 4.0;
            y += p.1 / 4.0;
        }
        (x.round() as u16, y.round() as u16)
    }
}

/// Espera hasta ese momento. Dormir en Windows es poco fino: el último trozo se espera despierto.
fn hasta(cuando: Instant) {
    if let Some(f) = cuando.checked_duration_since(Instant::now() + Duration::from_micros(1500)) {
        std::thread::sleep(f);
    }
    while Instant::now() < cuando {
        std::hint::spin_loop();
    }
}

/// Un aviso de la ventana y cuándo llegó.
type Aviso = (Instant, Entrada);

/// Trabaja en su propio hilo hasta que se cierra alguno de los dos lados.
pub fn repartir(avisos: &Receiver<Aviso>, salida: &Sender<Aviso>) {
    let mut espera = 8.0;
    let mut siguiente = avisos.recv().ok();
    while let Some((puesto, Entrada::Tocar { x, y, fin, ms })) = siguiente {
        let enviar = |cuando, x, y, fin| salida.blocking_send((cuando, Entrada::Tocar { x, y, fin, ms: None })).is_ok();
        // Ponerlo no espera a nada.
        if !enviar(puesto, x, y, fin) {
            return;
        }
        if fin {
            siguiente = avisos.recv().ok();
            continue;
        }
        let en_ms = |t: Instant| t.saturating_duration_since(puesto).as_secs_f64() * 1000.0;
        let mut camino = Camino::nuevo(0.0, ms.unwrap_or(0.0), x, y, espera);
        let hora = |t: Instant, ms: Option<f64>| ms.unwrap_or_else(|| en_ms(t));
        let mut n = 0;
        siguiente = 'gesto: loop {
            // Quieto y con el dedo puesto no hay nada que mandar.
            if camino.al_dia() && !camino.fin {
                match avisos.recv() {
                    Ok((t, Entrada::Tocar { x, y, fin, ms })) => camino.llega(en_ms(t), hora(t, ms), x, y, fin),
                    _ => return,
                }
                n = (puesto.elapsed().as_nanos() * u128::from(VECES) / 1_000_000_000) as u64;
            }
            n += 1;
            let toca = puesto + Duration::from_nanos(1_000_000_000 * n / VECES);
            hasta(toca);
            loop {
                match avisos.try_recv() {
                    // Otro dedo: el anterior se levanta ya, donde estaba.
                    Ok(nuevo) if camino.fin => {
                        let p = camino.ultimo();
                        if !enviar(nuevo.0, p.x as u16, p.y as u16, true) {
                            return;
                        }
                        break 'gesto Some(nuevo);
                    }
                    Ok((t, Entrada::Tocar { x, y, fin, ms })) => camino.llega(en_ms(t), hora(t, ms), x, y, fin),
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) if camino.fin => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            let (mut x, mut y) = camino.paso(en_ms(toca));
            // Se levanta en marcha, donde se soltó: un frenazo al final le quitaría el impulso.
            let u = camino.ultimo();
            let fin = camino.fin && camino.leido >= u.ms;
            if fin {
                (x, y) = (u.x as u16, u.y as u16);
            }
            if !enviar(toca, x, y, fin) {
                return;
            }
            // Si se atasca la salida, no se recupera a golpes.
            n = n.max((puesto.elapsed().as_nanos() * u128::from(VECES) / 1_000_000_000) as u64);
            if fin {
                espera = camino.espera;
                break avisos.recv().ok();
            }
        };
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    /// Arrastra a 1500 unidades por segundo con avisos cada `cada` ms, y devuelve lo que avanza en cada paso.
    fn pasos(cada: f64, retraso: impl Fn(usize) -> f64) -> Vec<f64> {
        let mut avisos: VecDeque<(f64, f64)> = (1..).map(|i| (i, i as f64 * cada)).take_while(|a| a.1 < 1000.0).map(|(i, t)| (t + retraso(i), t)).collect();
        let mut c = Camino::nuevo(3.0, 0.0, 1000, 1000, 8.0);
        let mut antes = 1000.0;
        let mut v = vec![];
        for n in 1..108 {
            let ahora = f64::from(n) * 1000.0 / 120.0;
            while avisos.front().is_some_and(|a| a.0 <= ahora) {
                let (llega, t) = avisos.pop_front().unwrap();
                c.llega(llega, t, 1000, (1000.0 + t * 15.0) as u16, false);
            }
            let y = f64::from(c.paso(ahora).1);
            v.push(y - antes);
            antes = y;
        }
        v
    }

    #[test]
    fn avanza_parejo_aunque_los_avisos_no_lo_sean() {
        // Un monitor de 180 Hz, uno de 60, y avisos que llegan con hasta 5 ms de desorden.
        for (cada, desorden) in [(5.56, 0.0), (5.56, 5.0), (16.67, 0.0), (4.0, 3.0)] {
            let v = pasos(cada, |i| 3.0 + desorden * (i * 7 % 5) as f64 / 4.0);
            for p in &v[30..] {
                assert!((p - 125.0).abs() < 15.0, "{cada} {desorden}: {v:?}");
            }
        }
    }

    #[test]
    fn un_toque_llega_entero_y_en_orden() {
        let (avisa, avisos) = std::sync::mpsc::channel();
        let (salida, mut sale) = tokio::sync::mpsc::channel(256);
        let hilo = std::thread::spawn(move || repartir(&avisos, &salida));
        let t0 = Instant::now();
        let tocar = |ms: u64, y, fin| {
            hasta(t0 + Duration::from_millis(ms));
            avisa.send((Instant::now(), Entrada::Tocar { x: 5, y, fin, ms: Some(ms as f64 + 500.0) })).unwrap();
        };
        // Dos toques seguidos, y luego un arrastre que se para antes de soltar.
        tocar(0, 100, false);
        tocar(50, 100, true);
        tocar(52, 200, false);
        tocar(110, 200, true);
        tocar(200, 300, false);
        for i in 1..=10 {
            tocar(200 + i * 8, 300 + 10 * i as u16, false);
        }
        tocar(400, 400, true);
        drop(avisa);
        hilo.join().unwrap();
        let mut v = vec![];
        while let Ok((t, Entrada::Tocar { x: 5, y, fin, .. })) = sale.try_recv() {
            v.push((t, y, fin));
        }
        assert!(v.is_sorted_by_key(|p| p.0), "las horas van en orden");
        assert_eq!(v.iter().filter(|p| p.2).map(|p| p.1).collect::<Vec<_>>(), [100, 200, 400]);
        let arrastre: Vec<_> = v.iter().skip_while(|p| p.1 != 300).collect();
        assert!(arrastre.is_sorted_by_key(|p| p.1) && arrastre.len() > 10, "{arrastre:?}");
        let quieto = arrastre.iter().filter(|p| p.1 == 400).count();
        assert!(quieto < 6, "parado no se repite: {quieto}");
        assert!(arrastre.last().unwrap().0 - t0 >= Duration::from_millis(400), "se suelta cuando se suelta");
    }
}
