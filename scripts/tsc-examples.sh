#!/usr/bin/env bash
# The M3 gate (docs/11-roadmap.md): `nolos build --target ts` on every example, through the real
# CLI, then `tsc --strict --noEmit` on what it wrote. `offline.nolos` is skipped until M8
# (ADR-0026). Needs `npm ci` in runtime/ts first. Run from the repository root.
set -euo pipefail

OUT=target/examples-ts
rm -rf "$OUT"
mkdir -p "$OUT"
# NodeNext resolves the generated `.js` imports as ES modules.
echo '{ "type": "module" }' > "$OUT/package.json"

cargo build -q -p nolos-cli
examples=()
for src in examples/*.nolos; do
  if [ "$(basename "$src")" = offline.nolos ]; then
    echo "skip $src (M8, ADR-0026)"
    continue
  fi
  examples+=("$src")
done
if [ "${#examples[@]}" -eq 0 ]; then
  echo "no examples to build" >&2
  exit 1
fi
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
