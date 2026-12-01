//! Turn the Compute Fabric on through `id_effect_compute`, then let a bulk operation pick its
//! parallel path.
//!
//! Run with `cargo run -p id_effect_compute --example compute_fabric`.

use std::sync::Arc;

use id_effect_compute::{ComputeFabric, install_fabric, parallel_if_profitable};

fn main() {
  install_fabric(Arc::new(ComputeFabric::memory_cap_max_cpu(1.0)));
  let items: Vec<u64> = (0..100_000).collect();
  let sum = parallel_if_profitable(
    items.len(),
    || items.iter().sum::<u64>(),
    || items.iter().sum::<u64>(),
  );
  println!("sum = {sum}");
  assert_eq!(sum, 4_999_950_000);
}
