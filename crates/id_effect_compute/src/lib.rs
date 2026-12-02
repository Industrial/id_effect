//! # id_effect_compute
//!
//! The Compute Fabric for [`id_effect`], on native targets: resource-aware admission
//! ([`ComputeFabric`], [`AdmissionController`]), adaptive Rayon parallelism for bulk operations
//! ([`should_parallelize`], [`install_parallel`]) and `sysinfo` host telemetry
//! ([`SysinfoTelemetry`]).
//!
//! From 0.13.1 the Fabric is **off by default** in `id_effect` (ADR 0017 §7, Q5): a portable
//! kernel must not pull rayon and sysinfo. Without it, the kernel's bulk operations
//! (`Stream` chunk maps and filters, `Order::sort_with`, `id_effect_fp`'s collection maps) run
//! serially. Depending on this crate turns the Fabric back on for the whole build, and with it
//! the parallel paths of those operations.
//!
//! The kernel's fiber-admission [`Fabric`](id_effect::Fabric) is not part of this crate: it is
//! always built into `id_effect`.
//!
//! ```
//! use std::sync::Arc;
//! use id_effect_compute::{ComputeFabric, install_fabric, is_fabric_installed};
//!
//! install_fabric(Arc::new(ComputeFabric::memory_cap_max_cpu(1.0)));
//! assert!(is_fabric_installed());
//! ```
//!
//! ## Why a re-export
//!
//! The Fabric is built on kernel internals and the kernel's bulk operations call into it, so its
//! code stays in `id_effect` behind the `compute` feature; this crate is the dependency that
//! enables that feature, and the name the API is reached by. `id_effect::compute::*` paths with
//! `features = ["compute"]` keep working unchanged.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

// ADR 0017 §5: a native-only crate refuses wasm targets and names the portable alternative.
#[cfg(target_family = "wasm")]
compile_error!(
  "id_effect_compute is native-only: the Compute Fabric needs OS threads (rayon) and sysinfo. \
   In the browser, leave id_effect's `compute` feature off; `par` then runs serially."
);

pub use id_effect::compute::{
  AdaptiveContext, AdmissionController, AdmissionGuard, Admit, ComputeFabric, CpuSpreadBucket,
  FabricGovernor, FabricJobSpec, FiberPool, MetricMode, MetricPolicy, MockTelemetry,
  RebalanceStrategy, ResourcePolicy, SysinfoTelemetry, TelemetryEngine, TelemetrySnapshot,
  WorkProfile, configure_rayon_threads, current_adaptive_context, ensure_default_fabric,
  ensure_run_context, install_fabric, install_parallel, installed_fabric, is_fabric_installed,
  parallel_if_profitable, refresh_adaptive_context, should_parallelize, uninstall_fabric,
};
