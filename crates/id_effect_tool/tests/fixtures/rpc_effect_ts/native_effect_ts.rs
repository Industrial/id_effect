//! Generate a native Effect RPC group from a Rust service and exercise it over HTTP.
//! The TypeScript client and its type checker run under the same Deno lane as `rpc_gen_ts`.

use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::http::{StatusCode, request::Parts};
use axum::response::IntoResponse;
use id_effect::{DynEnv, Effect, Never, fail, succeed};
use id_effect_axum::route::GuardFuture;
use id_effect_rpc as rpc;
use rpc::contract::Contract;
use rpc::registry::RouteGuard;

use super::{deno, manifest, run_deno};

#[derive(Clone, id_effect::Schema)]
struct Lookup {
  id: i32,
  note: Option<String>,
}

#[derive(Clone, id_effect::Schema)]
struct Price {
  cents: i32,
}

#[derive(Clone, id_effect::Schema)]
struct Product {
  id: i32,
  price: Price,
  note: Option<String>,
}

#[derive(Debug, rpc::RpcErrorUnion)]
enum CatalogError {
  #[rpc(status = 404)]
  NotFound { id: i64 },
}

struct Staff;

impl RouteGuard for Staff {
  fn policy(&self) -> &str {
    "staff"
  }

  fn check<'a>(&'a self, parts: &'a Parts) -> GuardFuture<'a> {
    let staff = parts
      .headers
      .get("x-staff")
      .is_some_and(|value| value == "yes");
    Box::pin(async move {
      if staff {
        Ok(())
      } else {
        Err(StatusCode::FORBIDDEN.into_response())
      }
    })
  }
}

#[rpc::service(version = 1)]
trait Catalog {
  #[query]
  #[public]
  fn product(&self, lookup: Lookup) -> Effect<Product, CatalogError, DynEnv>;

  #[mutation]
  #[guard(Staff)]
  fn restock(&self) -> Effect<(), Never, DynEnv>;
}

#[rpc::service(name = "Catalog", version = 2)]
trait CatalogV2 {
  #[query]
  #[public]
  fn product(&self, lookup: Lookup) -> Effect<String, Never, DynEnv>;
}

struct Store(Arc<AtomicUsize>);

impl Catalog for Store {
  fn product(&self, Lookup { id, note }: Lookup) -> Effect<Product, CatalogError, DynEnv> {
    if id == 1 {
      succeed(Product {
        id,
        price: Price { cents: 100 },
        note,
      })
    } else {
      fail(CatalogError::NotFound { id: id.into() })
    }
  }

  fn restock(&self) -> Effect<(), Never, DynEnv> {
    self.0.fetch_add(1, Ordering::SeqCst);
    succeed(())
  }
}

struct StoreV2;

impl CatalogV2 for StoreV2 {
  fn product(&self, Lookup { id, .. }: Lookup) -> Effect<String, Never, DynEnv> {
    succeed(format!("v2:{id}"))
  }
}

#[test]
fn generated_effect_group_calls_a_live_rust_service() {
  let Some(deno) = deno() else { return };
  let temp = tempfile::tempdir().unwrap();
  let fixture = manifest().join("tests/fixtures/rpc_effect_ts");
  let test_file = temp.path().join("unary.test.ts");
  std::fs::copy(fixture.join("unary.test.ts"), &test_file).unwrap();

  let contract = Contract::new()
    .with_service(CatalogService::contract())
    .with_service(CatalogV2Service::contract());
  let contract_file = temp.path().join("rpc.contract.json");
  std::fs::write(&contract_file, contract.to_json_pretty()).unwrap();
  generate("effect-ts", &contract_file, temp.path());
  generate("ts", &contract_file, &temp.path().join("legacy"));

  let restocks = Arc::new(AtomicUsize::new(0));
  let (runtime, addr) = serve(Store(restocks.clone()));
  let origin = format!("http://{addr}");
  let allow_net = format!("--allow-net={addr}");
  run_deno(
    &deno,
    &[
      "test",
      "--check",
      "--no-config",
      "--no-lock",
      "--no-prompt",
      "--node-modules-dir=none",
      "--import-map",
      fixture.join("imports.json").to_str().unwrap(),
      &allow_net,
      test_file.to_str().unwrap(),
      "--",
      &origin,
    ],
  );
  assert_eq!(restocks.load(Ordering::SeqCst), 1);
  drop(runtime);
}

fn generate(target: &str, contract_file: &Path, out: &Path) {
  let mut stdout = Vec::new();
  let mut stderr = Vec::new();
  let code = id_effect_tool::cli::run(
    [
      "id-effect",
      "rpc",
      "gen",
      target,
      "--contract",
      contract_file.to_str().unwrap(),
      "--out",
      out.to_str().unwrap(),
    ],
    &mut stdout,
    &mut stderr,
  );
  assert_eq!(
    code,
    ExitCode::SUCCESS,
    "{}",
    String::from_utf8_lossy(&stderr)
  );
}

fn serve(store: Store) -> (tokio::runtime::Runtime, SocketAddr) {
  let runtime = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(2)
    .enable_all()
    .build()
    .unwrap();
  let addr = runtime.block_on(async {
    let mut group = CatalogService::group(store);
    CatalogV2Service::register(&mut group, StoreV2);
    let server = rpc::RpcServer::new(group);
    let app = server.mount_default().with_state(DynEnv::new());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
  });
  (runtime, addr)
}
