# omsubsys development

Start with `git status --short`. Keep local targets, machine lists, VM disks and
unrelated edits intact. Run `./scripts/agent-setup` once per checkout or after
dependency changes. This fetches locked dependencies and creates the pinned
sibling bridge checkout if absent. Existing bridge edits stay in place.
The pinned revision has no Blood agent, so `./scripts/test-native` needs that
checkout on current x11-bridge `main`, or `OMSUBSYS_TEST_BRIDGE_BINARY`.

## Pick the smallest test that observes the change

| Change | Start here | Evidence |
| --- | --- | --- |
| Model, parsing, guest helpers | `make test-fast` | Offline Rust unit and Python tests |
| Machine management, offline state, catalogue | `make test-ui` | AppKit assertions on a logged-in Mac, temporary profile, fake VM and catalogue |
| Focus, copy, layout, keyboard flow | `./scripts/agent-ui fresh` or `./scripts/agent-ui catalogue` | Interactive omsubsys Lab, separate Dock app, simulated SSH and launches |
| Remote window, input, reconnect, Dock | `./scripts/test-native` | Docker, real SSH to disposable Xvfb, Linux fixture pixels and input |
| VM boot, install, unlock, release menu | Disposable Omarchy guest and release build | Actual guest or release evidence required |

Run `make check` and `make test-fast` before handoff. Add regression coverage
where the behavior lives. CI runs these checks on macOS. Desktop tests share
focus, so run them one at a time. Avoid `make dev` for tests. It installs an
agent on the selected host and restarts the app. Keep live hosts out of
routine development.

## Computer-use handoff

When delegation is authorized, start the lab yourself and give one low-cost
computer-use agent a single short task. Use a fresh context, low reasoning,
and an available economical model such as `gpt-6-luna`. Keep implementation
and review separate. Escalate only reproducible failures or unclear visual
evidence. Without delegation, run the same task directly.

> Use computer use only on omsubsys Lab (dev.omarchy.omsubsys.lab).
> Find Code Editor by keyboard after trying a search with no matches.
> Press Return. Report visible labels, focus, disabled controls, exact actions
> and final status. Stop if the app is unavailable. Leave it open.

For first run, ask the verifier to inspect suggested VM settings, go back,
save SSH alias `studio`, and connect. Only `studio` responds. VM creation
and bridge installation are disabled in the lab. Never enter real credentials.
The lab uses regular activation for accessibility. Production uses a menu
bar accessory. A simulated launch proves selection only.

The foreground script prints its private directory. While it runs, set
`lab` to that exact path in another shell. Use these controls individually.

```sh
printf 'paint.desktop\tPaint\n' >> "${lab:?}/apps.tsv"  # then click Refresh
touch "${lab:?}/offline"                               # wait for next 5s probe
rm "${lab:?}/offline"                                  # wait, then reopen
cat "${lab:?}/target.launch"                           # last desktop ID
touch "${lab:?}/quit"                                  # exit and remove profile
```

Record evidence before quitting. Turn repeatable findings into assertions
in `tests/native/main.rs`. Use `src/machines.rs` for setup and recovery,
`src/launcher.rs` for filtering and selection, `src/ui.rs` for transitions,
and `src/remote.rs` and `src/viewer*.rs` for transport and windows.
