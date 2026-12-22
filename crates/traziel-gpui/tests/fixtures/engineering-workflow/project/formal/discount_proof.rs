// Verus port of the discount rule (I1). Checked only when `verus` is installed.
use vstd::prelude::*;

verus! {

pub fn discount(total: u64, percent: u64) -> (r: u64)
    requires
        percent <= 100,
        total <= 1_000_000_000,
    ensures
        r <= total,
{
    // The product fits in a u64; the solver needs the bound spelled out.
    assert(total * percent <= 1_000_000_000 * 100) by (nonlinear_arith)
        requires
            percent <= 100,
            total <= 1_000_000_000,
    ;
    let off = (total * percent + 50) / 100;
    if off > total { 0 } else { total - off }
}

fn main() {}

} // verus!
