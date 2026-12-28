// Prueba el panel en Chromium contra un iPhone simulado que habla el mismo protocolo que Servidor.swift.
// Uso: node prueba.js [carpeta-para-capturas]
const http = require('http'), fs = require('fs'), path = require('path'), assert = require('assert')
const {execFileSync} = require('child_process'), {chromium} = require('playwright')

const pagina = fs.readFileSync(path.join(__dirname, '../ios/App/panel/index.html'))
const jpeg = tono => execFileSync('ffmpeg', ['-v', 'error', '-f', 'lavfi', '-i', `testsrc2=s=504x896,hue=h=${tono}`, '-frames:v', '1', '-f', 'mjpeg', '-'])
const cuadros = [0, 90, 180, 270].map(jpeg)
const estado = {registrado: true, sesion: 'stopped', video: 'stopped', calidad: 'media', fps: 24, movimiento: false, transcripcion: false, toques: false,
  lentes: {nombre: 'Ray-Ban Meta', conexion: 'connected', bateria: 76, cargando: false, puestos: true, abiertos: true, temperatura: 'normal', compatibilidad: 'compatible'}}
const flujos = new Set(), ordenes = []
const difundir = (tipo, datos) => {
  const c = Buffer.alloc(5); c.write(tipo); c.writeUInt32BE(datos.length, 1)
  for (const f of flujos) f.write(Buffer.concat([c, datos]))
}
const json = (tipo, o) => difundir(tipo, Buffer.from(JSON.stringify(o)))
const servidor = http.createServer(async (q, r) => {
  if (q.url === '/') return r.end(pagina)
  if (q.headers['x-pin'] !== '123456') return r.writeHead(401).end('{"ok":false,"error":"PIN incorrecto"}')
  if (q.url === '/flujo') { r.writeHead(200); r.flushHeaders(); flujos.add(r); q.on('close', () => flujos.delete(r)); return json('S', estado) }
  const trozos = []; for await (const t of q) trozos.push(t)
  if (q.url === '/audio') { ordenes.push({accion: 'audio', bytes: Buffer.concat(trozos).length}); return r.end('{"ok":true}') }
  const o = JSON.parse(Buffer.concat(trozos)); ordenes.push(o)
  if (o.accion === 'toques') return r.end('{"ok":false,"error":"Falta la aprobación de Meta"}')
  if (o.accion === 'video') { estado.video = o.activar ? 'streaming' : 'stopped'; estado.sesion = 'started' }
  if (o.accion === 'foto') difundir('P', cuadros[1])
  if (o.accion === 'microfono') { if (o.activar) estado.microfono = 'Ray-Ban Meta'; else delete estado.microfono }
  if (o.accion === 'ahorro') estado.ahorro = o.activar
  if (o.accion === 'movimiento') { estado.movimiento = o.activar; setTimeout(() => json('E', {tipo: 'movimiento', orientacion: [0, 0, Math.SQRT1_2, Math.SQRT1_2]}), 50) }
  json('S', estado); r.end('{"ok":true}')
})
let n = 0
setInterval(() => {
  if (estado.video === 'streaming') difundir('J', cuadros[n++ % 4])
  if (estado.microfono) difundir('A', Buffer.alloc(1280))
}, 40).unref()

servidor.listen(0, '0.0.0.0', async () => {
  const navegador = await chromium.launch()
  try {
    // Una IP que no sea localhost: así es como lo verá el PC, sin las ventajas de un origen seguro.
    const ip = Object.values(require('os').networkInterfaces()).flat().find(i => i.family === 'IPv4' && !i.internal)?.address || '127.0.0.1'
    const p = await navegador.newPage({viewport: {width: 1280, height: 800}, deviceScaleFactor: 1})
    const errores = []; p.on('pageerror', e => errores.push(e.message))
    await p.goto(`http://${ip}:${servidor.address().port}/`)
    console.log('origen', ip, 'seguro:', await p.evaluate(() => isSecureContext))
    await p.fill('#pin', '000000'); await p.click('form button')
    await p.waitForFunction(() => document.getElementById('fallo').textContent === 'PIN incorrecto')
    await p.fill('#pin', '123456'); await p.click('form button')
    await p.waitForSelector('#panel:not([hidden])')
    await p.waitForFunction(() => document.getElementById('datos').textContent.includes('76 %'))
    assert(await p.isDisabled('#foto'))
    await p.click('#video'); await p.waitForSelector('#lienzo:not([hidden])')
    assert.deepEqual(await p.evaluate(() => [lienzo.width, lienzo.height]), [504, 896])
    const [foto] = await Promise.all([p.waitForEvent('download'), p.click('#foto')])
    assert.deepEqual(fs.readFileSync(await foto.path()), cuadros[1])
    await p.click('[data-funcion=microfono]'); await p.waitForFunction(() => estado.microfono && proximo > 0)
    await p.click('#grabar'); await p.waitForTimeout(3000)
    await p.fill('#texto', 'Hola desde el PC'); await p.click('#hablar')
    await p.click('[data-funcion=movimiento]'); await p.waitForFunction(() => $('giro').textContent.includes('Z 90°'))
    await p.click('[data-funcion=ahorro]'); await p.waitForFunction(() => $('calidad').disabled && $('fps').disabled)
    await p.click('[data-funcion=ahorro]'); await p.waitForFunction(() => !$('calidad').disabled)
    await p.click('[data-funcion=toques]'); await p.waitForFunction(() => $('avisos').textContent.includes('aprobación'))
    await p.setInputFiles('#archivo', {name: 'a.mp3', mimeType: 'audio/mpeg', buffer: Buffer.alloc(3e5)})
    await p.waitForFunction(() => $('ritmo').textContent)
    if (process.argv[2]) await p.screenshot({path: path.join(process.argv[2], 'panel.png')})
    const [video] = await Promise.all([p.waitForEvent('download'), p.click('#grabar')])
    const info = execFileSync('ffprobe', ['-v', 'error', '-show_entries', 'stream=codec_type,codec_name,width,height', '-of', 'csv=p=0', await video.path()]).toString()
    console.log('grabación', video.suggestedFilename(), info.trim().replace(/\n/g, ' | '))
    assert(/video/.test(info) && /audio/.test(info) && /504,896/.test(info))
    await p.click('#video'); await p.waitForFunction(() => lienzo.hidden && $('video').textContent === 'Iniciar video')
    for (const f of flujos) f.destroy()
    await p.waitForFunction(() => $('avisos').textContent.includes('Se perdió'))
    await p.waitForFunction(() => estado.registrado, null, {timeout: 8000})
    assert(ordenes.some(o => o.accion === 'hablar' && o.texto === 'Hola desde el PC' && o.idioma === 'es-MX'))
    assert(ordenes.some(o => o.accion === 'audio' && o.bytes === 3e5))
    assert.deepEqual(errores, [])
    await p.setViewportSize({width: 390, height: 800})
    assert(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'desborda en ancho')
    console.log('Panel: todo bien')
  } finally { await navegador.close(); servidor.closeAllConnections(); servidor.close() }
})
