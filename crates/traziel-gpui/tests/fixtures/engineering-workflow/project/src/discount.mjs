// Price after a percentage discount, in whole cents. Never below zero.
export function discount(totalCents, percent) {
  const off = Math.round((totalCents * percent) / 100);
  return Math.max(0, totalCents - off);
}
