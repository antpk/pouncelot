---
title: "Remote PC editor and in-app pairing"
type: feature
ticket: "7"
created: "2026-12-18"
status: done
hitl_pending: "live pairing against a Sunshine host needs the user's PIN"
---

# Record — Remote PC editor (ticket 7)

- `windowing/src/remote_editor.rs`: editor + worker threads behind a
  `RemoteBackend` trait (status probe, app list, pair, unpair). PIN shown large
  with Cancel and a 120 s timeout; cancel/timeout bump a generation counter and
  drop late results (the blocking `pair()` call finishes in the background).
- App list: dropdown + reorderable "Apps in F3" checklist when paired and
  reachable, free text otherwise. Empty apps list = all apps; the last ticked
  app can't be unticked.
- Unpair is a two-step confirm; `ClientIdentity::forget_host` removes the
  pinned cert. `gamestream_client::probe_host` added.
- `project-x pair` CLI unchanged; no input_forwarder / CH9329 code touched.

Verified: 25 editor unit tests with fake backends, probe_host tests against
the TLS fakes, GPU snapshots (paired, PIN, offline). HITL pending: a real
pairing run against my-server or my-workstation.
