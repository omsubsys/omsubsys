# What Herdr mods can read, run and draw

Checked on 2 January 2027 on macOS with Herdr app 0.1.21 and herdr-core (`hc`) 0.1.23.
The question: what does the installed app give an omsubsys development layout to build on, and where are the limits?

Each claim is marked with how it is known:

- **Tested**: run here, either with throwaway `hc` terminals or with `herdr-app check` on probe mods in a scratch app home.
- **Docs**: stated by the installed guide or type files.
- **Source**: read in the tagged source, not run.

Nothing here was tried inside the live window. See [Untested](#untested).

## Short answer

- **Run** long work with `hc run --bg`, not `exec`. Save the output to a log file as well, because terminal history is too short for a build log.
- **Read** worktrees with `git`, agents and terminals from Herdr's live data, and files with `watchFolder`. Tie a terminal to a Change with `hc` labels, and use its folder as the fallback.
- **Draw** with native elements, vector paths and images. Pan and zoom are the mod's own arithmetic. There is no web view, video or chart element.
- **Images** must be reached through the app home and be 16 MiB or less. Give each screenshot a new file name instead of overwriting one.
- **Navigate** with a `stack` node for tabs, `setShared` for the selected Change, and `keys.json` for keys. A bottom terminal drawer can be shown and hidden, but no built-in slide was found for it.
- **Share** a layout as a public repo folder. `herdr-app check` catches load and first-render errors only.

## Corrections to earlier assumptions

| Assumption | Result |
| --- | --- |
| No web view | Confirmed. The guide rules it out, and importing `gpui-webview` fails (**Tested**). The gpui-kit project has an experimental web view, but Herdr does not include it. `"web_view"` and `"video"` in the type file are accessibility role names, not elements. |
| `exec` stops at 10 minutes | Confirmed, with a catch: the default is **30 seconds**. 10 minutes is the most you can ask for. |
| `PathBuilder` draws vector paths | Confirmed. Lines, curves, arcs, polygons, dashes, fills and gradients. |
| No chart element | Confirmed. gpui-kit documents charts in its Rust component library, but `gpui-component` cannot be imported from a mod (**Tested**). Draw charts from paths and boxes. |
| No video element | Confirmed. Animated GIF and WebP do play through `image()` (**Source**). |

## Run

### `exec` and `hc run` compared

| | `exec(cmd, args, options)` | `hc run --bg` |
| --- | --- | --- |
| Time limit | 30 s by default, 600 s at most | None on the program |
| Output | All at once when it ends, up to 8 MiB each for stdout and stderr | Readable while it runs |
| Exit status | `{ code, stdout, stderr }` | `exit_code` from `hc wait` or `hc get` |
| Mod reload | The awaiting task stops, so the result is lost | Unaffected; find it again by label |
| Window closed | Not for long work | Keeps running in herdr-core |
| A person can watch or take over | No | Yes |
| Good for | `git status`, short queries | Builds, trials, suites, agents |

Sources: `herdr.d.ts` (`exec`), guide "The `herdr` module" and "Two programs", `hc --skill` "Slow commands", and [`src/mods.rs`][mods] (`run_blocking`).

When `exec` times out it kills the program it started, not that program's whole process group (**Source**). A script's children may survive. `hc exec` has the same 600 s ceiling (**Docs**), so it is not a way around the limit.

### Recommended pattern

```sh
hc run --bg --json --no-parent --no-notify \
  --label ade.change=<id> --label ade.role=trial --cwd <worktree> \
  -- bash -c 'set -o pipefail; "$@" 2>&1 | tee "$0"' <log file> <command> <args...>
```

The label names are examples. Use `--no-parent` so that the run does not end with whatever started it. `--no-notify` stops `hc` typing notes into a parent agent.

A mod cannot stream a child process: `exec` and `hc()` only return at the end. So to follow a run:

1. Keep the returned address, and store it with `setShared` if it must survive a reload.
2. Watch the log's folder with `watchFolder`, and read its tail. `readTextFile` refuses files over 1 MiB, so use `exec("tail", ...)` for big logs.
3. Wait for the exit with `hc wait <t> --json --timeout <s>` through `exec`, keeping `timeout` above the wait and under 10 minutes. Repeat while `ended` is false.
4. After a reload, find runs again with `hc ls --all --json --label ade.change=<id>`.

### What the tests showed

- **Exit codes:** a program that exited 3 gave `"exit_code":3` from `hc wait --json`, but `hc wait` itself exited 0. Read the field, not the command's own status.
- **Killed runs:** `hc kill` gave `"exit_code":null,"signal":1`. Treat a null exit code as not passed.
- **Early check-in:** `hc run --timeout 1` returned with `"ended":false` and the program carried on to its normal exit.
- **History is short:** with 9,000 short lines printed, a live terminal still held only about the last 2,800. After a 4,000-line program finished, only 1,120 were left. Source sets 5 MB of live history by default and 1,000 lines plus the screen after exit ([`config.rs`][coreconfig], [`api.rs`][coreapi]).
- **A log file fixes that:** the `tee` pattern kept all 5,000 lines and still reported exit code 6.
- **`hc events --json --label k=v`** reported the start, the foreground program and the exit code as they happened. It never ends, so it suits a helper process, not `exec`.

Finished terminals are normally kept for a day, subject to a cap on how many, unless removed sooner (**Source**, [`terminals.rs`][coreterms]). Copy results that count as Evidence somewhere permanent.

## Read

| What | How | Updates itself |
| --- | --- | --- |
| Agents | `agents()`: status, app, space, tab, title, `since` | Yes |
| Live terminals | `terminals()`: address, command, folder, parent, labels | Yes |
| Panes | `panes()`: live folder (`cwd`), git branch, status | Yes |
| Spaces | `spaces()`: name, folder, branch, machine, tabs | Yes |
| Finished terminals | `hc ls --all --json`, then `hc get <t> --json` | No |
| Worktrees | `git worktree list --porcelain` through `exec` | No |
| Changed files | `git status` and `git diff` through `exec` | No; trigger with `watchFolder` |
| Text files | `readTextFile`, up to 1 MiB | No |
| Web APIs | `fetch`, `net`, `websocket` | No |

Sources: `herdr.d.ts`; [`src/hc.rs`][hcrs], which passes only live terminals to mods; and the shipped `worktree` and `changes` mods, which use exactly these `git` calls.

Herdr has no list of worktrees. A space that happens to be a worktree shows up only as a folder and a branch.

`watchFolder(dir)` resolves once with the changed paths, so call it in a loop. On macOS it includes git-ignored folders, so watching a worktree also reports build output. At most 64 folders can be watched at once (**Docs**). With six repos and many worktrees, watch only what is on screen.

### Tying agents and terminals to a Change

Labels are the strongest link. They are set with `hc run --label` or later with `hc label <t> k=v`, and can be filtered with `hc ls --label` and `hc events --label` (**Tested**).

- `hc ls --json` filters by label but **leaves the labels out of its output**. `hc get --json` and `hc events` include them (**Tested**). `terminals()` is documented to include them.
- `hc get` reported the program's real folder in `foreground.cwd` after it changed directory, while `cwd` stayed at the launch folder (**Tested**).
- `herdr.space` and `herdr.tab` labels make a terminal appear in that space or tab (**Docs**). Leave them off for background work.
- An agent's helpers carry its address in `parent`, so they can inherit its Change (**Docs**).

Suggested order: the terminal's own label, then its parent's label, then the worktree that contains its live folder, then unlinked. Agents started by hand have no label, so the folder rule matters.

## Draw

### Vector paths

`PathBuilder.fill()` or `.stroke(width)`, then `window.paint_path(path, colour)`. Coordinates are pixels or percentages of the element's box. A probe mod with a dashed curve and a filled polygon passed `herdr-app check` (**Tested**). The [herdr-blobs][blobs] layout uses the same calls.

A path has no click or hover area of its own in the API. Put transparent boxes over nodes, and work out edge hits in code.

### Animation

Native animation covers **opacity, width, height, left and top** only, through `loop`, `transition` and `spring`. Trying to loop `rotate` was refused (**Tested**). Besides those, `svg(...).spin(ms)` turns an icon and `.frames([...], ms)` steps through text.

Path points cannot be animated natively. To show flow along an edge, move a small dot with `left` and `top`. Do not animate with a timer: each mod redraw redraws the whole window (**Docs**).

### Pan and zoom

There is no zoomable canvas, and `scale` is not a method (**Tested**). The mod keeps its own pan and zoom values and multiplies every position, size and font by them. The inputs are there: `on_scroll_wheel`, `on_pinch`, `on_window_mouse_move` and `on_size_change`.

herdr-blobs does this from 10% to 400%. Its code also handles a trap: pointer positions are in window pixels, while layout sizes follow the app's own zoom, so divide by `settings().zoom`.

### Images

- **Location:** paths are relative to the app home. `..` is refused, and a leading `/` is ignored rather than treated as an absolute path. Symbolic links inside the app home that point elsewhere are followed (**Source**, [`assets.rs`][assets]).
- **Silent failure:** `herdr-app check` passed mods that named missing files, `../` paths and web addresses (**Tested**). Check that the file exists before drawing it.
- **Size:** 16 MiB per file (**Source**). On macOS, textures go up to 16,384 pixels a side (**Source**, [`metal_atlas.rs`][atlas]). Full-size Retina screenshots fit.
- **Memory:** images no longer shown are kept up to 128 MiB or 128 images (**Source**, [`app.rs`][gpuiapp]). A 4K image is about 32 MiB decoded, so show thumbnails as small files and load full size on demand.
- **Fit:** `object_fit` is not available (**Tested**). The underlying default keeps the whole image and its shape.
- **Web images:** the app appears to have no image HTTP client, so an `https://` image should not load (**Source**). Download first.

### When an image changes on disk

Herdr refreshes a changed image only if the change is under `mods/`, `layouts/` or `themes/` (**Source**, [`files.rs`][files]). There are two traps:

- Any changed file inside a mod's folder, pictures included, also reloads that mod.
- Changes made behind a symbolic link are not noticed. A macOS file-event test outside Herdr showed no event for a write through a linked folder (**Tested**, with Node's watcher rather than Herdr's).

So do not overwrite screenshots. Write each to a new name, such as `<run id>-<name>.png`, and point the mod at it. Keep them outside `mods/`, reached by one link in the app home. Herdr has no function to reload an image.

### Charts, video and other windows

- **Charts:** none. Bars are boxes; lines are paths. `Progress` and `Table` exist.
- **Video:** none. Use animated WebP or GIF under 16 MiB, or open the recording in another app with `exec("open", [path])`.
- **Windows:** `openOverlay({ kind: "window" })` floats **inside** the Herdr window. The mod API has no call to open a separate system window or to embed another app's window. A program started by a mod opens its own windows as usual, which suits running the omsubsys window beside Herdr.

## Navigate

- **Tabs in one layout:** a `stack` node shows one child at a time, switched with `layout.select {stack, child}`. Its `header` can be a mod that draws the tabs. Hidden children keep their state, and their timers keep running (**Docs**), so pause polling when a tab is hidden.
- **Terminal drawer:** a block containing `{ "tab": "active" }` can be toggled with `layout.toggle {id}` and resized. The shipped sliding drawer (`floating` with `peek`) works on the **left and right edges only** and opens on hover (**Docs**). No animation was found for `layout.toggle`, so expect it to snap.
- **Shared state:** `setShared(key, value)` is saved to disk and redraws every mod. Use it for small values such as the selected Change. `localStorage` is private to one mod and its props.
- **Keys:** `keys.json` has a `layout:<name>` section, so shortcuts can apply to this layout alone. `<mod>.<command>` is delivered to `nextCommand()`, but **only to copies that are showing**. Put global shortcuts in a mod that is always visible, such as the header.
- **Command palette:** a mod adds entries with `palette` in `mod.json`.

Sources: guide "Layouts", "Floating blocks", "Keys", "Commands" and "Mods"; `herdr.d.ts`.

## Share

**Package.** A folder laid out like the app home: `layouts/<name>.json`, each `mods/<name>/` it needs, `RECIPE.md` and `preview.png`, plus `keys.json` if it has shortcuts. A public GitHub repo with the topic `herdr-layout` is listed in the gallery. One repo can hold several, one folder each (**Docs**).

**Install.** There is no install command. The guide expects the person's agent to read the files, copy them in, merge the keys and switch layout. We could ship our own script. Nothing declares needed programs or a minimum version, so the mod should check for `git`, `hc` and the rest itself.

**Develop.** Linking mod folders from a checkout into the app home loads them, as herdr-blobs does. But because changes behind a link are not noticed, live reload may not work that way. Copying files in on save is the safer plan until this is tried.

**Check and test.**

- `herdr-app check <mod>` loads the mod and describes its first render. It caught unknown methods, unknown modules and bad animation properties (**Tested**).
- It did **not** wait for a 300 ms `exec` to finish, catch missing images, or provide any spaces or terminals (**Tested**). Later states need other tests.
- It runs `init()` for real, including `exec` and file writes, so guard with `checking()`. It also writes `gpui-kit.d.ts` and `jsconfig.json` into the mod folder (**Tested**); ignore both in git.
- `HERDR_APP_HOME=<scratch folder>` lets it run without touching the real setup (**Tested**).
- Plain `node --test` works for logic and for rendering against stand-in elements. The 95 herdr-blobs tests pass this way (**Tested**).
- `herdr-app status` lists load errors, and `herdr-app shot` saves a picture of the window (**Docs**).
- Herdr's isolated test window script is for Linux only (**Source**, [contributor guide][contrib]).

**Trust.** Mods run with the user's full access and no permission prompts (**Docs**, [security notes][security]).

## What this means for the design

1. Every build, trial and suite is a labelled `hc` terminal with a log file.
2. Evidence files are never overwritten, and live outside `mods/`.
3. The System Map is drawn with boxes and paths, with its own pan and zoom.
4. One always-visible header mod owns the tabs, the selected Change and the shortcuts.
5. Recordings are shown as short animated WebP files or opened in another app.

## Untested

These need the live window or a second one:

- How images, paths and animations look and perform, including several 4K screenshots at once.
- Whether an overwritten image refreshes as the source suggests, and whether linked mod folders reload on save.
- Whether a link in the app home to an outside image folder draws correctly. The source and its own tests say it should.
- Calling `hc run` and a repeated `hc wait` from a mod, and finding the run again after a reload. The `hc` side was tested from a shell only.
- Whether labels appear in `terminals()` as documented.
- Tab switching, drawer toggling and key delivery in a new layout.

## Sources

- Installed guide: `~/.config/herdr-app/AGENTS.md`, `herdr.d.ts` and `gpui-kit.d.ts`, all written by app 0.1.21. The guide is also [in the app repo][guide].
- Command help: `herdr-app --skill`, `herdr-app commands`, `hc --skill` and `hc <command> --help`.
- App source at tag `v0.1.21`; core source at tag `v0.1.23`.
- gpui-kit docs: [images](https://gpui-kit.com/docs/image) and [web view](https://gpui-kit.com/docs/webview). These describe the Rust library, which offers more than mods can reach.
- Gallery: [herdr.dev/layouts](https://herdr.dev/layouts) and [herdr.dev/mods](https://herdr.dev/mods).

[guide]: https://github.com/herdrdev/herdr-app/blob/v0.1.21/defaults/AGENTS.md
[mods]: https://github.com/herdrdev/herdr-app/blob/v0.1.21/src/mods.rs
[hcrs]: https://github.com/herdrdev/herdr-app/blob/v0.1.21/src/hc.rs
[files]: https://github.com/herdrdev/herdr-app/blob/v0.1.21/src/files.rs
[assets]: https://github.com/herdrdev/herdr-app/blob/v0.1.21/crates/herdr-shell/src/assets.rs
[gpuiapp]: https://github.com/herdrdev/herdr-app/blob/v0.1.21/vendor/gpui-pre/src/app.rs
[atlas]: https://github.com/herdrdev/herdr-app/blob/v0.1.21/vendor/gpui-pre-apple/src/metal_atlas.rs
[contrib]: https://github.com/herdrdev/herdr-app/blob/v0.1.21/AGENTS.md
[security]: https://github.com/herdrdev/herdr-app/blob/v0.1.21/docs/security.md
[coreconfig]: https://github.com/herdrdev/herdr-core/blob/v0.1.23/crates/herdr-core/src/config.rs
[coreapi]: https://github.com/herdrdev/herdr-core/blob/v0.1.23/crates/herdr-core/src/api.rs
[coreterms]: https://github.com/herdrdev/herdr-core/blob/v0.1.23/crates/herdr-core/src/terminals.rs
[blobs]: https://github.com/scott-the-programmer/herdr-blobs
