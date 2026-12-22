# Cine Marquesina (prototipo)

Página de cine en español: cartelera, ficha con horarios, plano de butacas y reserva.

Es un prototipo: **no se cobra nada** y las películas son inventadas. Las reservas se guardan solo en el navegador en el que las haces; no se envían a ningún servidor.

## Instalar y abrir

Necesitas Node.js 22 (22.12 o posterior), 24, o 26 en adelante. Ejecuta todos los comandos dentro de esta carpeta, `prototypes/cine`.

```sh
npm ci
npm run dev
```

Abre <http://127.0.0.1:4317/>. El servidor ocupa la terminal: detenlo con `Ctrl+C` o abre otra terminal en esta misma carpeta para seguir.

## Probar

Pruebas de las reglas y del almacenamiento:

```sh
npm test
```

Pruebas en un navegador real. Chromium se instala solo la primera vez:

```sh
npx playwright install chromium
npm run test:e2e
```

Las pruebas de navegador compilan el prototipo y arrancan su propio servidor en el puerto 4318, que debe estar libre. No tocan tus reservas.

En Linux, si Chromium no arranca porque faltan bibliotecas del sistema, ejecuta `npx playwright install-deps chromium` (pide permisos de administrador).

## Borrar las reservas de prueba

Con el prototipo abierto, abre las herramientas de desarrollo del navegador (`F12`), escribe esto en la consola y recarga la página:

```js
localStorage.removeItem("cine.reservas.v1")
```

Algunas butacas seguirán ocupadas: son de ejemplo y vienen con cada función.
