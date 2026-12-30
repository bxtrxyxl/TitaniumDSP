# StudioBundle — agent rules (AGENTS.md / CLAUDE.md)

This file is identical in `AGENTS.md` and `CLAUDE.md`. Any coding agent (OpenCode, Claude Code, Codex, Cursor, …)
opening this repository MUST follow the pipeline below automatically, without asking the user to repeat it.

## 0. Project in one paragraph
Single-file multi-plugin CLAP bundle `StudioBundle.clap` (Rust workspace, `lx-aura` = AURA 0.18.1, Slint UI,
FemtoVG/wgpu) for two authors. Each plugin is an independent rlib crate in `plugins/<author>/<plugin>`,
registered in `crates/bundle-entry`. Shared DSP lives in `crates/dsp-core`; shared Material OLED True Black UI
lives in `crates/ui-oled`. Read `specs/studio-bundle/{spec,plan,tasks}.md` and `STATE.md` before work.
Only `bxtrxyxl` is active now; a second author folder will be added later.

## 1. Start of every task (automatic)
1. Detect the current GitHub user:
   - `git config user.name` (lowercase), and if `gh` is available/authenticated also `gh api user --jq .login`;
   - if they differ, prefer the GitHub login from `gh`; if `gh` is unavailable, use `git config user.name`.
2. Sync the main branch: `git checkout main` then `git pull origin main` (if no remote exists yet, continue locally
   and note it in the report).
3. Create a fresh working branch: `git checkout -b feat/<user>/<short-task>` (or `fix/<user>/<short-task>`).
4. Never work directly on `main`.

## 2. Ownership and forks (hard rule)
- `plugins/<author>/*` belongs to that author only. **Never edit, move or delete files under `plugins/<other_user>/`**,
  even if the user asks to "fix" or "improve" someone else's plugin.
- If the user asks to change another author's plugin, automatically fork it first:
  `pwsh -File scripts/fork-plugin.ps1 -Source plugins/<other>/<plugin> -As <new-name> -Me <your_username>`
  The script copies the crate to `plugins/<your_username>/<new-name>`, renames the crate and CLAP ID
  (`com.<you>.studio.<new-name>`), keeps `forked_from` metadata and adds the FORK badge in the UI footer.
- Do not weaken `.github/CODEOWNERS`, branch protection scripts, or the release workflow unless the task is
  explicitly about repository administration.
- Every plugin metadata (`vendor`) and UI footer MUST show the plugin author and version; forks show `FORK` + origin.

## 3. DSP and real-time rules (hard rule)
- Inside `process()` and anything it calls: **no heap allocation, no `Mutex`/`RwLock`, no file/console I/O,
  no logging, no `unwrap()`/panics**. Allocate buffers in `init`/`reset`.
- Smooth every parameter (AURA `#[param(smooth = "exp(20)")]` / `"linear(...)"` or `dsp-core` smoothers);
  no zipper noise. Use `dsp-core` primitives before writing a new one.
- Nonlinear stages (saturation/distortion/limiter) use 4x/8x oversampling (`dsp_core::Oversampler`).
- Audio ↔ GUI only via lock-free structures (atomics, `rtrb`/`ringbuf`, preallocated buffers).
- Silence auto-bypass: when input is silent, skip heavy DSP and keep state decaying cleanly.
- UI: reuse `crates/ui-oled` components (`@oled` import) — pure black `#000000` background, `#0A0A0A`/`#0E0E0E`
  panels, `1px #1E1E1E` outline (`#333333` active), 6–8 px radius, `#EDEDED` text, `#737373` labels,
  JetBrains Mono for numbers, thin 1.5–2 px arcs/lines, no gradients/shadows, accent `#FFFFFF` by default,
  service colors only where meaningful. No always-running Slint timers/animations.

## 4. Research and reverse-engineering rules
- Before modelling a plugin, measure the installed reference with `tools/analyzer` (VST3 via `pedalboard`)
  and save the snapshot to `tools/analyzer/references/<plugin>.json`.
- Check official documentation/articles for the plugin's controls and known algorithm family; record the source
  URL and date in the plugin's `NOTES.md` or in `docs/reverse-engineering.md`.
- Black-box only: no decompiling/repacking commercial binaries, no copying their UI/assets/presets into the repo.
  Store only our measurements and our code.

## 5. Definition of done for a plugin task
1. Reference measurements saved and compared with the model in unit tests (tolerances documented).
2. `cargo test --workspace` passes.
3. Build the bundle: `cargo build --profile release-plugin -p bundle-entry`, then copy
   `target/release-plugin/studio_bundle.dll` to `StudioBundle.clap` (in `dist/`) and run
   `clap-validator validate dist/StudioBundle.clap` — must pass without errors.
4. Update `specs/studio-bundle/tasks.md` (mark items one by one) and `STATE.md`.
5. Commit with a clear message (`feat(<plugin>): ...`) and open a PR:
   `gh pr create --fill --base main --head feat/<user>/<short-task>` (if `gh` is authenticated and a remote exists;
   otherwise report that the PR could not be opened and give the exact command).

<!-- prsc:start -->
## Скиллы проекта
Стек: Rust workspace + CLAP-плагины (lx-aura 0.18.1) + Slint 1.19.1 (@oled, wgpu/FemtoVG) + realtime DSP
- Rust: ОБЯЗАТЕЛЬНО `rust-router`, затем нужный `m*`; `rust-audio-dsp`; `unsafe-checker`.
- UI: `frontend-design`; локально `.opencode/skills/slint/SKILL.md`.
- AURA: локально `.opencode/skills/lx-aura/SKILL.md`.
<!-- prsc:end -->
