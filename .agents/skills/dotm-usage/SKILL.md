---
name: dotm-usage
description: Use when operating dotm to configure an Arch Linux host, author or manage a dotm workspace, discover built-ins, preview or deploy changes, or diagnose deployment status and permissions. 适用于用 dotm 编写配置、预览、部署、排障和管理配置仓库。
---

# Using dotm

## Start with the installed CLI

Run `dotm --version` and `dotm --help`. Before using a command, read its local help with `dotm <command> --help` or `dotm <command> <subcommand> --help`, for example `dotm repo pull --help`. Use the installed CLI's available commands and options. Follow the linked documentation for behavior, DSL details and examples.

## Locate the configuration and target

Work from the user's dotm configuration workspace. The initiator needs Ruby 3.2+ with ERB. A dedicated Arch target needs the dotm Arch package and an OpenSSH server. The package installs `ruby` and `ruby-erb` as dependencies. Receiving and applying a bundle requires no Ruby evaluation or workspace checkout. [Installation and deployment](https://xingjianxu.github.io/dotm/usage.html)

Run commands from the configuration root or choose it with `-C <dir>`. A nonempty `DOTM_WORKSPACE` applies when `-C` is absent. Inspect the existing host entry, either `hosts/<name>.rb` or `hosts/<name>/host.rb`, and preserve its convention. Confirm the logical host and, for user-scoped resources, the target account. `dotm config` shows effective local settings and their sources. Use `dotm config get repo` for the selected workspace path. Omit host selection to run `plan` or `apply` locally. With `-H`, `--host` or `--all`, these two commands use SSH even when a selected name matches the local host. `build`, `check`, `ports` and `networks` evaluate host declarations offline. [Workspace layout and host selection](https://xingjianxu.github.io/dotm/usage.html)

Run `dotm init` in an empty directory, or use `dotm init --new <dir>`, to create a workspace with a DSL 2 host entry and a `.gitignore` rule. Run `dotm check` from that workspace before adding resources. [Workspace initialization](https://xingjianxu.github.io/dotm/cli/init.html)

## Write the Ruby declaration

Start with the existing host and its shared units. Search installed units with `dotm builtin list --filter <keyword> --json` and inspect a match with `dotm builtin info <name> --kind module --json`. Use `--kind feature` for a feature. These queries work without Ruby or a workspace. Open the unit's documentation for its managed resources and withdrawal behavior. Call built-ins as `use_module "namespace/name", ...` and workspace modules as `use_module "@/name", ...`. Edit an existing call when it already manages the resource. [Built-in CLI](https://xingjianxu.github.io/dotm/cli/builtin.html) · [Built-in configuration units](https://xingjianxu.github.io/dotm/builtin/)

For plain text, read the catalog source and fetch the matching module spec by appending its name and `.md` to `https://raw.githubusercontent.com/xingjianxu/dotm/master/docs/spec/`. [Catalog source](https://raw.githubusercontent.com/xingjianxu/dotm/master/docs/site/builtin/index.md)

For custom resources, look up the declaration and its scope in the Ruby DSL. This complete DSL 2 host entry manages a file in the home directory of the target account `alice`.

```ruby
dsl 2
default_user "alice"
file "~/dotm-demo.conf", content: "managed by dotm\n", mode: 0o600
```

Write `dsl 2` once as the first effective statement of the host entry. In DSL 2, `default_user` sets the scope of subsequent declarations and ensures the account exists without granting passwordless sudo. An unmarked host grants passwordless sudo to its final non-root default user unless configured otherwise. Preserve an existing host's version when adding resources and review its account permissions before migrating. [DSL 2 and migration](https://xingjianxu.github.io/dotm/top-level-dsl.html#migration)

- New workspace or reusable declarations. [Quickstart](https://xingjianxu.github.io/dotm/quickstart.html) · [Ruby DSL](https://xingjianxu.github.io/dotm/ruby-api.html) · [Examples](https://xingjianxu.github.io/dotm/examples.html)
- Existing files to migrate or secrets to manage. [Import](https://xingjianxu.github.io/dotm/import.html) · [Sensitive configuration](https://xingjianxu.github.io/dotm/secrets.html)

## Recover edits made on a managed host

Before applying over a hand-edited file, inspect it with `dotm sync diff --json '/absolute/path'` or a quoted `'~/path'`. Use `-H <name>` for SSH. Running `dotm sync` without a subcommand defaults to the read-only comparison. Use `dotm sync pull --dry-run` with the same selection to check the source and affected hosts. For a new import, use `dotm import --dry-run --json` with the source and destination to review the paths and declaration before writing. The command tries the source with the caller's permissions and uses the local `dotm.socket` if the source cannot be read for lack of permission. When asked to recover changes, run `dotm sync pull` after resolving conflicts and reviewing any requested deletion, shared-source or encrypted-file permissions. Check `git status`, `git diff` and the next plan. The next successful apply refreshes the baseline. [Recover target edits](https://xingjianxu.github.io/dotm/import.html#pull)

## Manage secrets and inspect deployed environment

Use `dotm secret edit <local-path.age>` to edit a sensitive item interactively. Use `dotm secret key public --json` to identify the workspace recipient and `dotm secret key rotate --dry-run` to check the files a rotation would affect. To recover an encrypted backup, use `dotm secret decrypt <backup> -o <new-file>`. [Sensitive configuration](https://xingjianxu.github.io/dotm/secrets.html)

Run `dotm env` to see the deployed environment or `dotm env -- <program> [args...]` to launch a program with it. [Environment command reference](https://xingjianxu.github.io/dotm/cli/env.html)

## Inspect deployments and diagnose permissions

- Run `dotm status --json` for the installed version, host binding, last successful deployment and pending work. Add `--history` for recent runs or `--verbose` to investigate failures and pending work. [Status reference](https://xingjianxu.github.io/dotm/cli/status.html)
- Run `dotm doctor --json` to diagnose dependencies, target permissions, group membership, the privileged socket and state storage. Read the reported checks and hints. Use `--strict` when warnings should also cause a failing exit status. [Doctor reference](https://xingjianxu.github.io/dotm/cli/doctor.html)
- Both commands inspect the local machine by default. Use `-H <name>` to inspect a target over SSH or `--all` for all hosts in the workspace.

## Manage the configuration repository

Run `dotm repo status --json` to inspect the branch, upstream and local changes. Add `--fetch` when you need current upstream information. Preview synchronization with `dotm repo pull --dry-run --json` or preview committing and pushing with `dotm repo push --dry-run --json`. When requested, use `dotm repo pull` to update the workspace or `dotm repo push` to commit and push its changes. Use `push --no-push` for a local commit only. Use `dotm sync diff` and `dotm sync pull` for files changed on a managed host. [Repository reference](https://xingjianxu.github.io/dotm/cli/repo.html)

## Build, preview, and deploy

- For an offline check, run `dotm build --host <name>` or `dotm build` for the local host selection. `build -H lab,workstation` selects several configurations offline, and `build --all --json` returns one JSON object with the results in `hosts`. `dotm check` checks all hosts offline by default. A successful build validates Ruby evaluation and bundle creation. Use `plan` for checks against live target state.
- For a remote preview, run `dotm plan --host <name> --json`. For a local preview, run `dotm plan --json`. Privileged previews use `dotm.socket` on the target. Check that the socket is active and the executing account belongs to the target's `dotm` group. Exit code `3` indicates an incomplete preview. Use the host's `incomplete_reasons` to diagnose it.
- Report each host's `changes`, `actions`, `delete_candidates`, and any `incomplete_reasons` or `errors`. Read the per-host `status` and `exit_code` as well as the command's exit status. Exit code `0` means the preview completed, including when changes are pending. JSON goes to stdout and diagnostics to stderr.
- For a preview request, stop at `plan`. When deployment is part of the user's request, run `dotm apply --no-confirm --json` with the same target selection and required privileges after reviewing the preview. For interactive deployments, use `dotm apply --confirm` to review and approve the packages in one command. `apply` recomputes the plan on the target. Then preview again to check the resulting state and report any pending withdrawal decisions.

[Command-line reference](https://xingjianxu.github.io/dotm/cli.html) · [JSON and exit-code contract](https://github.com/xingjianxu/dotm/blob/master/docs/spec/cli.md#exit-codes) · [Troubleshooting](https://xingjianxu.github.io/dotm/troubleshooting.html)
