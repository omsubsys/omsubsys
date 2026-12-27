---
name: omsubsys-ux
description: Audit and improve Omarchy Subsystem UX through live macOS computer-use, a delegated implementation pass, and independent verification. Use for first-run VM setup, machine recovery, or daily app search, installation, and launching.
---

# Omarchy Subsystem UX loop

Walk through a user task in the real UI, make one coherent improvement, and repeat the task on the new build.

## Core tasks

| Task prompt | Visible finish |
| --- | --- |
| “Set up Omarchy on this Mac and open your first Linux app.” | Starting with the release app or DMG and an empty machine list, find local setup, use the suggested settings, follow setup progress, and see a working app window. Check that someone with an existing machine can find the SSH route. |
| “Find and open an installed app. Then install another app and open it.” | Reopen omsubsys, confirm the intended machine, find and open an app by keyboard, discover where to install another app, refresh the catalogue, and open the new app. Check the path back from a stopped or unavailable machine. |

## 1. Observe and hand off

1. Use computer-use on macOS. Record the build and starting state. Use an isolated profile for a fresh start and a disposable guest for provisioning or package installation. A running guest can demonstrate search, launch, and the install handoff without package changes. If the AppKit accessory app is missing from computer-use, use a temporary regular-activation bundle with an isolated config and data directory. Record that difference. A dev watcher can restart omsubsys and stop a VM it owns, so plan the after-build guest accordingly.
2. Start from the task prompts above. Record the first plausible action, any hesitation or wrong turn, the actual click or key sequence, and the last visible result. Capture screenshots and accessibility state where possible.
3. Account for every element on each inspected screen. Record its label and position, purpose, visibility in each state, and whether to keep, move, relabel, combine, or remove it. Include window chrome, headings, help, fields and defaults, selection and status cues, main and secondary actions, focus order, loading and errors, and how the user gets back. Prioritize issues that block or misdirect either task.
4. Send an implementation subagent the observations, affected states, one coherent change, and a visible acceptance condition. Relevant entry points are `blood/client/machines.blood` for setup and management, `blood/client/launcher.blood` for the catalogue, and `blood/client/app.blood` for actions and transitions. Keep working AppKit conventions and existing VM and SSH behavior unless the task requires a change.

## 2. Verify and repeat

1. After implementation, delegate to a different subagent. Give it the task prompts and a fresh build before presenting the expected click path. Have it use computer-use, record the observed steps, and test keyboard focus and Return, the existing-machine route, offline recovery, search misses, and Refresh. Check the menu bar and DMG when verifying the release entry point.
2. For first run, check whether the next action is clear with no typing, Docker guidance appears before starting, progress and recovery tell the user what to do, and setup lands in the app catalogue. Check whether Connect appears before SSH can accept it. For daily use, verify that the installation handoff identifies the target, explains guest credentials when relevant, and points back to Refresh. For genuine package-install verification, use the [Omarchy Manual](https://omarchy.org/manual/other-packages/) and confirm the command on the pinned guest. Use a harmless desktop entry in a disposable guest when testing only catalogue refresh.
3. Use `make test-ui` (`blood/smoke/`) for machine-state, layout, and keyboard fixture coverage. Record which results came from live UI, a fixture, or source inspection. A form walkthrough does not establish that a fresh VM booted, and opening Terminal does not establish that an app was installed.
4. Send flow-blocking findings back to the implementation agent and have the verifier repeat the failing task. Report what changed, evidence for each task, and any scenarios the environment prevented you from proving. A missing full-flow check remains open even when the AppKit fixture passes.
