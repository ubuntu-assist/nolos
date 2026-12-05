#!/usr/bin/env bash
# Nightly soundness alerting (ADR-0059): `fail <log>` opens the issue labelled `nightly`, or
# comments on the one already open, with the seed, the run link and the failing invariant;
# `pass` closes it once a run is green. Needs `gh` with GH_TOKEN, and RUN_URL.
set -euo pipefail

LABEL=nightly
TITLE="Nightly soundness is failing"

open_issue() {
  gh issue list --label "$LABEL" --state open --json number --jq '.[0].number // empty'
}

case "${1:-}" in
  fail)
    log="${2:?the soundness log}"
    seed=$(grep -oE 'soundness: [0-9]+ cases, seed 0x[0-9a-f]+' "$log" | grep -oE '0x[0-9a-f]+' | head -1 || true)
    cases=$(grep -oE 'soundness: [0-9]+ cases' "$log" | grep -oE '[0-9]+' | head -1 || true)
    failed=$(grep -m1 -oE 'Test failed: .*' "$log" | sed 's/^Test failed: //' || true)
    if [ -n "$failed" ]; then
      invariant="${failed%%:*}"
    else
      # No case failed: the build, a regression or the runner did. The log says which.
      invariant="none reported (the suite did not finish; see the run)"
      failed=$(grep -m1 -E 'regressions fail|error(\[|:)|panicked' "$log" || echo "see the run")
    fi
    # The shrunk case, as `--- case` prints it, for a regression file (ADR-0049).
    case_text=$(sed -n '/^--- case/,/^minimal failing input/p' "$log" | head -150 || true)
    body=$(cat <<EOF
**Run:** ${RUN_URL}
**Seed:** \`${seed:-unknown}\` (${cases:-?} cases)
**Invariant:** ${invariant}

\`\`\`
${failed:0:1500}
\`\`\`

Replay: \`PROPTEST_CASES=${cases:-100000} NOLOS_SOUNDNESS_SEED=${seed:-<seed>} cargo test --release -p nolos-sim --test soundness -- --nocapture\`

<details><summary>Shrunk case</summary>

\`\`\`
${case_text:-not printed}
\`\`\`
</details>
EOF
)
    gh label create "$LABEL" --color B60205 --description "Nightly soundness failures (ADR-0059)" 2>/dev/null || true
    n=$(open_issue)
    if [ -n "$n" ]; then
      gh issue comment "$n" --body "$body"
      echo "commented on #$n"
    else
      gh issue create --title "$TITLE" --label "$LABEL" --body "$body"
    fi
    ;;
  pass)
    n=$(open_issue)
    if [ -n "$n" ]; then
      gh issue close "$n" --comment "Nightly is green again: ${RUN_URL}"
      echo "closed #$n"
    else
      echo "no open nightly issue"
    fi
    ;;
  *)
    echo "usage: $0 fail <log> | pass" >&2
    exit 2
    ;;
esac
