# Safe Merge Order Guide (`#139`–`#281`)

Use this order when landing the open PR stack into `main`:

1. **Unblock CI first:** merge **#273** (`fix/cargo-deny-zbus-zvariant`).
   It clears `RUSTSEC-2026-0740` and `RUSTSEC-2026-0741` in `Cargo.lock` so
   `cargo-deny` turns green across all other open PRs.
2. **Base PRs before stacked PRs:**
   - **#139** (`feat/form-basics-pack`) before its stacked PRs (`#143`, `#147`,
     `#148`, `#149`, `#153`, `#170`, `#173`, `#178`, `#182`, `#186`, `#193`,
     `#197`–`#202`, `#205`–`#207`, `#211`, `#212`, `#216`, `#223`, `#224`,
     `#229`, `#232`).
   - **#140** (`fix/updater-hardening`) before `#154`, `#181`.
   - **#141** (`fix/untrusted-input`) before `#176`.
   - **#142** (`fix/platform-input`) before `#163`.
   - **#144** (`feat/text-styles`) before `#167`.
   - **#146** (`feat/mcp-wait-for`) before `#159` → `#161` → `#168` → `#174` →
     `#183` → `#187` → `#191`.
   - **#245** (`feat/dev-paint-flash-and-profiler`) before **#279**
     (`feat/app-paint-flash-wiring`).
   - **#248** (`feat/core-rich-text-and-ellipsis`) before **#278**
     (`feat/ui-rich-label-wiring`).
3. **Independent PRs against `main`:** `#241`–`#277` and `#280`–`#281` can
   merge in any order.
4. **Conflict note:** `CHANGELOG.md` and `crates/irui-core/src/lib.rs` will
   have simple additive conflicts; keep both sides.
