# omsubsys development

Start with `git status --short`. Keep local targets, machine lists, VM disks and
unrelated edits intact. Run `./scripts/agent-setup` once per checkout or after
dependency changes. This fetches locked dependencies and creates the pinned
sibling bridge checkout if absent. Existing bridge edits stay in place.
That revision has no Blood agent, so `make dev` needs the checkout on current
x11-bridge `main`.

## Pick the smallest test that observes the change

| Change | Start here | Evidence |
| --- | --- | --- |
| Model, parsing, guest helpers | `make test-fast` | Rust (Windows crates), Python and Blood unit tests |
| Machine management, offline state, catalogue, remote windows, input, reconnect | `make test-ui` (`scripts/test-blood e2e`) | In-process AppKit scenarios on a logged-in Mac, real SSH to a disposable Docker guest |
| Focus, copy, layout, keyboard flow | `./scripts/agent-ui-blood fresh` or `./scripts/agent-ui-blood catalogue` | Interactive omsubsys Lab, separate app, simulated SSH and launches |
| VM boot, install, unlock, Dock and Launch Services, release menu | Disposable Omarchy guest and release build | Actual guest or release evidence required |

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

Record evidence before quitting. Turn repeatable findings into assertions in
`blood/smoke/` or a `*_tests.blood` file. In `blood/client/`, use
`machines*.blood` for setup and recovery, `launcher.blood` for filtering and
selection, `app.blood` for transitions, and `session.blood`, `stream.blood` and
`viewer*.blood` for transport and windows.
