# id_effect_compute

The Compute Fabric for [`id_effect`](https://github.com/Industrial/id_effect), on native targets:
resource-aware admission (`ComputeFabric`, `AdmissionController`), adaptive Rayon parallelism for
bulk operations, and `sysinfo` host telemetry.

From 0.13.1 the Fabric is off by default in `id_effect` (ADR 0017), so a portable build pulls
neither rayon nor sysinfo, and the kernel's bulk operations run serially. Add this crate to turn
the Fabric back on:

```toml
[dependencies]
id_effect_compute = "0.13.1"
```

```rust
use std::sync::Arc;
use id_effect_compute::{ComputeFabric, install_fabric, parallel_if_profitable};

install_fabric(Arc::new(ComputeFabric::memory_cap_max_cpu(1.0)));
let out = parallel_if_profitable(1 << 16, || "serial", || "parallel");
assert_eq!(out, "parallel");
```

`id_effect = { version = "0.13.1", features = ["compute"] }` does the same, and keeps every
`id_effect::compute::*` path from 0.13.0.

The Fabric's code lives in the kernel behind that feature, because it is built on kernel internals
and the kernel's bulk operations call back into it. This crate enables the feature and re-exports
the API. It is native-only.
