export type Route =
  | { screen: "cartelera" }
  | { screen: "pelicula"; movieId: string }
  | { screen: "funcion"; showtimeId: string }
  | { screen: "desconocida" };

export const hrefs = {
  cartelera: "#/",
  pelicula: (movieId: string) => `#/pelicula/${encodeURIComponent(movieId)}`,
  funcion: (showtimeId: string) => `#/funcion/${encodeURIComponent(showtimeId)}`,
};

export function parseHash(hash: string): Route {
  if (hash === "" || hash === "#" || hash === "#/") return { screen: "cartelera" };
  const match = /^#\/(pelicula|funcion)\/([^/]+)\/?$/.exec(hash);
  if (!match) return { screen: "desconocida" };
  let id: string;
  try {
    id = decodeURIComponent(match[2]!);
  } catch {
    return { screen: "desconocida" };
  }
  return match[1] === "pelicula"
    ? { screen: "pelicula", movieId: id }
    : { screen: "funcion", showtimeId: id };
}
