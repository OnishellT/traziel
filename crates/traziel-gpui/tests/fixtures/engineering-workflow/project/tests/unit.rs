// Built with `rustc --test`; prints libtest output.
fn discount(total_cents: u64, percent: u64) -> u64 {
    total_cents.saturating_sub((total_cents * percent + 50) / 100)
}

#[cfg(test)]
mod tests {
    use super::discount;

    #[test]
    fn ten_percent() {
        assert_eq!(discount(1000, 10), 900);
    }

    #[test]
    fn never_below_zero() {
        assert_eq!(discount(500, 150), 0);
    }

    #[test]
    #[ignore = "long sweep; run with --ignored"]
    fn sweep() {
        for total in 0..100_000 {
            assert!(discount(total, 37) <= total);
        }
    }
}
