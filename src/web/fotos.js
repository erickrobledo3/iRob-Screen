'use strict';
// Pasar cosas entre el dispositivo y Windows: su galería, lo que se copia en él y lo que se suelta encima.
const Fotos = (() => {
  const aparato = document.querySelector('#aparato'), nav = document.querySelector('nav');
  const icono = d => `<svg viewBox="0 0 24 24" aria-hidden="true"><path d="${d}"/></svg>`;
  const crear = (tipo, datos = {}, ...dentro) => { const e = Object.assign(document.createElement(tipo), datos); e.append(...dentro); return e; };
  const extension = n => n.split('.').pop().toUpperCase();
  const TIPOS = {JPG: 'image/jpeg', JPEG: 'image/jpeg', PNG: 'image/png', HEIC: 'image/heic', GIF: 'image/gif', WEBP: 'image/webp', MOV: 'video/quicktime', MP4: 'video/mp4', M4V: 'video/mp4'};

  // Al soltarlo fuera, Windows recibe el archivo de verdad: el navegador lo descarga de esta dirección.
  function arrastrable(el, nombre, tipo, ruta, ficha) {
    el.draggable = true;
    el.addEventListener('dragstart', e => {
      e.dataTransfer.effectAllowed = 'copy';
      e.dataTransfer.setData('DownloadURL', `${tipo}:${nombre.replace(/[\\/:*?"<>|]/g, '-')}:${location.origin}${ruta}`);
      const i = el.querySelector('img');
      if (i?.naturalWidth) e.dataTransfer.setDragImage(i, 40, 40);
      arrastrando = true;
      ficha?.();
    });
    el.addEventListener('dragend', () => arrastrando = false);
  }
  let arrastrando = false;

  // ---------- Galería ----------
  const boton = crear('button', {id: 'ver-fotos', title: 'Fotos: arrástralas a Windows', innerHTML: icono('M4 5h16v14H4zM4 16l5-5 4 4 2-2 5 5M15.5 9.5h.01')});
  boton.setAttribute('aria-label', boton.title);
  nav.insertBefore(boton, nav.querySelector('#parar'));
  let panel, lista, pie, marcadas, vuelta = 0;

  function cerrar() { panel?.remove(); panel = null; vuelta++; document.querySelector('#sitio')?.focus({preventScroll: true}); }

  function pintar_pie() {
    if (!marcadas.size) return pie.replaceChildren('Arrastra una al escritorio o a una carpeta. Haz clic para marcar varias.');
    const b = crear('button', {textContent: `Guardar ${marcadas.size === 1 ? 'esta' : marcadas.size} en el PC`});
    b.onclick = async () => {
      b.disabled = true;
      b.textContent = 'Guardando…';
      try {
        const r = await fetch('/fotos/guardar', {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify([...marcadas.keys()])});
        if (!r.ok) throw new Error((await r.json()).detail);
        for (const el of marcadas.values()) el.setAttribute('aria-pressed', false);
        marcadas.clear();
        pie.replaceChildren('Guardado en Descargas, carpeta «iRob Screen».');
      } catch (e) { pintar_pie(); avisar(e.message); }
    };
    pie.replaceChildren(b);
  }

  function ficha(f, llave) {
    const el = crear('button', {className: 'foto', title: f.nombre}, crear('span', {textContent: extension(f.nombre)}));
    el.setAttribute('aria-pressed', false);
    const i = crear('img', {loading: 'lazy', alt: '', src: '/fotos/mini?ruta=' + encodeURIComponent(f.ruta)});
    i.onerror = () => i.remove();
    el.append(i);
    if (f.video) el.append(crear('span', {className: 'video', innerHTML: icono('M8 5v14l11-7z')}));
    arrastrable(el, f.nombre, TIPOS[extension(f.nombre)] ?? 'application/octet-stream',
      `/arrastrar/foto/${encodeURIComponent(f.nombre)}?ruta=${encodeURIComponent(f.ruta)}&llave=${llave}`);
    el.onclick = () => {
      marcadas.has(f.ruta) ? marcadas.delete(f.ruta) : marcadas.set(f.ruta, el);
      el.setAttribute('aria-pressed', marcadas.has(f.ruta));
      pintar_pie();
    };
    return el;
  }

  async function abrir() {
    const esta = ++vuelta;
    marcadas = new Map();
    lista = crear('div', {className: 'lista'});
    pie = crear('footer');
    const x = crear('button', {title: 'Cerrar', innerHTML: icono('m6 6 12 12M18 6 6 18'), onclick: cerrar});
    x.setAttribute('aria-label', 'Cerrar las fotos');
    panel = crear('section', {id: 'fotos', tabIndex: -1}, crear('header', {}, crear('h2', {textContent: 'Fotos'}), x), lista, pie);
    aparato.append(panel);
    panel.focus();
    pintar_pie();
    const espera = crear('p', {className: 'vacio', textContent: 'Leyendo tus fotos…'});
    lista.append(espera);
    let mes = '';
    const leer = async desde => {
      try {
        const r = await fetch('/fotos?desde=' + desde), d = await r.json();
        if (esta !== vuelta) return;
        if (!r.ok) throw new Error(d.detail);
        espera.remove();
        for (const f of d.pagina.fotos) {
          const m = new Date(f.fecha).toLocaleDateString('es', {month: 'long', year: 'numeric'});
          if (m !== mes) lista.append(crear('h3', {textContent: mes = m}));
          lista.append(ficha(f, d.llave));
        }
        if (d.pagina.siguiente != null) {
          const mas = crear('p', {className: 'vacio', textContent: 'Cargando más…'});
          lista.append(mas);
          const o = new IntersectionObserver(([v]) => { if (v.isIntersecting) { o.disconnect(); leer(d.pagina.siguiente).then(() => mas.remove()); } }, {root: lista, rootMargin: '600px'});
          o.observe(mas);
        } else if (!lista.childElementCount) lista.append(crear('p', {className: 'vacio', textContent: 'No hay fotos guardadas en el dispositivo.'}));
      } catch (e) {
        if (esta === vuelta) lista.append(crear('p', {className: 'vacio', textContent: e.message}));
      }
    };
    leer(0);
  }
  // Con las fotos abiertas, el teclado no es para el dispositivo.
  addEventListener('keydown', e => {
    if (!panel) return;
    e.stopImmediatePropagation();
    if (e.key === 'Escape') cerrar();
  }, true);
  boton.onclick = () => panel ? cerrar() : abrir();

  // ---------- Lo que se copia en el dispositivo ----------
  let caja;
  function quitar() { caja?.remove(); caja = null; }
  async function copiado({lista: cosas, llave}) {
    quitar();
    const fila = crear('div', {className: 'cosas'});
    cosas.slice(0, 3).forEach((c, n) => {
      const ruta = `/arrastrar/copiado/${n}/${encodeURIComponent(c.nombre)}?llave=${llave}&v=${Date.now()}`;
      const el = crear('div', {className: 'foto', title: c.nombre}, extension(c.nombre));
      if (/^image\/(jpeg|png|gif|webp)$/.test(c.tipo)) el.append(crear('img', {alt: '', src: ruta}));
      arrastrable(el, c.nombre, c.tipo, ruta);
      fila.append(el);
    });
    const x = crear('button', {className: 'cerrar', title: 'Cerrar', innerHTML: icono('m6 6 12 12M18 6 6 18'), onclick: quitar});
    x.setAttribute('aria-label', 'Cerrar');
    const texto = crear('p', {textContent: 'Arrástralo a Windows.'});
    caja = crear('div', {id: 'copiado'}, fila, texto, x);
    aparato.append(caja);
    // Además queda en el portapapeles del PC, que solo admite PNG.
    const i = cosas.length === 1 && fila.querySelector('img');
    if (!i) return;
    try {
      await i.decode();
      const l = new OffscreenCanvas(i.naturalWidth, i.naturalHeight);
      l.getContext('2d').drawImage(i, 0, 0);
      await navigator.clipboard.write([new ClipboardItem({'image/png': l.convertToBlob({type: 'image/png'})})]);
      texto.textContent = 'Arrástralo a Windows o pégalo con Ctrl+V.';
    } catch (e) { console.warn(e); }
  }

  // ---------- Lo que se suelta encima ----------
  let recibir = null, capa = null;
  const de_fuera = e => !arrastrando && [...e.dataTransfer.types].some(t => t === 'Files' || t === 'text/plain');
  addEventListener('dragover', e => {
    // Sin esto, el navegador abriría el archivo en lugar de la app.
    e.preventDefault();
    e.dataTransfer.dropEffect = recibir && de_fuera(e) ? 'copy' : 'none';
    if (recibir && de_fuera(e) && !capa) {
      capa = crear('div', {id: 'soltar', innerHTML: icono('M12 4v11m-4.5-4.5L12 15l4.5-4.5M5 19h14')});
      capa.append('Suelta para pegarlo donde estás escribiendo');
      aparato.append(capa);
    }
  });
  const sin_capa = () => { capa?.remove(); capa = null; };
  addEventListener('dragleave', e => { if (!e.relatedTarget) sin_capa(); });
  addEventListener('drop', e => {
    e.preventDefault();
    const dentro = recibir && de_fuera(e);
    sin_capa();
    if (!dentro) return;
    const archivos = [...e.dataTransfer.files], texto = e.dataTransfer.getData('text/plain');
    if (archivos.length) enviar(archivos);
    else if (texto) recibir(texto);
  });

  // Los formatos que las apps del iPhone no suelen aceptar van en PNG.
  async function preparar(a) {
    if (!/^image\/(webp|bmp|avif|x-icon|vnd.microsoft.icon)$/.test(a.type)) return a;
    try {
      const m = await createImageBitmap(a), l = new OffscreenCanvas(m.width, m.height);
      l.getContext('2d').drawImage(m, 0, 0);
      return new File([await l.convertToBlob({type: 'image/png'})], a.name.replace(/\.\w+$/, '') + '.png', {type: 'image/png'});
    } catch { return a; }
  }
  async function enviar(archivos) {
    if (panel) cerrar();
    avisar(archivos.length === 1 ? `Enviando ${archivos[0].name}…` : `Enviando ${archivos.length} archivos…`, 300000);
    try {
      const datos = new FormData();
      for (const a of archivos) datos.append('archivo', await preparar(a));
      const r = await fetch('/enviar', {method: 'POST', body: datos});
      if (!r.ok) throw new Error((await r.json()).detail);
    } catch (e) {
      // Una carpeta llega como un archivo que no se puede leer.
      avisar(e instanceof TypeError ? 'No se pudo enviar. Las carpetas hay que comprimirlas antes en un .zip.' : e.message);
    }
  }

  return {copiado, enviar, /** Permite soltar cosas encima; `f` recibe el texto. */ aceptar(f) { recibir = f; }};
})();
