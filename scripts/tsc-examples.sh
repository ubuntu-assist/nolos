#!/usr/bin/env bash
# The M3 gate (docs/11-roadmap.md): `nolos build --target ts` on every example and on the pilot
# package (examples/pilot), through the real CLI, then `tsc --strict --noEmit` on what it wrote. `offline.nolos` is left out until M8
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

# The pilot (docs/pilot-plan.md §2, ADR-0067) is its own package, with its own nolos.toml and
# adapter file: every module in examples/pilot/ is built.
pilot=(examples/pilot/merchant_pay.nolos examples/pilot/p2p.nolos)
test -f examples/pilot/nolos.toml || { echo "examples/pilot/nolos.toml is missing" >&2; exit 1; }
for src in examples/pilot/*.nolos; do
  case " ${pilot[*]} " in
    *" $src "*) ;;
    *) echo "$src is not in the pilot list" >&2; exit 1 ;;
  esac
done
echo "nolos build ${pilot[*]} --target ts --out $OUT/pilot"
target/debug/nolos build "${pilot[@]}" --target ts --out "$OUT/pilot"
for src in "${pilot[@]}"; do
  name=$(basename "$src" .nolos)
  test -f "$OUT/pilot/$name.ts" || { echo "no pilot $name.ts was written" >&2; exit 1; }
done
test -f "$OUT/pilot/rails/mtn_momo.ts" || { echo "no pilot adapter client was written" >&2; exit 1; }
built=$((built + ${#pilot[@]}))

# The pilot's sandbox-only copy in EUR (docs/pilot-readiness.md), never deployed: built the same way.
sandbox=(examples/pilot-sandbox/merchant_pay.nolos examples/pilot-sandbox/p2p.nolos)
for src in examples/pilot-sandbox/*.nolos; do
  case " ${sandbox[*]} " in
    *" $src "*) ;;
    *) echo "$src is not in the pilot-sandbox list" >&2; exit 1 ;;
  esac
done
echo "nolos build ${sandbox[*]} --target ts --out $OUT/pilot-sandbox"
target/debug/nolos build "${sandbox[@]}" --target ts --out "$OUT/pilot-sandbox"
test -f "$OUT/pilot-sandbox/rails/mtn_momo.ts" || { echo "no pilot-sandbox adapter client was written" >&2; exit 1; }
built=$((built + ${#sandbox[@]}))

echo "tsc --strict --noEmit on $built examples"
(cd runtime/ts && npx tsc -p tsconfig.examples.json --strict --noEmit)
echo "ok"
