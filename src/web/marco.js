'use strict';
// El dispositivo sin marco de ventana: tamaño, botones que aparecen al acercar el ratón y la forma que se recorta.
const Marco = (() => {
  const ARRIBA = 48, ABAJO = 64, LADOS = 10, ANILLO = 5;
  const aparato = document.querySelector('#aparato'), nav = document.querySelector('nav');
  const icono = d => `<svg viewBox="0 0 24 24" aria-hidden="true"><path d="${d}"/></svg>`;
  const barra = document.createElement('header');
  barra.id = 'barra';
  barra.className = 'flota';
  barra.innerHTML = `<b></b><small></small>
    <button id="menos" title="Más pequeño">${icono('M5 12h14')}</button>
    <button id="mas" title="Más grande">${icono('M5 12h14M12 5v14')}</button>
    <button id="otra" title="Abrir otro dispositivo en otra ventana">${icono('M10 21H6a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h7a2 2 0 0 1 2 2v5M17 13v8M13 17h8')}</button>
    <button id="minimizar" title="Minimizar">${icono('M5 18h14')}</button>
    <button id="cerrar" title="Cerrar">${icono('m6 6 12 12M18 6 6 18')}</button>`;
  document.body.prepend(barra);
  const boton = n => barra.querySelector('#' + n);
  if (nav) nav.classList.add('flota');

  let medida = {ancho: 390, alto: 844}, radio = .135, fija = false, encima = false;
  let ventana = {disponible: false, activa: false, lado: null};

  async function pedir(orden) {
    try {
      const r = await fetch('/ventana', orden && {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify(orden)});
      const antes = ventana.activa;
      ventana = await r.json();
      for (const n of ['menos', 'mas', 'minimizar', 'cerrar']) boton(n).hidden = !ventana.activa;
      return ventana.activa !== antes;
    } catch { return false; }
  }

  // El lado largo del dispositivo, sin pasarse de lo que cabe en la pantalla, con sitio para los botones o sin él.
  const cabe_con = botones => {
    const {ancho, alto} = medida;
    return Math.min((screen.availHeight - botones - 2 * ANILLO) / alto, (screen.availWidth - 2 * LADOS - 2 * ANILLO) / ancho) * Math.max(ancho, alto);
  };
  const comodo = () => cabe_con(ARRIBA + ABAJO);
  // En el inicio la barra está siempre a la vista, y encima estorbaría.
  const tope = () => fija ? comodo() : cabe_con(0);
  const lado = () => Math.max(300, Math.min(tope(), ventana.lado ?? Math.min(820, comodo() * .92)));

  function colocar() {
    // Minimizada, la ventana dice que mide casi nada.
    if (innerWidth < 150 || innerHeight < 150) return;
    const {ancho, alto} = medida, reserva = ventana.activa && !fija ? 0 : ARRIBA + ABAJO;
    const cabe = Math.min((innerWidth - 2 * LADOS - 2 * ANILLO) / ancho, (innerHeight - reserva - 2 * ANILLO) / alto);
    const e = ventana.activa ? Math.min(cabe, lado() / Math.max(ancho, alto)) : cabe;
    const w = Math.round(ancho * e), h = Math.round(alto * e);
    // Lo que queda libre se reparte entre los botones de arriba y los de abajo.
    const parte = Math.max(0, Math.min(1, (innerHeight - h - 2 * ANILLO) / (ARRIBA + ABAJO)));
    encima = parte < .9;
    document.body.style.setProperty('--arriba', `${Math.floor(ARRIBA * parte)}px`);
    document.body.style.setProperty('--abajo', `${Math.floor(ABAJO * parte)}px`);
    aparato.style.width = `${w + 2 * ANILLO}px`;
    aparato.style.height = `${h + 2 * ANILLO}px`;
    aparato.style.setProperty('--radio', `${Math.round(Math.min(w, h) * radio)}px`);
    boton('mas').disabled = lado() >= tope() - 1;
    boton('menos').disabled = lado() <= 300;
    recortar();
  }

  function recortar() {
    if (!ventana.activa) return;
    const pieza = (el, r) => { const c = el.getBoundingClientRect(); return [c.x, c.y, c.width, c.height, r ?? c.height / 2]; };
    // Los botones se miden sin la animación, que los desplaza unos píxeles.
    const quieta = el => { const h = el.offsetHeight; return [el.offsetLeft, el.offsetTop, el.offsetWidth, h, h / 2]; };
    const piezas = [pieza(aparato, parseFloat(getComputedStyle(aparato).borderRadius))];
    for (const el of [barra, nav]) if (el && !el.classList.contains('fuera')) piezas.push(quieta(el));
    pedir({t: 'forma', piezas, dentro: [innerWidth, innerHeight], escala: devicePixelRatio});
  }

  // Windows no siempre da a la primera el tamaño pedido, por ejemplo al girar o si la ventana estaba maximizada.
  let pedida = null, intentos = 0;
  const encaja = () => !ventana.activa || !pedida || Math.abs(innerWidth - pedida[0]) <= 2 && Math.abs(innerHeight - pedida[1]) <= 2;
  async function repasar() {
    if (encaja()) { intentos = 0; return; }
    if (++intentos > 4) return;
    await redimensionar();
  }

  let repaso;
  async function redimensionar() {
    if (ventana.activa) {
      const e = lado() / Math.max(medida.ancho, medida.alto);
      const ancho = Math.max(medida.ancho * e + 2 * (LADOS + ANILLO), 2 * LADOS + Math.max(barra.offsetWidth, nav?.offsetWidth ?? 0));
      pedida = [Math.ceil(ancho), Math.min(screen.availHeight, Math.ceil(medida.alto * e + ARRIBA + ABAJO + 2 * ANILLO))];
      await pedir({t: 'tam', ancho: pedida[0], alto: pedida[1], dentro: [innerWidth, innerHeight], escala: devicePixelRatio});
      clearTimeout(repaso);
      repaso = setTimeout(repasar, 400);
    }
    colocar();
  }

  // ---------- Botones que aparecen ----------
  const relojes = new Map();
  function sacar(el) {
    clearTimeout(relojes.get(el));
    relojes.delete(el);
    if (!el.classList.contains('fuera')) return;
    el.classList.remove('fuera');
    recortar();
  }
  function guardar(el, espera = 600) {
    if (relojes.has(el) || el.classList.contains('fuera') || el === barra && fija) return;
    relojes.set(el, setTimeout(() => {
      relojes.delete(el);
      if (el.matches(':hover') || el.contains(document.activeElement) && document.activeElement.matches(':focus-visible')) return;
      el.classList.add('fuera');
      // Primero se desvanecen y después se recorta la ventana.
      setTimeout(recortar, 180);
    }, espera));
  }
  // Encima del dispositivo esperan un instante, para poder deslizar desde el borde sin que se pongan en medio.
  let quieto = null, ultima = 0;
  const olvidar = () => { clearTimeout(quieto?.reloj); quieto = null; };
  function esperar(el) {
    if (quieto?.el === el) return;
    olvidar();
    if (el.classList.contains('fuera')) quieto = {el, reloj: setTimeout(() => { olvidar(); sacar(el); }, 180)};
    else sacar(el);
  }
  addEventListener('pointerdown', e => {
    olvidar();
    // Al usar el dispositivo, los botones que estén encima se quitan de en medio.
    if (encima && aparato.contains(e.target)) for (const el of [barra, nav]) if (el) guardar(el, 0);
  }, true);
  addEventListener('pointermove', e => {
    // Con el dedo puesto se está usando el dispositivo: deslizar desde abajo no debe sacar los botones.
    if (e.buttons) return;
    ultima = e.clientY;
    const c = aparato.getBoundingClientRect();
    // Si salen encima del dispositivo, solo al tocar el borde: si no, taparían lo que se quiere pulsar.
    const zona = encima ? 10 : Math.max(36, Math.min(80, c.height * .09));
    for (const [el, cerca] of [[barra, e.clientY < c.top + zona], [nav, e.clientY > c.bottom - zona]]) {
      if (!el) continue;
      if (!cerca) { if (quieto?.el === el) olvidar(); guardar(el); }
      else if (encima) esperar(el);
      else sacar(el);
    }
  });
  // Un ratón rápido pasa del borde sin parar en él: si sale por arriba o por abajo, es que se buscan los botones.
  document.documentElement.addEventListener('pointerleave', e => {
    olvidar();
    const c = aparato.getBoundingClientRect(), y = [e.clientY, ultima];
    for (const [el, cerca] of [[barra, Math.min(...y) < c.top + 40], [nav, Math.max(...y) > c.bottom - 40]]) {
      if (!el) continue;
      if (cerca && !e.buttons) { sacar(el); guardar(el, 1800); } else guardar(el);
    }
  });
  for (const el of [barra, nav]) el?.addEventListener('focusin', e => { if (e.target.matches(':focus-visible')) sacar(el); });
  for (const el of [barra, nav]) el?.addEventListener('focusout', () => guardar(el));

  // ---------- Barra de arriba ----------
  barra.addEventListener('pointerdown', e => {
    if (e.button !== 0 || e.target.closest('button') || !ventana.activa) return;
    e.preventDefault();
    pedir({t: 'mover'});
  });
  const cambiar = f => async () => {
    const antes = lado(), sitio = comodo();
    let nuevo = Math.max(300, Math.min(tope(), antes * f));
    // Al pasar por el tamaño más grande que deja sitio a los botones, se para en él.
    if ((antes - sitio) * (nuevo - sitio) < 0 && Math.abs(antes - sitio) > 1) nuevo = sitio;
    await pedir({t: 'lado', lado: nuevo});
    redimensionar();
  };
  boton('mas').onclick = cambiar(1.1);
  boton('menos').onclick = cambiar(1 / 1.1);
  boton('minimizar').onclick = () => pedir({t: 'minimizar'});
  boton('cerrar').onclick = () => pedir({t: 'cerrar'});
  boton('otra').onclick = async ev => {
    const b = ev.currentTarget, aviso = document.querySelector('#aviso');
    // La ventana tarda un poco en salir: así no se abren dos por pulsar dos veces.
    b.disabled = true;
    setTimeout(() => { b.disabled = false; }, 3000);
    let texto = 'Abriendo otra ventana…';
    try {
      const r = await fetch('/otra', {method: 'POST'});
      if (!r.ok) texto = (await r.json()).detail;
    } catch { texto = 'La app no responde.'; }
    if (!aviso) return;
    aviso.textContent = texto;
    setTimeout(() => { if (aviso.textContent === texto) aviso.textContent = ''; }, 3000);
  };
  for (const b of document.querySelectorAll('.flota button')) if (b.title) b.setAttribute('aria-label', b.title);

  addEventListener('resize', colocar);
  pedir().then(() => {
    redimensionar();
    // Al empezar se enseñan un momento, para saber que están ahí.
    for (const el of [barra, nav]) if (el) guardar(el, 3000);
  });
  // Si el recorte falla, la app vuelve a la ventana normal y hay que recolocar.
  setInterval(async () => {
    if (await pedir()) return redimensionar();
    repasar();
    // Se repite la forma por si la ventana la ha perdido.
    if (!document.hidden) colocar();
  }, 3000);
  document.addEventListener('visibilitychange', () => { if (!document.hidden) { intentos = 0; redimensionar(); } });

  return {
    /** Proporciones de la pantalla y radio de sus esquinas respecto al lado corto. */
    medir(ancho, alto, r) {
      if (medida.ancho === ancho && medida.alto === alto && radio === r) return;
      medida = {ancho, alto};
      radio = r;
      intentos = 0;
      redimensionar();
    },
    titulo(t, via = '') { barra.querySelector('b').textContent = document.title = t; barra.querySelector('small').textContent = via; },
    /** La barra de arriba siempre a la vista. */
    fijar() { fija = true; boton('otra').hidden = true; sacar(barra); },
    /** Redondeo de cada aparato: los iPhone con botón de inicio no lo tienen, y el del iPad es pequeño. */
    radio(ancho, alto) {
      const p = Math.max(ancho, alto) / Math.min(ancho, alto);
      return p > 1.9 ? .135 : p > 1.6 ? .02 : .035;
    },
  };
})();
