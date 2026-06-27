# Enable Dormant Mutation Operators

## [MUTANTS-GOAL]

The active CLI currently discovers mutations through `src/parser/mod.rs`. The
`MutationOperator` enum in `src/mutation/mod.rs` contains additional concrete
operator variants that are not emitted by that parser. This plan turns those
enum-only capabilities into real, tested mutations without wiring in the older
unused `src/mutators/mod.rs` module wholesale.

The guiding rule is: only enable an operator when the parser can produce a
compile-valid, behavior-meaningful mutation with focused regression coverage.

## [MUTANTS-INVENTORY-ACTIVE]

The active parser already emits:

- Arithmetic: `+ -> -`, `- -> +`, `* -> /`, `/ -> *`, `% -> *`.
- Comparison: `< -> <=`, `< -> >`, `<= -> <`, `<= -> >`, `> -> >=`, `> -> <`,
  `>= -> >`, `>= -> <`, `== -> !=`, `!= -> ==`.
- Logical: `&& -> ||`, `|| -> &&`, `!expr -> expr`.
- Boolean: `true -> false`, `false -> true`.
- Unary increment/decrement polarity: `++ -> --`, `-- -> ++`.
- Null safety: `x ?? y -> x`, `x?.y -> x.y`.
- Control flow: `if (condition) -> if (true)`, `if (condition) -> if (false)`.
- String literals: empty string to `"mutated"` and non-empty string to empty.
- Statement-level side-effect call removal through `MethodCallRemoval`.
- AI-suggested custom replacements when `--ai` is enabled.

## [MUTANTS-INVENTORY-DORMANT]

These concrete enum variants exist but are not emitted by the active parser.

- `ComparisonLtToGte`: `< -> >=`.
- `ComparisonLteToGte`: `<= -> >=`.
- `ComparisonGtToLte`: `> -> <=`.
- `ComparisonGteToLte`: `>= -> <=`.
- `UnaryMinusRemoval`: `-x -> x`.
- `UnaryPlusMinus`: `+x -> -x`; kept defensive because the current Dart grammar
  does not parse unary `+` in valid source.
- `UnaryPreToPost`: `++x -> x++` and likely `--x -> x--`.
- `UnaryPostToPre`: `x++ -> ++x` and likely `x-- -> --x`.
- `AssignmentAddToSub`: `+= -> -=`.
- `AssignmentSubToAdd`: `-= -> +=`.
- `AssignmentMulToDiv`: `*= -> /=`.
- `AssignmentDivToMul`: `/= -> *=`.
- `NullAssertionRemoval`: `x! -> x`.
- `NullCheckToTrue`: `x != null -> true`.
- `NullCheckToFalse`: `x == null -> false`.
- `CollectionEmptyCheck`: `.isEmpty -> .isNotEmpty`.
- `CollectionNotEmptyCheck`: `.isNotEmpty -> .isEmpty`.
- `CollectionAddRemoval`: `.add(...)` statement removal.
- `CollectionFirstToLast`: `.first -> .last`.
- `CollectionLastToFirst`: `.last -> .first`.
- `ControlFlowRemoveElse`: remove an `else` branch.
- `ControlFlowBreakRemoval`: remove `break;`.
- `ControlFlowContinueRemoval`: remove `continue;`.
- `ControlFlowReturnRemoval`: remove `return`.
- `AsyncAwaitRemoval`: remove `await`.
- `AsyncFutureValueToError`: `Future.value(...) -> Future.error(...)`.

## [MUTANTS-INVENTORY-CATEGORY-LABELS]

These enum variants look like category labels or future grouping names, not
specific mutations to emit directly:

- `Arithmetic`, `Comparison`, `Logical`, `Boolean`, `Unary`, `Assignment`,
  `NullSafety`, `String`, `Collection`, `Conditional`, `Return`, `Async`,
  `Literal`, `Bitwise`, `Other`.

Do not add parser code that emits these generic variants as concrete mutants.
If they are retained, they should remain grouping/reporting labels. If we later
remove or rename them, first check report compatibility because statuses and
operators are serialized.

## [MUTANTS-RATIONALE]

Enabling dormant operators improves mutation quality in areas real Dart and
Flutter apps commonly rely on:

- Boundary tests: the missing comparison replacements exercise off-by-one and
  inverted-range behavior that existing comparison mutants do not cover.
- Expression semantics: pre/post increment mutants catch tests that miss
  whether a value is read before or after mutation.
- State updates: compound assignments are common in counters, balances, and
  animation/game state.
- Null safety: bang removal and null-check replacement target Dart-specific
  correctness and crash behavior.
- Collections: `.isEmpty`, `.first`, `.last`, and `.add(...)` are high-signal
  app logic sites.
- Control flow: `else`, `break`, and `continue` removals exercise branch and
  loop semantics.
- Async: `await` and `Future` mutations catch tests that do not assert ordering,
  completion, or error behavior.

The main risk is equivalent or invalid mutants. Each addition should start
conservative, prove compile validity with fixtures, and avoid broad text
replacement where AST shape can tell us whether the mutation is meaningful.

## [MUTANTS-IMPLEMENTATION-ORDER]

Recommended order:

1. Add an operator inventory regression test that makes dormant-vs-active drift
   explicit.
2. Implement low-risk comparison variants.
3. Implement assignment variants.
4. Implement simple null-safety variants: bang removal and null checks.
5. Implement collection access/check variants, then `.add(...)` removal with
   duplicate protection against `MethodCallRemoval`.
6. Implement unary sign and pre/post variants using AST-aware context checks;
   leave `UnaryPlusMinus` non-emitting unless the parser sees valid unary `+`.
7. Implement conservative control-flow removals.
8. Implement conservative async variants.
9. Update operator docs and any `--operators` filtering behavior after the
   active parser supports enough categories to make filtering meaningful.

## [MUTANTS-FIRST-SLICE]

First slice: implement the four missing comparison replacements.

Scope:

- Add parser output for `< -> >=`, `<= -> >=`, `> -> <=`, and `>= -> <=`.
- Add parser unit tests that fail red before implementation by asserting those
  four operators are emitted from a small Dart fixture.
- Add or update an integration mutation test to prove the generated replacement
  text and operator names are present.
- Keep runtime behavior unchanged elsewhere: no runner, report, CLI, or docs
  changes are needed for this slice.

Why this slice first:

- The parser already has `find_comparison_mutations`, so the change is small and
  localized.
- These variants are explicitly represented in the enum and display names.
- The mutations are syntactically safe because they replace one comparison token
  with another.
- Red-green feedback is fast and deterministic.

Red-green sequence:

1. Red: add assertions for `ComparisonLtToGte`, `ComparisonLteToGte`,
   `ComparisonGtToLte`, and `ComparisonGteToLte` in the parser tests. Run the
   focused parser test and confirm it fails.
2. Green: add the missing replacements in `find_comparison_mutations`.
3. Refactor: if the replacement table gets noisy, extract a small helper for
   comparison replacement lists.
4. Verify: run the focused parser test, then `cargo test`, then `make lint`.
   `make test` should be attempted if the local coverage tooling is available.

## [MUTANTS-NEXT-SLICE]

Second slice: assignment mutations.

This should add `assignment_expression` handling for `+=`, `-=`, `*=`, and `/=`.
It should avoid unsupported compound operators until corresponding enum variants
exist. Tests should use real Dart snippets and assert exact `MutationOperator`
variants plus replacement text.

## [MUTANTS-DEFERRED-RISK]

Defer these until the simpler operators are green:

- Pre/post unary changes, because standalone statements may be equivalent.
- Return removal, because removing `return expr;` can produce compile errors in
  non-void functions.
- Async await removal, because removing `await` can cause type mismatches unless
  context is constrained.
- Collection add removal, because it overlaps conceptually with existing
  statement-level method call removal.
