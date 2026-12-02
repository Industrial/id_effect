//! `rpc-web-interop-server [--port N] [--url-file PATH] [--ttl-secs N]`: serve the interop
//! procedures on `127.0.0.1:N` (default: an ephemeral port), write `http://127.0.0.1:<port>` to
//! `PATH` once listening (a temporary file renamed into place), and exit on Ctrl-C, SIGTERM or
//! after `--ttl-secs` (default 900), so a crashed harness never leaves it behind.

#[cfg(not(target_arch = "wasm32"))]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
  use std::time::Duration;
  use tokio::signal::unix::{SignalKind, signal};

  let mut port = 0_u16;
  let mut url_file = None;
  let mut ttl = 900_u64;
  let mut args = std::env::args().skip(1);
  while let Some(arg) = args.next() {
    let value = args.next().ok_or(format!("{arg} needs a value"))?;
    match arg.as_str() {
      "--port" => port = value.parse()?,
      "--url-file" => url_file = Some(std::path::PathBuf::from(value)),
      "--ttl-secs" => ttl = value.parse()?,
      other => return Err(format!("unknown argument {other}").into()),
    }
  }
  let addr = rpc_web_interop::server::serve(port).await?;
  let url = format!("http://{addr}");
  if let Some(path) = url_file {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, &url)?;
    std::fs::rename(&tmp, &path)?;
  }
  println!("rpc-web-interop server on {url}");
  let mut term = signal(SignalKind::terminate())?;
  tokio::select! {
    _ = tokio::signal::ctrl_c() => {}
    _ = term.recv() => {}
    () = tokio::time::sleep(Duration::from_secs(ttl)) => {
      eprintln!("rpc-web-interop server: {ttl} s are up");
    }
  }
  Ok(())
}

/// The server is native; the wasm32 test build only needs the target to exist.
#[cfg(target_arch = "wasm32")]
fn main() {}
