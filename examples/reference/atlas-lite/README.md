# Atlas Lite

The reference app of `id_effect_graph` (ADR 0022, ADR 0010 Amendment 10): a small agent-fleet
graph built only through `id_effect_kit` (feature `graph`). It is tier `example` and
`publish = false`.

Hosts run agents, agents open sessions, sessions ask an operator to allow a command. Each event
of the feed is one transaction, valid from when it happened, so the graph answers:

- **what is waiting on me now**: `waiting_on(&graph, "tom")`, open requests addressed to `tom`
  (asked, not decided, the session not ended) with their host, agent and command;
- **what was waiting on me then**: `waiting_on_at(&graph, "tom", Timestamp(2_150))`, the same
  query `as_of` an earlier valid time;
- **how much is open per host**: `open_per_host(&graph)`, an aggregate (`count`) over the same
  rule.

```rust
use atlas_lite::{demo_feed, open, record_all, waiting_on};
use id_effect_kit::id_effect::Exit;

let program = open("atlas-1").flat_map(|atlas| {
  let a = atlas.clone();
  record_all(&atlas, demo_feed()).flat_map(move |()| waiting_on(&a, "tom"))
});
let Exit::Success(waiting) = program.block_on() else { panic!() };
assert_eq!(waiting[0].request, "req-3");
```

## Run

```bash
cargo run -p atlas-lite                 # what waits on tom now and at 2150 ms
cargo run -p atlas-lite -- ops 2400     # another operator, another time
cargo nextest run -p atlas-lite
```
