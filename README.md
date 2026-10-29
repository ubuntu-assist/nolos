# Nolos

**The programming language where a lost transaction won't compile.**

Nolos is a domain-specific programming language for money flows that cross unreliable,
multi-party networks: mobile money operators, USSD gateways, interoperable switches,
banks and offline devices. You write the flow once; the compiler proves that money is never
created, lost or duplicated by program logic, and that every uncertain outcome is handled.
It then generates ordinary TypeScript, Kotlin or Go that plugs into your existing backend.

```nolos
flow p2p(from: Wallet, to: Msisdn, amt: Amount<XAF,0>, key: IdemKey) {
  let hold = from.reserve(amt, expires = 120s)
  match Switch::transfer(hold, to, key) {
    Committed(r) => hold.post(r)
    Aborted(why) => hold.void(why)
    Unknown(p)   => defer reconcile(p, every = 30s, until = hold.expiry) {
      Committed(r) => hold.post(r)
      Aborted(r)   => hold.void(r)
      Timeout      => escalate(hold)
    }
  }
}
```

## Status

Pre-alpha. See `docs/11-roadmap.md`.

## Repository layout

```
nolos/
├── CLAUDE.md            # instructions for AI-assisted development
├── docs/                # specification and design documents
├── crates/              # Rust compiler workspace (created in M0)
├── runtime/             # runtime libraries for generated code (ts, kotlin, go)
├── rails/               # rail adapter definitions (*.rail.nolos)
├── examples/            # canonical programs, compiled in CI
└── tests/               # cross-crate integration and soundness tests
```

## Getting started (once M1 lands)

```bash
cargo run -p nolos-cli -- check examples/p2p.nolos
cargo run -p nolos-cli -- build examples/p2p.nolos --target ts --out out/
```

## License

To be decided (see `docs/13-decisions.md`, ADR-0009).
