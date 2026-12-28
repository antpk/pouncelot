# Plan — task e1: CH9329 alpha/Linux-only wording, Incus Windows support

Brief: documentation wording only, README.md and docs/configuration.md, no code.

1. README.md support table: split "SPICE and Incus virtual machines" into two rows;
   Incus on Windows becomes "no", SPICE on Windows stays "not tested".
2. README.md sentence below the table made true: Incus does not work on Windows,
   SPICE is not tested there.
3. README.md CH9329 sentence: alpha and Linux only; keep the "only sends input" sentence.
4. docs/configuration.md `serial_port` row: CH9329 support is alpha, Linux only.
   The kvm section has no lead sentence (just "**`kvm` (per device):**" + table),
   so the row carries the wording.
5. Checked docs/architecture.md and docs/capture-cards.md: CH9329 mentions there
   describe the crate internals, not user-facing support; left unchanged.

Checks: table rows all have 4 columns; `git diff --stat` shows only .md files.
Commit: "docs: CH9329 is alpha and Linux only; Incus does not work on Windows".