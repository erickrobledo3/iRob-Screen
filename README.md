<p align="center"><img src="empaquetar/logo.png" width="112" alt=""></p>
<h1 align="center">iRob Screen</h1>
<p align="center">Mira y maneja tu iPhone o iPad desde Windows, por USB o por Wi-Fi, sin hardware extra.</p>
<p align="center"><a href="https://github.com/erickrobledo3/iRob-Screen/releases/latest"><b>Descargar la última versión</b></a></p>
<p align="center"><img src="docs/inicio.png" width="340" alt="Pantalla de inicio con la lista de dispositivos disponibles"></p>

## Qué necesitas

- Un PC con Windows de 64 bits y Google Chrome, Microsoft Edge, Brave o Vivaldi.
- [iTunes de Apple](https://www.apple.com/itunes/download/win64), que trae el controlador del cable.
- Un iPhone o iPad con iOS o iPadOS 27 o posterior. Las versiones anteriores van [con limitaciones](#versiones-de-ios).
- Un cable USB e internet la primera vez.

## Instalar

1. Descarga el `.zip` de la [última versión](https://github.com/erickrobledo3/iRob-Screen/releases/latest). Haz clic derecho
   sobre él, **Propiedades › Desbloquear**, y extráelo.
2. Abre el instalador. No pide permisos de administrador. Como no lleva firma digital, Windows puede avisar: «Más
   información › Ejecutar de todas formas».
3. Conecta el dispositivo por cable, desbloquéalo y pulsa «Confiar».
4. Sigue los pasos de la ventana. Hay que activar el **Modo de desarrollador** en Ajustes › Privacidad y seguridad. Reduce
   un poco la seguridad del dispositivo: puedes desactivarlo cuando no uses la app.

La app abre el navegador con un perfil aparte, que no toca el tuyo.

## Sin cable

Conecta el dispositivo una vez por USB: la app activa en él la conexión por Wi-Fi para los PC en los que confía. Después
basta con que los dos estén en la misma red. Si no lo encuentra, se puede escribir su dirección IP en la ventana.

## Elegir y parar

Al abrir la app sale la lista de dispositivos disponibles y no se conecta a ninguno hasta que eliges. El botón rojo de abajo
para la transmisión y vuelve a la lista.

## Varios dispositivos a la vez

El botón del teléfono con un «+», arriba, abre otra ventana para elegir otro dispositivo, hasta cuatro. Cada ventana es
independiente: se mueve, se agranda, suena, se para y se cierra por su cuenta, y el teclado escribe en la última que se
tocó. En la lista, los que ya se ven en otra ventana salen como «Ya abierto».

Cada una es otra copia del programa con su propio navegador (`src/varias.rs`). Por USB van mejor que por Wi-Fi.

## Ventana sin marco

Se ve solo el dispositivo, con sus esquinas y su sombra. Los botones salen al acercar el ratón:

- **Abajo:** inicio, apps, bloquear, volumen, Siri, notificaciones, centro de control, girar,
  captura, sonido, fotos y parar.
- **Arriba:** el nombre, del que se arrastra para mover la ventana, y si va por USB o por Wi-Fi; más pequeño, más grande, abrir otro dispositivo,
  minimizar y cerrar. También se cierra con Alt+F4.

Con «más grande» se llega a ocupar todo el alto de la pantalla; entonces los botones salen encima al llevar el ratón al
borde. El tamaño se recuerda. Si el recorte no funcionara en algún navegador, la app usaría sola una ventana normal.

La rueda del ratón y el panel táctil mueven un dedo imaginario: despacio, el contenido avanza lo que giras; rápido o de lado,
se suelta con impulso, para pasar de vídeo o de página.

Las notificaciones y el centro de control salen con sus botones, o arrastrando hacia abajo desde la barra de estado o el
borde negro. Para salir de una app: el botón de inicio, clic derecho, o arrastrar hacia arriba desde el borde de abajo.
Shift y Bloq Mayús funcionan como en Windows.

## Pasar fotos y archivos

- **Del dispositivo a Windows:** el botón de fotos enseña la galería. Arrastra una foto o un vídeo al escritorio o a una
  carpeta, o marca varias con un clic y guárdalas en Descargas. También se puede copiar una imagen en el dispositivo con
  Ctrl+C: sale una miniatura que se arrastra o se pega.
- **De Windows al dispositivo** (iOS 27 o posterior): suelta archivos o texto sobre la pantalla, o cópialos y pulsa Ctrl+V.
  Se pegan donde se esté escribiendo: un chat, una nota, un correo o la app Archivos. Caben 300 MB cada vez.

La app solo lee las fotos. No puede añadirlas a la fototeca: Fotos no admite pegar, y escribir en su carpeta la
estropearía. Las que solo están en iCloud no aparecen hasta que se descargan en el dispositivo.

## Manejo

| En el PC | En el iPhone |
| --- | --- |
| Clic, arrastrar, rueda | Tocar, deslizar, desplazar |
| Clic derecho | Inicio |
| Teclado | Escribe donde esté el cursor; Ctrl hace de Comando |
| Ctrl+C / Ctrl+V | Copia al PC / pega el texto del PC |

## Versiones de iOS

- **iOS 27 o posterior:** directo, con sonido. No instala ninguna app en el dispositivo.
- **iOS 17.4 a 26:** necesita WebDriverAgent, que la propia app ayuda a instalar. Sin sonido. Sin probar en un aparato real.

## Si algo falla

Si se ve a tirones, usa el cable: por Wi-Fi las imágenes llegan a golpes, y la app tiene que esperar un poco para emparejarlas.
Arriba, junto al nombre, dice por dónde va.

El registro está en `%LOCALAPPDATA%\iRobScreen\registro.txt`.

Ahí puede salir el nombre de tus dispositivos: míralo antes de compartirlo.

## Privacidad

La app habla directamente con el dispositivo: la pantalla, las fotos y lo que escribes no salen de tu red. Solo usa internet
para preparar el dispositivo. Descarga de GitHub los archivos de desarrollador de Apple, y WebDriverAgent si hace falta, y
pide a Apple la firma para ese dispositivo.

## Desarrollo

Está hecha en Rust, con [idevice](https://github.com/jkcoxson/idevice) para hablar con el dispositivo.

- `cargo test` pasa las pruebas.
- `empaquetar/crear.sh` crea el instalador desde Linux. Necesita Rust con el destino `x86_64-pc-windows-gnu`, mingw-w64 y
  NSIS.
- `tests/iphone_simulado.py` simula un iPhone para probar la app entera sin tener uno.

## Licencia

El código de iRob Screen tiene licencia [MIT](LICENSE). Las bibliotecas que lleva dentro tienen las suyas: se instalan con la
app, en `Licencias.txt`.

---

Proyecto independiente, sin relación con Apple. iPhone, iPad, iOS e iTunes son marcas de Apple Inc.
