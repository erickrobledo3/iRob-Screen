// Prepara los iconos: el de Windows (icono.ico), el de la página y el de la pestaña.
// Desde 64 px se usa logo.svg; por debajo, un dibujo más grueso y ajustado al píxel, que es el que se ve en la
// barra de tareas. Necesita Playwright con Chromium: node empaquetar/icono.js
const {chromium} = require('playwright'), fs = require('fs'), path = require('path');
const aqui = f => path.join(__dirname, f);
// Los tamaños de la barra de tareas (24) y del escritorio (32 y 48) con la escala de Windows del 100 % al 300 %.
const TAMANOS = [16, 20, 24, 28, 30, 32, 36, 40, 42, 48, 60, 64, 72, 96, 128, 256];

function pequeno(n) {
  const r = Math.round, trazo = Math.max(2, r(n * .095)), m = trazo / 2;
  const x0 = r(n * .18), y0 = r(n * .13), x1 = x0 + r(n * .44), y1 = n - r(n * .135);
  const X0 = x0 + m, Y0 = y0 + m, X1 = x1 - m, Y1 = y1 - m, R = Math.max(1.5, n * .1);
  const borde = n * .03, cx = r(n * .51 - borde / 2) + borde / 2, cy = n * .47, c = n * .38, esquina = n * .235;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${n}" height="${n}" viewBox="0 0 ${n} ${n}">
<defs><linearGradient id="t" gradientUnits="userSpaceOnUse" x1="0" y1="${y0}" x2="0" y2="${n * .9}"><stop stop-color="#66c6ff"/><stop offset="1" stop-color="#2a84ff"/></linearGradient></defs>
<rect width="${n}" height="${n}" rx="${esquina}"/>
<rect x=".5" y=".5" width="${n - 1}" height="${n - 1}" rx="${esquina - .5}" fill="none" stroke="#fff" stroke-opacity=".22"/>
<path d="M${X1} ${n * .36}V${Y0 + R}a${R} ${R} 0 0 0 ${-R} ${-R}H${X0 + R}a${R} ${R} 0 0 0 ${-R} ${R}V${Y1 - R}a${R} ${R} 0 0 0 ${R} ${R}H${n * .38}" fill="none" stroke="url(#t)" stroke-width="${trazo}" stroke-linecap="${n < 20 ? 'butt' : 'round'}"/>
<path d="M${cx} ${cy}v${c}l${c * .27} ${-c * .25} ${c * .19} ${c * .4} ${c * .2} ${-c * .095} ${-c * .185} ${-c * .39} ${c * .37} ${-c * .03}Z" fill="url(#t)" stroke="url(#t)" stroke-width="${borde}" stroke-linejoin="round"/></svg>`;
}

(async () => {
  const navegador = await chromium.launch(), pagina = await navegador.newPage();
  const logo = fs.readFileSync(aqui('logo.svg'), 'utf8');
  async function dibujar(n) {
    const svg = n < 64 ? pequeno(n) : logo.replace(/width="1024" height="1024"/, `width="${n}" height="${n}"`);
    await pagina.setViewportSize({width: n, height: n});
    await pagina.setContent(`<style>*{margin:0}svg{display:block}</style>${svg}`);
    return pagina.screenshot({omitBackground: true});
  }
  fs.writeFileSync(aqui('logo.png'), await dibujar(1024));
  fs.writeFileSync(aqui('../src/web/icono.png'), await dibujar(256));
  fs.writeFileSync(aqui('../src/web/pestana.png'), await dibujar(32));
  const dibujos = [];
  for (const n of TAMANOS) dibujos.push(await dibujar(n));
  const indice = Buffer.alloc(6 + 16 * TAMANOS.length);
  indice.writeUInt16LE(1, 2);
  indice.writeUInt16LE(TAMANOS.length, 4);
  let lugar = indice.length;
  TAMANOS.forEach((n, i) => {
    const b = 6 + 16 * i;
    indice[b] = indice[b + 1] = n % 256;
    indice.writeUInt16LE(1, b + 4);
    indice.writeUInt16LE(32, b + 6);
    indice.writeUInt32LE(dibujos[i].length, b + 8);
    indice.writeUInt32LE(lugar, b + 12);
    lugar += dibujos[i].length;
  });
  fs.writeFileSync(aqui('icono.ico'), Buffer.concat([indice, ...dibujos]));
  await navegador.close();
})();
