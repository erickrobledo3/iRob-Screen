'use strict';
// Dibuja cada imagen del vídeo en el lienzo sin sacarla de la gráfica. Si no se puede, lo hace con el lienzo corriente.
//
// La imagen puede traer un marco gris alrededor, cuando el dispositivo baja la resolución por ir muy cargado. Buscarlo
// desde JavaScript obliga a copiar la imagen entera a la memoria, así que lo busca la propia gráfica.
const Pintor = (() => {
  const VERTICES = `#version 300 es
precision highp float;
precision highp int;
precision highp sampler2D;
uniform sampler2D imagen;
uniform vec2 tamano, util, destino, lienzo;
uniform float giro;
out vec2 uv;
const int MW = 160;
const int PASOS = 64;
bool gris(float x, float y) {
  vec3 c = textureLod(imagen, vec2(x, y), 0.).rgb;
  return all(lessThan(abs(c - 128. / 255.), vec3(7. / 255.)));
}
bool columna(float x) {
  int n = 0;
  for (int i = 0; i < PASOS; i++) if (gris(x, (float(i) + .5) / float(PASOS))) n++;
  return float(n) < float(PASOS) * .6;
}
bool fila(float y) {
  int n = 0;
  for (int i = 0; i < PASOS; i++) if (gris((float(i) + .5) / float(PASOS), y)) n++;
  return float(n) < float(PASOS) * .6;
}
// x, y, ancho y alto de lo que hay que enseñar, de 0 a 1.
vec4 recorte() {
  vec4 todo = vec4(0., 0., util / tamano);
  int mh = max(1, int(tamano.y * float(MW) / tamano.x + .5));
  vec2 p = 1. / vec2(float(MW), float(mh));
  vec2 b = 1. - 1.5 * p;
  if (!gris(b.x, b.y) || !gris(b.x, .5) || !gris(.5, b.y)) return todo;
  int x0 = 0, x1 = MW - 1, y0 = 0, y1 = mh - 1;
  while (x1 > x0 && !columna((float(x1) + .5) * p.x)) x1--;
  while (x0 < x1 && !columna((float(x0) + .5) * p.x)) x0++;
  while (y1 > y0 && !fila((float(y1) + .5) * p.y)) y1--;
  while (y0 < y1 && !fila((float(y0) + .5) * p.y)) y0++;
  vec2 t = vec2(float(x1 - x0 + 1), float(y1 - y0 + 1)) * p;
  if (t.x < .2 || t.x > .92 || t.y < .2 || t.y > .92) return todo;
  return vec4(vec2(float(x0), float(y0)) * p, t);
}
void main() {
  vec2 esquina = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
  vec4 r = recorte();
  uv = r.xy + esquina * r.zw;
  vec2 q = (esquina - .5) * destino;
  q = vec2(q.x * cos(giro) - q.y * sin(giro), q.x * sin(giro) + q.y * cos(giro));
  gl_Position = vec4(2. * q.x / lienzo.x, -2. * q.y / lienzo.y, 0., 1.);
}`;
  const PUNTOS = `#version 300 es
precision highp float;
uniform highp sampler2D imagen;
in vec2 uv;
out vec4 color;
void main() { color = vec4(texture(imagen, uv).rgb, 1.); }`;

  // ---------- Buscar el marco desde JavaScript ----------
  const muestra = new OffscreenCanvas(1, 1), pincel_muestra = muestra.getContext('2d', {willReadFrequently: true});
  function buscar_marco(f) {
    const w = f.displayWidth, h = f.displayHeight, mw = 160, mh = Math.max(1, Math.round(160 * h / w));
    if (muestra.width !== mw || muestra.height !== mh) { muestra.width = mw; muestra.height = mh; }
    pincel_muestra.drawImage(f, 0, 0, w, h, 0, 0, mw, mh);
    const p = pincel_muestra.getImageData(0, 0, mw, mh).data;
    const gris = (x, y) => { const i = 4 * (y * mw + x); return Math.abs(p[i] - 128) < 7 && Math.abs(p[i + 1] - 128) < 7 && Math.abs(p[i + 2] - 128) < 7; };
    // Salida rápida: el marco siempre toca la esquina inferior derecha.
    if (!gris(mw - 2, mh - 2) || !gris(mw - 2, mh >> 1) || !gris(mw >> 1, mh - 2)) return null;
    const columna = x => { let n = 0; for (let y = 0; y < mh; y++) n += gris(x, y); return n < mh * .6; };
    const fila = y => { let n = 0; for (let x = 0; x < mw; x++) n += gris(x, y); return n < mw * .6; };
    let x0 = 0, x1 = mw - 1, y0 = 0, y1 = mh - 1;
    while (x1 > x0 && !columna(x1)) x1--;
    while (x0 < x1 && !columna(x0)) x0++;
    while (y1 > y0 && !fila(y1)) y1--;
    while (y0 < y1 && !fila(y0)) y0++;
    const a = (x1 - x0 + 1) / mw, b = (y1 - y0 + 1) / mh;
    if (a < .2 || a > .92 || b < .2 || b > .92) return null;
    return {x: x0 / mw * w, y: y0 / mh * h, w: a * w, h: b * h};
  }

  // Sin una gráfica de verdad, el navegador la imita con el procesador y va más lento que el lienzo corriente.
  function hay_grafica() {
    if (Pintor.probar) return true;
    const gl = new OffscreenCanvas(1, 1).getContext('webgl2', {failIfMajorPerformanceCaveat: true});
    if (!gl) return false;
    const ficha = gl.getExtension('WEBGL_debug_renderer_info');
    const nombre = String(gl.getParameter(ficha ? ficha.UNMASKED_RENDERER_WEBGL : gl.RENDERER));
    gl.getExtension('WEBGL_lose_context')?.loseContext();
    return !/swiftshader|basic render|llvmpipe|software/i.test(nombre);
  }

  function con_grafica(lienzo) {
    const gl = hay_grafica() && lienzo.getContext('webgl2', {alpha: false, antialias: false, depth: false, stencil: false});
    if (!gl) return null;
    let lugar;
    const preparar = () => {
      const programa = gl.createProgram();
      for (const [tipo, texto] of [[gl.VERTEX_SHADER, VERTICES], [gl.FRAGMENT_SHADER, PUNTOS]]) {
        const s = gl.createShader(tipo);
        gl.shaderSource(s, texto);
        gl.compileShader(s);
        gl.attachShader(programa, s);
      }
      gl.linkProgram(programa);
      if (!gl.getProgramParameter(programa, gl.LINK_STATUS)) {
        console.warn(gl.getProgramInfoLog(programa), ...gl.getAttachedShaders(programa).map(s => gl.getShaderInfoLog(s)));
        return false;
      }
      gl.useProgram(programa);
      lugar = Object.fromEntries(['tamano', 'util', 'destino', 'lienzo', 'giro'].map(n => [n, gl.getUniformLocation(programa, n)]));
      gl.bindVertexArray(gl.createVertexArray());
      gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
      for (const [que, valor] of [
        [gl.TEXTURE_MIN_FILTER, gl.LINEAR], [gl.TEXTURE_MAG_FILTER, gl.LINEAR],
        [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE],
      ]) gl.texParameteri(gl.TEXTURE_2D, que, valor);
      return true;
    };
    return {gl, preparar, dibujar(f, util, destino, giro) {
      if (gl.isContextLost()) return;
      gl.viewport(0, 0, lienzo.width, lienzo.height);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, f);
      gl.uniform2f(lugar.tamano, f.displayWidth, f.displayHeight);
      gl.uniform2f(lugar.util, ...util);
      gl.uniform2f(lugar.destino, ...destino);
      gl.uniform2f(lugar.lienzo, lienzo.width, lienzo.height);
      gl.uniform1f(lugar.giro, giro * Math.PI / 180);
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    }};
  }

  function con_lienzo(lienzo) {
    const pincel = lienzo.getContext('2d', {alpha: false});
    return (f, util, destino, giro) => {
      const r = buscar_marco(f) ?? {x: 0, y: 0, w: util[0], h: util[1]};
      pincel.setTransform(1, 0, 0, 1, lienzo.width / 2, lienzo.height / 2);
      pincel.rotate(giro * Math.PI / 180);
      pincel.drawImage(f, r.x, r.y, r.w, r.h, -destino[0] / 2, -destino[1] / 2, ...destino);
    };
  }

  // Devuelve el lienzo que queda puesto: si la gráfica falla a medias, el primero ya no vale para dibujar de otro modo.
  function crear(lienzo, repintar) {
    const g = con_grafica(lienzo);
    if (g?.preparar()) {
      lienzo.addEventListener('webglcontextlost', e => e.preventDefault());
      lienzo.addEventListener('webglcontextrestored', () => { if (g.preparar()) repintar(); else location.reload(); });
      return {lienzo, dibujar: g.dibujar, modo: 'gráfica'};
    }
    if (g) { const otro = lienzo.cloneNode(); lienzo.replaceWith(otro); lienzo = otro; }
    return {lienzo, dibujar: con_lienzo(lienzo), modo: 'lienzo'};
  }
  return {crear, buscar_marco, probar: false};
})();
