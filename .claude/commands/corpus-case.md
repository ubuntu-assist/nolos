---
description: Turn a real payment incident into a bug-corpus test
argument-hint: <description of the incident>
---
Incident: $ARGUMENTS
1. Write a minimal Nolos program in `tests/corpus/NN_<slug>.nolos` that reproduces the incident pattern (anonymise names, amounts, operators).
2. Add a header comment: what happened in production, and which code (N####) should reject it.
3. Add the expected diagnostic snapshot. If no existing code catches it, stop and tell me — that is a gap in the language design.
4. Update the bug-corpus list in `docs/10-testing.md`.
