# Pending verifier rules

A `.kir` file here breaks a verifier rule that `nolos_ir::verify::DEFERRED` still lists, and
names it in `; expect: rule N (part)`. While the rule is deferred the verifier accepts the file;
once the rule is implemented, the file moves to `tests/ir/verify/` (ADR-0033 decision 16).

No rule is deferred since rule 9's reconciliation-context part (N0603) landed with G4
(ADR-0051), so this folder holds no module. The fuzzer still reads it as a corpus.
