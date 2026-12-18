<!-- reviewed-through: none (individual findings only) -->
# Lessons from merged work

Write each rule in one short sentence that says what to do next time. Under it, keep only the reason and evidence needed to explain the rule.

Append evidence to an existing rule, correct errors in place, and add a rule only for a different action. Count distinct review dates; after three, move the rule to the relevant guide and link it here.

## Releases

**Prepare the formal version on `main` before branching and advance to the next snapshot only after publication succeeds.**

- After v0.1.20 shipped, [main](https://github.com/apilots/talos/blob/2dd17d138b7436df6836f76f005922156e646ece/talos-rs/Cargo.toml) still declared `0.1.20-SNAPSHOT`. It should have declared `0.1.21-SNAPSHOT`. Seen 1× (2026-12-07).
- The v0.1.20 preparation commit landed only on the release branch. The next Notes generator rejected the missing ancestry. Seen 1× (2026-12-15).

## Local development

**Run development builds with a separate `TALOS_HOME`.**

- Development migration `202612030001` in the daily-use database blocked startup for both the v0.1.20 CLI and Desktop. Seen 1× (2026-12-07).
