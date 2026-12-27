//! `atlas-lite`: replays the scripted fleet feed into an in-memory graph and prints what is
//! waiting on an operator now and at an earlier time, and the open requests per host.
//!
//! ```bash
//! cargo run -p atlas-lite -- [OPERATOR] [AT_MS]   # default: tom 2150
//! ```

use atlas_lite::{
  AtlasError, demo_feed, open, open_per_host, record_all, waiting_on, waiting_on_at,
};
use id_effect_kit::id_effect::{Effect, Exit};
use id_effect_kit::statement_graph::Timestamp;

type Report = (
  Vec<atlas_lite::Waiting>,
  Vec<atlas_lite::Waiting>,
  Vec<(String, i64)>,
);

fn program(operator: String, at: i64) -> Effect<Report, AtlasError> {
  open("atlas-lite").flat_map(move |atlas| {
    let (a1, a2, a3) = (atlas.clone(), atlas.clone(), atlas.clone());
    record_all(&atlas, demo_feed())
      .flat_map(move |()| waiting_on(&a1, &operator).map(move |now| (now, operator)))
      .flat_map(move |(now, operator)| {
        waiting_on_at(&a2, &operator, Timestamp(at)).map(move |then| (now, then))
      })
      .flat_map(move |(now, then)| open_per_host(&a3).map(move |hosts| (now, then, hosts)))
  })
}

fn main() {
  let mut args = std::env::args().skip(1);
  let operator = args.next().unwrap_or_else(|| "tom".to_owned());
  let at = match args.next().map(|s| s.parse::<i64>()) {
    None => 2_150,
    Some(Ok(at)) => at,
    Some(Err(_)) => {
      eprintln!("usage: atlas-lite [OPERATOR] [AT_MS]");
      std::process::exit(2);
    }
  };
  match program(operator.clone(), at).block_on() {
    Exit::Success((now, then, hosts)) => {
      println!("waiting on {operator} now:");
      for w in now {
        println!("  {} {} {}: {}", w.host, w.agent, w.request, w.command);
      }
      println!("waiting on {operator} at {at} ms:");
      for w in then {
        println!("  {} {} {}: {}", w.host, w.agent, w.request, w.command);
      }
      println!("open requests per host:");
      for (host, n) in hosts {
        println!("  {host}: {n}");
      }
    }
    Exit::Failure(cause) => {
      eprintln!("atlas-lite failed: {cause:?}");
      std::process::exit(1);
    }
  }
}
