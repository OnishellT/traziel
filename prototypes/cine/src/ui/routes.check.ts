import { expect, test } from "vitest";
import { hrefs, parseHash } from "./routes";

test("reconoce las tres pantallas", () => {
  for (const hash of ["", "#", hrefs.cartelera]) {
    expect(parseHash(hash)).toEqual({ screen: "cartelera" });
  }
  expect(parseHash(hrefs.pelicula("faro-dormido"))).toEqual({
    screen: "pelicula",
    movieId: "faro-dormido",
  });
  expect(parseHash(hrefs.funcion("a_2026-01-02_1600_s1"))).toEqual({
    screen: "funcion",
    showtimeId: "a_2026-01-02_1600_s1",
  });
});

test("cualquier otra ruta es desconocida, también si está mal codificada", () => {
  for (const hash of ["#/otra", "#/pelicula/", "#/pelicula/a/b", "#/funcion/%E0%A4%A", "#pelicula"]) {
    expect(parseHash(hash)).toEqual({ screen: "desconocida" });
  }
});
