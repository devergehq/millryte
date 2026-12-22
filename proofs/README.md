# Proofs

Small programs that show the risky parts of [the agreement](../docs/tool-agreement.md) working on a real Mac. They are not
part of the app, and there to be copied from. Each prints one line per check, and fails if any check does.

```
cd proofs
cargo run --bin ports    # parts 1 and 2
cargo run --bin lock     # part 4
cargo run --bin link     # part 7
```

| Proof | Shows | Leaves behind |
|---|---|---|
| `ports` | Both loopback addresses held by the app and handed over. The port is never free, even after a crash. The tools end with the app. A tool refuses an address that is not its to use | Nothing. It uses free ports |
| `lock` | Commands share the lock and an update waits for them. An inherited lock passes and a bare variable does not. SIGKILL frees it. The app hands it to a helper that is not its child. A program that has the store open is found, also when the one who asks gets stuck | Nothing. It uses a temporary folder |
| `link` | Only the signed app gets the link. Five other programs do not. The tool keeps the connection open after its reply, or a link can get lost. macOS ends the rest of a killed app's group | Nothing. It uses temporary launchd jobs with unique names, and removes them |

Lines marked `(control: ...)` break a rule on purpose, to show that the check can fail.

`link` needs a "Developer ID Application" identity in the keychain; `PROOF_SIGN_ID` picks one by its hash. It signs under
identifiers of its own (`proof.millryte.*`), so nothing it makes can pass for the app. It also tries an "Apple
Development" certificate if there is one. It does not use the network.

If macOS does not ask before the key is used, then any program running as you can sign with it, and so pass the check in part
7. See the limits in the agreement.

Last run: macOS 26.7.3, Apple silicon, Rust 1.94. 30, 28 and 12 checks, none failed.

**Not shown here**

- A program that is really stuck in the kernel: none can be made on purpose. In `lock` the one who asks only sleeps.
- A program with no signature at all. Apple silicon does not run one, so "no certificate" is an ad-hoc signature.
- A notarised app started at login through `SMAppService`. The proof uses a plain launchd job, which gets its service the
  same way. The app's own ticket has to check the rest.
- The `.localhost` names in a browser. The design session tested those.
