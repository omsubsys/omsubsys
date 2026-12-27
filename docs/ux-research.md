# UX research: improving the VM setup and connect workflow

**Scope:** usability improvements for Omarchy Subsystem’s macOS machine-management workflow.

## Current journey and evidence

The README describes creating a VM via **Manage Machines → Create VM → Create & Open**, with defaults intended to work without typing; omsubsys prepares the disk, boots Omarchy, installs the bridge agent, and loads apps. Saved VMs can be started using **Start VM**. The machine details view in `src/machines.rs` includes **Start VM**, **Set up access…**, **Connect**, and **Remove** controls. The supplied screenshot was described as having substantial spacing/alignment problems. These are observations, not usability-test results.

The flow has distinct states users need to understand: VM stopped/running, access not configured/configured, and connection in progress/success/failure. Keep the next useful action apparent, explain prerequisites, and make long operations and failures legible.

## AppKit baseline and revision

The baseline Manage Machines fixture passed on macOS 26.5.1. Before the revision, a stopped VM had both Start VM and Connect. Startup displayed “Preparing the Omarchy runtime…” and “Starting Omarchy…”, then cleared the status when the runtime reported “VM started.” Manual setup sent users to Terminal with “Finish setup in Terminal, then return and click Connect.” Connect displayed “Reading desktop apps from…” before showing an app count or an error. Canceling removal required going back to the list.

The revised screen shows Start VM for a stopped local VM and Connect once the runtime reports it is running. It labels external VMs separately and verifies access only after loading apps successfully. Manual setup remains available when access is unverified and the VM is running or managed externally. A native progress indicator accompanies startup and connection, and the removal confirmation describes disk deletion and makes Cancel the Return action.

The Manage Machines scenario in `blood/smoke/machines.blood` (run by `make test-ui`) checks action order, startup and connection failure through an isolated runtime and local SSH fixture, layout overlap, and keyboard cancellation. Participant measurements, VoiceOver, and first-boot provisioning require separate validation.

## Guidance from primary sources

- Apple’s [Human Interface Guidelines](https://developer.apple.com/design/human-interface-guidelines/) frame macOS interface design around clarity, consistency, and user control. Apply this as a heuristic: use consistent alignment and spacing, concise labels, and make state/action relationships clear. HIG is broad guidance, not evidence that any specific arrangement will test better.
- Apple’s [Progress indicators](https://developer.apple.com/design/human-interface-guidelines/progress-indicators) guidance distinguishes determinate progress from indeterminate work. Use progress feedback for setup/start/connect work when appropriate; avoid suggesting measurable completion if the app cannot estimate it.
- Apple’s [Alerts](https://developer.apple.com/design/human-interface-guidelines/alerts) guidance reserves alerts for important information and consequential decisions. Removing a VM deletes its disk files (README); explicitly state the consequence and provide a clear cancel path before deletion.
- Apple’s [Accessibility](https://developer.apple.com/design/human-interface-guidelines/accessibility) guidance calls for interfaces usable by people with diverse abilities. Preserve keyboard operation, meaningful accessible names, adequate contrast, and avoid conveying VM state by color alone.
- Apple’s AppKit [NSProgressIndicator](https://developer.apple.com/documentation/appkit/nsprogressindicator) documentation provides the native control/API for displaying determinate or indeterminate progress. Prefer native behavior where it fits the existing AppKit interface.

## Prioritized hill-climb experiments

| Priority | Small change to try | Observable signal | Practical validation |
|---|---|---|---|
| P0 | Establish a baseline: label the VM state and access/setup state; record the exact feedback shown for start, setup, and connect. | Task completion, wrong-action rate, time from opening details to successful connection. | Ask 3–5 people unfamiliar with the screen to start and connect a saved VM; observe silently and note hesitation, errors, and questions. Repeat with the revision. |
| P1 | Tighten the details layout into a clear primary action (Connect when ready; Start VM when stopped), with setup presented only when required. Align related actions and use consistent spacing. | Fewer wrong clicks and less time locating the next action; no increase in setup omissions. | A/B or sequential prototype task test; ask participants to narrate what they think is required before acting. |
| P1 | Show concise, state-specific progress/status for startup, access setup, and connection; distinguish actionable failures (e.g. VM not running, SSH unavailable) and provide a next step. | Reduced repeated clicks, fewer abandoned attempts, and better recovery after failure. | Inject or simulate common outcomes; measure successful recovery and whether users can explain the next step. Validate messages against actual error conditions before shipping. |
| P2 | Make removal confirmation explicitly say that the VM disk will be deleted; keep Cancel prominent and avoid making destructive action the default. | Users correctly predict the consequence; accidental-removal rate. | Comprehension check during task test; verify keyboard focus/default action and cancellation. |
| P2 | Audit keyboard/focus order, VoiceOver names, contrast, and non-color state cues in the details screen. | All actions discoverable without a pointer; no unlabeled controls or state ambiguity. | Keyboard-only walkthrough and VoiceOver smoke test on supported macOS. |

## Suggested iterative loop

1. Capture a short baseline with the same task and the same build; record completion, elapsed time, misclicks, and the exact point of confusion.
2. Change one coherent element (hierarchy, status feedback, or destructive confirmation), preserving other conditions.
3. Re-run the task with comparable participants; retain changes only when the signal improves without creating a new failure mode.
4. Validate real VM/SSH failure messages against current runtime behavior. Historical log entries alone are not evidence of a current defect.

Small samples are useful for finding friction, not for proving statistical superiority. Keep notes on build, VM state, and environment so results are comparable.

## Sources

- Apple, [Human Interface Guidelines](https://developer.apple.com/design/human-interface-guidelines/)
- Apple, [Progress indicators](https://developer.apple.com/design/human-interface-guidelines/progress-indicators)
- Apple, [Alerts](https://developer.apple.com/design/human-interface-guidelines/alerts)
- Apple, [Accessibility](https://developer.apple.com/design/human-interface-guidelines/accessibility)
- Apple Developer Documentation, [NSProgressIndicator](https://developer.apple.com/documentation/appkit/nsprogressindicator)
- Repository context: [`README.md`](../README.md), [`blood/client/machines.blood`](../blood/client/machines.blood)
