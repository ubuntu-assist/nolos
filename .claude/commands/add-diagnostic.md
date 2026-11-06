---
description: Add a new compiler error code end to end
argument-hint: <short description of the error>
---
Add a diagnostic for: $ARGUMENTS
1. Pick the next free code in the right range of `docs/09-diagnostics.md` and add a row.
2. Create `docs/diagnostics/N####.md` (why it exists, bad example, fixed example).
3. Emit it from the right compiler phase with a primary span, label and `help`.
4. Add `tests/check/fail/N####_name.nolos` and accept the snapshot with `cargo insta review`.
5. Run the full test suite.
