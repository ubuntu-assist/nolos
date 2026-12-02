#!/usr/bin/env bash
# The M3 gate (docs/11-roadmap.md): `nolos build --target ts` on every example, through the real
# CLI, then `tsc --strict --noEmit` on what it wrote. `offline.nolos` is left out until M8
# (ADR-0026). Needs `npm ci` in runtime/ts first. Run from the repository root.
set -euo pipefail

OUT=target/examples-ts
rm -rf "$OUT"
mkdir -p "$OUT"
# NodeNext resolves the generated `.js` imports as ES modules.
echo '{ "type": "module" }' > "$OUT/package.json"

cargo build -q -p nolos-cli
# The M3 examples, named one by one (ADR-0038): `nolos build` compiles exactly these, with
# examples/nolos.toml. offline.nolos is left out until M8 (ADR-0026).
examples=(
  examples/cash_out.nolos
  examples/merchant_pay.nolos
  examples/p2p.nolos
  examples/p2p_fr.nolos
  examples/payroll.nolos
  examples/remittance.nolos
  examples/tests.nolos
)
test -f examples/nolos.toml || { echo "examples/nolos.toml is missing" >&2; exit 1; }
# Every example but offline.nolos is in the list, so a new example cannot be left out unnoticed.
for src in examples/*.nolos; do
  case " ${examples[*]} " in
    *" $src "*) ;;
    *) [ "$src" = examples/offline.nolos ] || { echo "$src is not in the list" >&2; exit 1; } ;;
  esac
done
# One package: `tests.nolos` uses the other examples' flows.
echo "nolos build ${examples[*]} --target ts --out $OUT/examples"
target/debug/nolos build "${examples[@]}" --target ts --out "$OUT/examples"
for src in "${examples[@]}"; do
  name=$(basename "$src" .nolos)
  test -f "$OUT/examples/$name.ts" || { echo "no $name.ts was written" >&2; exit 1; }
done
built=${#examples[@]}

echo "tsc --strict --noEmit on $built examples"
(cd runtime/ts && npx tsc -p tsconfig.examples.json --strict --noEmit)
echo "ok"
