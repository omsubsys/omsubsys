# How a Herdr mod can read Linear and GitHub

Researched 2 January 2027 with Herdr app 0.1.21 and `gh` 2.89.0 on macOS. The
question: how can the ADE, a planned Herdr layout and set of mods, read Linear
issues (and later update them), and read GitHub pull requests and checks?

Each claim is marked **[tested]** (run for this note), **[docs]** (the owner's
documentation says so) or **[inferred]** (follows from the other two, not run).

## Short answer

- **GitHub:** run the signed-in `gh` through `exec`. One GraphQL call can read
  every open pull request with its check runs and commit statuses, for 1 of
  5,000 hourly points. No new secret is needed.
- **Linear:** a personal API key, used against the GraphQL API, looks strongest
  for one person on one computer. It can be limited to read access and to one
  team. Linear documents no general-purpose command-line tool.
- **Secrets:** macOS Keychain, read when needed through `/usr/bin/security`.
- **Updates:** poll. Webhooks for both services need a receiver that a desktop
  mod doesn't have.
- **Contributors:** GitHub works for anyone on the public repos. Linear needs
  workspace membership in every option, so the ADE should work without it.

## What a mod can do

| Fact | Consequence | Basis |
| --- | --- | --- |
| `exec` runs a program with the user's environment, returns exit code, stdout and stderr, allows 8 MiB of output and times out after 30 s by default | `gh`, `curl` and `security` are usable | [docs] `herdr.d.ts`; [tested] all three found, and `gh` and `security` run, from a mod under `herdr-app check` started in a shell |
| `exec` has no stdin option | A secret can't be piped in directly; putting it in arguments shows it to other local processes | [docs] `herdr.d.ts` |
| `fetch` takes request headers, but its typed response has only `status`, `ok`, `url`, `text()` and `json()` | A mod can send `Authorization`, but can't count on reading `ETag`, `Retry-After` or the rate limit headers | [docs] `gpui-kit.d.ts` |
| `net` and `websocket` only connect outwards; nothing listens | A mod can't receive a webhook or an OAuth loopback redirect without a helper program | [docs] `gpui-kit.d.ts` |
| `cx.timer` keeps running while the window is hidden | Check `window()?.visible` and pause polling | [docs] Herdr `AGENTS.md` |
| Mod state and `shared.json` are stored under Herdr's config folder | Never put a secret in `localStorage` or shared state | [docs] Herdr `AGENTS.md` |

"Herdr docs" are the `AGENTS.md`, `herdr.d.ts` and `gpui-kit.d.ts` files that the
app writes to its config folder for the installed version.

## Linear

### Ways in

| Option | Permissions | Requests per hour | Setup | Main trade-off |
| --- | --- | --- | --- | --- |
| Personal API key with GraphQL | Full access, or any of Read, Write, Admin, Create and update issues, Create comments; can be limited to chosen teams [[1]] | 2,500 per user [[2]] | Each person makes a key; admins can stop Members doing so [[1]] | Simple, but it is a long-lived secret. The docs mention no expiry |
| OAuth app with GraphQL | Scopes such as `read`, `write`, `issues:create`, `comments:create` [[3]] | 5,000 per user [[2]] | An admin registers the app [[1]]; each user signs in through a browser | Short-lived tokens, but needs a helper for the redirect, storage and refresh |
| Linear's MCP server, called directly | Read-only at `/mcp/readonly` or with the `read` scope; can be limited to teams [[4]] | Not stated on the MCP page | OAuth, or an API key as a bearer token [[4]] | Tools are shaped for agents. With a key, it gains little over GraphQL |
| An agent's existing Linear connection | Whatever the agent was granted | As above | None for someone already connected | Goes through a model: slow, costs tokens, and the output isn't a fixed format |
| Official command-line tool | n/a | n/a | n/a | None found |

**API key.** The header is `Authorization: <key>`, without `Bearer`; OAuth tokens
do use `Bearer` [[5]]. Start with a Read key limited to one team. When the ADE
starts updating issues, "Create and update issues" is narrower than Write.
`issueUpdate` accepts an identifier such as `ABC-123` and a `stateId` [[5]].
Changes made with a personal key should appear as that person's [inferred].

**OAuth.** PKCE is supported and makes the client secret optional, including on
refresh. Access tokens last 24 hours. Refresh tokens last 30 days and are
replaced on each refresh, so an ADE left unused for a month needs a new sign-in
[[3]]. The page describes no device flow. Its examples use a `localhost`
callback [[3]], and a mod can't listen for one, so a helper is needed. The
client-credentials grant gives an app token with access to all public teams
[[3]], which needs a secret and is the wrong shape for a program people install.

**MCP.** Its authorization server advertises dynamic client registration, public
clients and PKCE **[tested]**, so a helper could sign in without an admin
registering an app [inferred]. Whether such a token also works on the GraphQL API
was not tested, and no documentation found says it does.

**Reusing an agent's connection.** Claude Code keeps its credentials in the macOS
Keychain [[6]]. Its `claude mcp` commands add, list, sign in and remove servers;
none calls a tool **[tested: `claude mcp --help`]**. Taking the token out of an
agent's store would depend on private details and borrow access granted for
something else. Asking an agent to do an update remains reasonable as an
occasional action, not as a data feed.

**Command-line tool.** Linear's developer pages list GraphQL, a TypeScript SDK,
webhooks and agents, but no CLI [[7]], and a search of linear.app found none. The
"CLI importer" only imports CSV files [[8]]. Several community CLIs exist. They
add a third party that handles the key, and were not assessed.

### Rate limits

Linear counts requests and query complexity. These are the standard figures;
Business workspaces get twice as much and Enterprise five times [[2]].

| | API key | OAuth app |
| --- | --- | --- |
| Requests per hour | 2,500 | 5,000 |
| Complexity points per hour | 3,000,000 | 2,000,000 |
| Largest single query | 10,000 | 10,000 |

An object costs 1 point, a property 0.1, and a connection multiplies its contents
by the page size, which is 50 if not given. Going over returns HTTP 429 with the
code `RATELIMITED` and a `Retry-After` header [[2]]. The limit is per user, so
all of one person's keys share it.

One request a minute is 60 an hour, about 2% of an API key's allowance. A page of
50 issues with a few fields costs roughly 100 to 600 points [inferred], so
complexity isn't a concern at that rate.

### Polling and webhooks

Linear strongly discourages polling and recommends webhooks [[2]]. For a desktop
tool, though:

| | Polling | Webhooks |
| --- | --- | --- |
| Who can set it up | Anyone with a key | A workspace admin, or an OAuth app with `admin` scope [[9]] |
| Needs | Nothing else | A public HTTPS address that isn't localhost and answers within 5 s [[9]] |
| Computer asleep or offline | Catches up on the next poll | 3 retries, after 1 minute, 1 hour and 6 hours; then the event is lost and the webhook may be disabled [[9]] |
| Delay | The poll interval | Seconds, plus a relay to the desktop |

Webhooks would mean running a hosted relay. If polling is used, keep it light:

- Ask only for what changed: filter on `updatedAt`, order with
  `orderBy: updatedAt` [[10]] and set an explicit `first`. The schema has `team`,
  `updatedAt`, `state` and `parent` filters **[tested by introspection]**.
- Include archived issues now and then, since they are left out by default [[5]].
- Pause while the window is hidden, and refresh when it returns or on request.
- Back off on 429. `fetch` may not expose `Retry-After`, so use a fixed, growing
  delay.

The public schema also has a `Subscription` type with `issueCreated` and
`issueUpdated` **[tested by introspection]**. Linear's developer pages don't
mention it, so treat it as unsupported.

## GitHub

### `gh` compared with direct calls

| | `gh` through `exec` | Direct `fetch` with a token | Direct `fetch`, no token |
| --- | --- | --- | --- |
| Secret | `gh` holds it in the system credential store, or in a plain text file if there is none [[11]] | The ADE must get and hold one | None |
| Hourly limit | 5,000 REST requests [[12]] and 5,000 GraphQL points [[13]], shared with the user's other tools | The same | 60 REST requests per IP address [[12]] |
| GraphQL | Yes | Yes | No: 403 **[tested]** |
| Private repos | If the user has access | If the token has access | No: 404 **[tested]** |
| Response headers | Yes, with `gh api -i` **[tested]** | Not in the typed `fetch` response | Not in the typed `fetch` response |
| Cost per call | Starts a process | Lighter | Lighter |

`gh auth token` could supply a token for `fetch`, but that brings the secret into
the mod to save little.

An app started from Finder or the Dock on macOS doesn't inherit shell
environment variables [docs: Herdr `AGENTS.md`]. The type file says `exec` uses
the user's real environment, including `PATH`, but finding `gh` from a
Dock-started Herdr was not tested. Show a clear message if it can't be found.

### Check runs and commit statuses are different things

GitHub Actions creates **check runs**. Tools
outside GitHub Apps post **commit statuses** instead. REST serves them from
separate endpoints, so reading only one misses the other.

- GraphQL's `statusCheckRollup` covers both. Its entries are a union of `CheckRun`
  and `StatusContext` **[tested by introspection]**. `gh pr list --json
  statusCheckRollup` and `gh pr checks` expose it too.
- Only GitHub Apps can create check runs [[14]], so a
  script using `gh` can only post statuses.
- REST's combined status says `pending` when a commit has **no** statuses [[15]].
  Each repo's `main` showed `pending` with a count of 0 even where it had check
  runs **[tested]**. Check `total_count` before showing it.
- Statuses belong to a commit. After a push, the new commit has none until they
  are posted again. For a branch without a pull request, query the commit.

`gh pr checks --required` only helps where branch protection or a ruleset says which
checks are required. Without one, a "blocked if required checks failed" rule needs its
own list.

### One query for everything

This returned every open pull request in the organisation, with its checks, for 1
point in about 3 seconds **[tested]**:

```graphql
{
  search(query: "org:omsubsys is:pr is:open", type: ISSUE, first: 20) {
    nodes { ... on PullRequest {
      number headRefName reviewDecision mergeStateStatus
      repository { name }
      commits(last: 1) { nodes { commit { statusCheckRollup {
        state
        contexts(first: 50) { nodes {
          __typename
          ... on CheckRun { name status conclusion }
          ... on StatusContext { context state }
        } }
      } } } }
    } }
  }
  rateLimit { cost remaining }
}
```

Every 30 seconds, that is 120 of 5,000 points an hour. Page past 20 pull requests
or 50 contexts.

REST can be cheaper still: with a matching `ETag`, a 304 reply doesn't count
against the limit when the request is authorized [[16]]. Repeated
`If-None-Match` requests through `gh api` left the used count unchanged
**[tested]**. `gh` exits with code 1 on a 304 **[tested]**, so a mod must not treat
that as a failure. REST needs several calls per pull request, so GraphQL is simpler.

### Webhooks

GitHub also recommends webhooks over polling [[16]]. Creating one needs repository
admin or organisation ownership [[17]], and a reachable receiver. `gh`'s webhook
forwarding is for testing and development only, and allows one person at a time
per repository or organisation [[18]]. Polling fits better here.

## Where to keep a Linear key on macOS

| Place | Out of Herdr's folder, logs and the repo? | Notes |
| --- | --- | --- |
| macOS Keychain | Yes | Encrypted, and built-in tools can read it. Strongest option |
| File with mode 0600 outside Herdr's folder and any repo | Yes, if placed carefully | Plain text; can end up in backups or synced dotfiles. A fallback for Linux |
| Environment variable | Partly | Usually plain text in a shell profile, inherited by child processes, and missing from Dock-started apps |
| `localStorage`, `shared.json`, layout options | **No** | Stored in Herdr's config folder |

To store a key, the user runs this in their own terminal. With `-w` last,
`security` asks for the value, so it stays out of shell history and process
arguments [docs: `security help add-generic-password`]:

```sh
security add-generic-password -a "$USER" -s <service-name> -U -w
```

There are two ways to use it:

1. **In the mod:** `exec("security", ["find-generic-password", "-s", name, "-w"])`,
   then `fetch`. The key is briefly in the mod's memory, never in arguments.
2. **In a small script:** the script reads the Keychain and passes the header to
   `curl --config -` on stdin. The mod only sees the JSON reply, and the script can
   read `Retry-After`. The pipe worked with a fake key: Linear answered 401
   **[tested]**.

The second keeps the key away from mod code, and moves to another platform by
changing one script.

What the Keychain doesn't do:

- By default, the program that creates an item may read it without a prompt
  [docs: `man security`]. Here that is `/usr/bin/security`, so any program running
  as the user could probably run the same command [inferred]. This keeps a key out
  of files and logs; it isn't a wall against local malware. Use a Read key limited
  to one team.
- Every Herdr mod is trusted code with unrestricted commands and network access
  [docs: Herdr `AGENTS.md`], so another mod could read it too.

Never log the output of the `security` command, including in error messages. A
missing item gives exit code 44 **[tested]**, which can mean "not set up" in the
interface.

## What each option asks of a contributor

| Option | Without access to the Linear team |
| --- | --- |
| `gh` | Install it and sign in with any GitHub account. Public repos are readable; posting statuses or merging needs push access |
| GitHub without signing in | Nothing, but 60 requests an hour and no GraphQL. Statuses and check runs on the public repos are readable this way **[tested]** |
| Linear API key | Join the workspace, then make a key. As a Member, an admin must allow that [[1]] |
| Linear OAuth or MCP | Still needs a workspace account; signing in gives no access of its own |
| Shared key inside the ADE | Not acceptable: anyone with the files would have the access |

Guests see only the teams they are added to. They need a Business or Enterprise
plan and are billed as members [[19]]. Making a team's work visible to guests also
shows them everything else in that team.

So Linear should be optional. Without a key, the ADE can still show Changes from
worktrees, branches, pull requests and checks. An issue identifier in a branch
name can be shown as plain text. It should say "Linear not connected", not fail.

## Linear's own GitHub integration

If it is enabled, Linear links a pull request whose branch name has the issue
identifier, and by default moves the issue to In Progress when the pull request
opens and Done when it merges [[20]]. An ADE that also sets Done on merge would
repeat that, so the two need to agree. Whether it is enabled was not checked.

## Strongest-looking combination

`gh` for GitHub; a Read, single-team Linear key in the Keychain, used by a small
script; polling while the window is visible; and a mode without Linear. Replace
the key with one that can update issues only when that feature is built. OAuth
becomes worth its helper if many people who are in the workspace use the ADE.
This is a recommendation, not a decision.

## Not tested

- Any signed-in Linear request. No key or OAuth app was created, so permission
  limits, real query costs and rate limit headers come from the docs.
- Storing and reading a real Keychain item, and any prompt macOS shows.
- `fetch` from a mod. `herdr-app check` ended before its requests finished.
- `exec` in a running window, or in one started from the Dock.
- Reading a commit status posted by a tool outside GitHub Actions.

## Sources

[1]: https://linear.app/docs/api-and-webhooks
[2]: https://linear.app/developers/rate-limiting
[3]: https://linear.app/developers/oauth-2-0-authentication
[4]: https://linear.app/docs/mcp
[5]: https://linear.app/developers/graphql
[6]: https://code.claude.com/docs/en/iam
[7]: https://linear.app/developers
[8]: https://linear.app/docs/cli-importer
[9]: https://linear.app/developers/webhooks
[10]: https://linear.app/developers/pagination
[11]: https://cli.github.com/manual/gh_auth_login
[12]: https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api
[13]: https://docs.github.com/en/graphql/overview/rate-limits-and-query-limits-for-the-graphql-api
[14]: https://docs.github.com/en/rest/checks/runs
[15]: https://docs.github.com/en/rest/commits/statuses
[16]: https://docs.github.com/en/rest/using-the-rest-api/best-practices-for-using-the-rest-api
[17]: https://docs.github.com/en/webhooks/using-webhooks/creating-webhooks
[18]: https://docs.github.com/en/webhooks/testing-and-troubleshooting-webhooks/using-the-github-cli-to-forward-webhooks-for-testing
[19]: https://linear.app/docs/members-roles
[20]: https://linear.app/docs/github

1. [Linear: API and webhooks][1]
2. [Linear: rate limiting][2]
3. [Linear: OAuth 2.0][3]
4. [Linear: MCP server][4]
5. [Linear: GraphQL][5]
6. [Claude Code: authentication][6]
7. [Linear: developer pages][7]
8. [Linear: CLI importer][8]
9. [Linear: webhooks][9]
10. [Linear: pagination][10]
11. [GitHub CLI: `gh auth login`][11]
12. [GitHub: REST rate limits][12]
13. [GitHub: GraphQL limits][13]
14. [GitHub: check runs][14]
15. [GitHub: commit statuses][15]
16. [GitHub: REST best practices][16]
17. [GitHub: creating webhooks][17]
18. [GitHub: forwarding webhooks][18]
19. [Linear: member roles][19]
20. [Linear: GitHub integration][20]
