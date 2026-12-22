import { useSyncExternalStore } from "react";

let navigated = false;
window.addEventListener("hashchange", () => {
  navigated = true;
});
// Cada pantalla nueva empieza en su encabezado, que recibe el foco.
window.history.scrollRestoration = "manual";

/** Falso hasta el primer cambio de ruta: en la carga inicial no se mueve el foco. */
export const hasNavigated = () => navigated;

function subscribe(onChange: () => void) {
  window.addEventListener("hashchange", onChange);
  return () => window.removeEventListener("hashchange", onChange);
}

export const useHash = () => useSyncExternalStore(subscribe, () => window.location.hash);
