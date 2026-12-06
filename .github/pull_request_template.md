<!--
Fill every section. Delete a section only when the note in it says so.
Style: ASD-STE100 (active voice, one idea per sentence, max 20 words, no semicolons).
Voice: caveman. Answer first. No greeting, recap or closer. Fragments are fine.
Keep every number, path, command and error exact. Never drop "not", "no" or "only".
Check the text: python3 <factory>/baseline/hooks/ste-lint.py <file>
-->

## What

<!-- 1-3 lines. What changes for the user. Example: "Tokens page shows context fill per model." -->

## Why

<!-- 1-2 lines. The problem. Link the ticket below. -->

Closes #
<!-- Closes #N. A ticket in another repo: Refs owner/repo#N. No ticket: delete the line. -->

## Type

<!-- Tick one. The PR title uses the same Conventional Commits type. -->

- [ ] `feat` new feature (minor version)
- [ ] `fix` bug fix (patch version)
- [ ] `docs` docs only
- [ ] `chore` / `ci` / `build` / `test` / `refactor` no user change
- [ ] breaking change (says what breaks and how to move)

## Level

<!-- Severity from triage (S0 docs, S1 tooling, S2 screen, S3 data, S4 exec). The triage comment sets it. Write it if you know it. -->

S

## How tested

<!-- Commands you ran and their result, one per line. CI is the test run: do not paste CI logs. -->

- `command`: result
- New tests fail on the old code: yes / no (why)

## Screens

<!-- Screen change only, else delete this section. Embed 2-4 images of the changed pages: ![80x24 page S](https://...png). Name the sizes and the data (fixture or demo). Never a local file path: nobody else can open it. -->

## Risk

<!-- 1-2 lines. What can break, for whom. How to roll back (revert this PR, or the step). "None" is a valid answer when true. -->

## Release note

<!-- One line a user reads in the release notes: what they get. "None" for no user change. -->

## Follow-ups

<!-- Work left out on purpose, as issue links. "None" when none. -->

## Checklist

- [ ] One ticket. No unrelated change.
- [ ] Tests for new logic. Checks pass locally (hooks ran on push).
- [ ] Docs and schema updated where behaviour changed.
- [ ] No secret, key or token in the diff.
- [ ] Text in this PR passes ste-lint.
