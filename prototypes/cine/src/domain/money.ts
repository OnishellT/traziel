export const CURRENCY = "EUR";

const formatter = new Intl.NumberFormat("es-ES", { style: "currency", currency: CURRENCY });

export function formatPrice(cents: number): string {
  return formatter.format(cents / 100);
}
