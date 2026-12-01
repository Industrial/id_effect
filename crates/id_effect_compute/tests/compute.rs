//! `id_effect_compute` turns the kernel's `compute` feature on: the Fabric API is reachable, and
//! the kernel's bulk operations take their parallel path for large inputs.

use std::sync::Arc;

use id_effect_compute::{
  ComputeFabric, install_fabric, is_fabric_installed, parallel_if_profitable, should_parallelize,
};

#[test]
fn tiny_inputs_stay_serial() {
  assert!(!should_parallelize(1));
  assert_eq!(
    parallel_if_profitable(1, || "serial", || "parallel"),
    "serial"
  );
}

#[test]
fn an_installed_fabric_parallelizes_large_inputs() {
  install_fabric(Arc::new(ComputeFabric::memory_cap_max_cpu(1.0)));
  assert!(is_fabric_installed());
  assert_eq!(
    parallel_if_profitable(1 << 16, || "serial", || "parallel"),
    "parallel"
  );
}

#[test]
fn the_kernel_feature_is_on_through_this_crate() {
  // `id_effect::compute::ComputeFabric` only exists with the kernel's `compute` feature.
  let fabric: id_effect::compute::ComputeFabric = ComputeFabric::memory_cap_max_cpu(1.0);
  drop(fabric);
}
