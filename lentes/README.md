# iRob Glasses

Mira y maneja tus lentes Ray-Ban Meta desde el PC. La app va en el iPhone; en el PC basta con el navegador.

```
Lentes ──Bluetooth──▶ iPhone (iRob Glasses) ──tu red Wi-Fi──▶ navegador del PC
```

> Versión 0.1, en pruebas. Está comprobada con los lentes simulados de Meta, todavía no con unos reales.

## Qué hace

Todo empieza apagado y cada función tiene su botón.

| Función | |
|---|---|
| Video en vivo | Tres calidades y de 7 a 30 imágenes por segundo |
| Fotos y grabación | Se guardan en Descargas, en el PC |
| Altavoz | Dice el texto que escribas o reproduce un archivo de audio |
| Micrófono | Se oye en el PC |
| Estado | Batería, temperatura, si los llevas puestos, patillas abiertas |
| Ahorro de batería | Calidad baja, 7 imágenes por segundo y cámara apagada tras un minuto sin que mire ningún PC |
| Transcripción, movimiento y toques | Experimentales: dependen de lo que Meta permita en cada modelo. Los toques requieren su aprobación |

No puede cambiar el sistema de los lentes ni «Hey Meta», ni apagar la luz que avisa de que la cámara está activa.

## Instalar desde Windows, sin Mac

Necesitas un iPhone con iOS 17.2 o posterior, un cable, [iTunes de Apple](https://www.apple.com/itunes/download/win64)
y la app Meta AI con los lentes ya emparejados.

1. En GitHub, abre **Actions › iRob Glasses**, entra en la última ejecución en verde y descarga **iRob-Glasses** al final de
   la página (hay que haber iniciado sesión). Extrae el `.zip`: dentro está `iRob-Glasses.ipa`.
2. Instala el `.ipa` con una herramienta como [Sideloadly](https://sideloadly.io) o [SideStore](https://sidestore.io), que
   lo firma con tu Apple ID. Son programas de terceros: si no quieres darles tu cuenta principal, usa otro Apple ID.
3. En el iPhone: **Ajustes › Privacidad y seguridad › Modo de desarrollador**, y en **General › VPN y gestión de
   dispositivos** confía en tu Apple ID.

Con un Apple ID gratuito la app caduca a los 7 días y hay que instalarla de nuevo.

## Usar

1. En Meta AI, abre los ajustes de tus lentes y activa el **modo de desarrollador**. Si no aparece, toca cinco veces la
   versión en la información de la app. Una actualización de los lentes puede apagarlo.
2. Abre iRob Glasses, pulsa **Conectar mis lentes** y apruébalo en Meta AI.
3. En el PC, conectado a la misma red, escribe en el navegador la dirección que muestra el iPhone y luego el PIN.
4. Pulsa **Iniciar video**. La primera vez hay que aceptar la cámara en Meta AI, en el iPhone.

Deja la app abierta en la pantalla del iPhone mientras la usas.

## Privacidad

- El video va del iPhone al PC por tu red, sin pasar por ningún servidor de este proyecto. El SDK es de Meta y se rige por
  sus condiciones; aquí está desactivado su envío de estadísticas.
- La conexión con el PC no va cifrada. Úsala en tu casa, no en una red pública.
- Quien tenga el PIN puede ver y manejar los lentes. **Cambiar PIN** desconecta a todos.
- Avisa a la gente antes de grabarla.

## Desarrollo

- `ios/`: la app. `ruby proyecto.rb` genera el proyecto de Xcode (necesita la gema `xcodeproj`). El panel del PC es `ios/App/panel/index.html`.
- `ios/Pruebas/`: recorre todo el camino en el simulador con los lentes falsos de Meta.
- `pruebas-panel/prueba.js`: prueba el panel en Chromium (`node prueba.js`; necesita Playwright y ffmpeg).

El video va por Bluetooth clásico a propósito. El Wi-Fi de los lentes es más rápido, pero exige una cuenta de pago de
Apple y saca al iPhone de la red en la que está el PC.
