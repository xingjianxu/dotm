function __dotm_unique_prefix --argument-names token
    if contains -- "$token" $argv[2..-1]
        printf '%s\n' "$token"
        return
    end
    test -n "$token"; or return 1
    set -l matches (string match -r -- '^'(string escape --style=regex -- "$token")'.*$' $argv[2..-1])
    test (count $matches) -eq 1; and printf '%s\n' "$matches[1]"
end

function __dotm_scope --argument-names path
    string replace -rf -- '^'(string escape --style=regex -- "$path")'\t' '' $argv[2..-1]
end

# Complete a synthetic command line with canonical spellings so Fish can reuse
# the same conditions and value providers after an abbreviation or an equals sign.
function __dotm_candidates
    set -l words (commandline -opc)
    set -lx __dotm_executable "$words[1]"
    set -l rest $words[2..-1]
    set -l current (commandline -ct)
    set -l normalized __dotm_completion_context
    set -l syntax
    if set -q rest[1]; and command -sq "$__dotm_executable"
        set syntax (command "$__dotm_executable" __complete syntax 2>/dev/null)
    end
    if not set -q syntax[1]
        complete -C (string join ' ' -- $normalized (string escape -- $rest) "$current")
        return
    end

    set -l path dotm
    set -l entries (__dotm_scope "$path" $syntax)
    set -l args
    set -l pending
    set -l operands
    set -lx __dotm_workspace
    set -lx __dotm_used_globals
    for word in $rest
        if test "$pending" = --history; and string match -q -- '-*' "$word"
            set -a args "$pending"
            set -e pending
        end
        if set -q pending[1]
            if contains -- "$pending" -C --workspace --color --icons
                set -a __dotm_used_globals "$pending"
            end
            if contains -- "$pending" -C --workspace
                set __dotm_workspace "$word"
            else if not contains -- "$pending" --color --icons
                set -a args "$pending" "$word"
            end
            set -e pending
            continue
        end
        if set -q operands[1]
            set -a args "$word"
            continue
        end
        if test "$word" = --
            set operands yes
        else if string match -q -- '-*' "$word"; and test "$word" != -
            set -l option "$word"
            set -l value
            set -l values (string replace -rf -- '^(-[^\t]+)\tvalue$' '$1' $entries)
            if string match -q -- '--*' "$word"
                set -l parts (string split -m 1 -- '=' "$word")
                set -l longs (string replace -rf -- '^(--[^\t]+)\t(?:flag|value)$' '$1' $entries)
                set option (__dotm_unique_prefix "$parts[1]" $longs); or return
                if set -q parts[2]
                    set value "$parts[2]"
                end
            else if string match -qr -- '^-[^-].' "$word"
                set option (string sub -l 2 -- "$word")
                set value (string sub -s 3 -- "$word" | string replace -r -- '^=' '')
            end
            if contains -- "$option" $values
                if not set -q value[1]
                    set pending "$option"
                else if contains -- "$option" -C --workspace
                    set -a __dotm_used_globals "$option"
                    set __dotm_workspace "$value"
                else if contains -- "$option" --color --icons
                    set -a __dotm_used_globals "$option"
                else
                    set -a args "$option" "$value"
                end
                continue
            end
            set -q value[1]; and return
            set word "$option"
        else if not set -q args[1]
            set -l subcommands (string replace -rf -- '\tcommand$' '' $entries)
            if set -q subcommands[1]
                set -l subcommand (__dotm_unique_prefix "$word" $subcommands); or return
                set -a normalized "$subcommand"
                set path "$path $subcommand"
                set entries (__dotm_scope "$path" $syntax)
                continue
            end
        end
        set -a args "$word"
    end
    set -a normalized $args $pending
    set -l longs (string replace -rf -- '^(--[^\t]+)\t(?:flag|value)$' '$1' $entries)
    set -l values (string replace -rf -- '^(-[^\t]+)\tvalue$' '$1' $entries)

    set -l attached
    if test "$pending" = --history; and string match -q -- '-*' "$current"
        set -e pending
    end
    if not set -q operands[1]; and not set -q pending[1]
        if string match -qr -- '^--[^=]+=' "$current"
            set -l parts (string split -m 1 -- '=' "$current")
            set -l option (__dotm_unique_prefix "$parts[1]" $longs); or return
            contains -- "$option" $values; or return
            set attached "$parts[1]="
            set -a normalized "$option"
            set current "$parts[2]"
        else if string match -qr -- '^-[^-].' "$current"
            set -l option (string sub -l 2 -- "$current")
            if contains -- "$option" $values
                set current (string sub -s 3 -- "$current")
                set attached "$option"
                if string match -q '=*' "$current"
                    set attached "$option="
                    set current (string sub -s 2 -- "$current")
                end
                set -a normalized "$option"
            end
        end
    end

    set -l candidates (complete -C (string join ' ' -- (string escape -- $normalized) "$current"))
    for candidate in $candidates
        printf '%s%s\n' "$attached" "$candidate"
    end
end

function __dotm_at
    set -l words (commandline -opc)
    set -e words[1]
    for word in $argv
        test "$words[1]" = "$word"; or return 1
        set -e words[1]
    end
    not set -q words[1]
end

function __dotm_command
    set -l words (commandline -opc)
    contains -- "$words[2]" $argv
end

function __dotm_action --argument-names command
    set -l words (commandline -opc)
    test "$words[2]" = "$command"; and contains -- "$words[3]" $argv[2..-1]
end

# Look for options or a positional argument among completed tokens.
# Option values may themselves look like options.
function __dotm_subaction --argument-names command group
    set -l words (commandline -opc)
    test "$words[2]" = "$command"; and test "$words[3]" = "$group"; and contains -- "$words[4]" $argv[3..-1]
end

function __dotm_action_or_default --argument-names command default
    set -l words (commandline -opc)
    test "$words[2]" = "$command"; or return 1
    if not set -q words[3]; or string match -q -- '-*' "$words[3]"
        return 0
    end
    contains -- "$words[3]" "$default" $argv[3..-1]
end

function __dotm_seen
    set -l words (commandline -opc)
    set -l first 3
    if contains -- "$words[2]" builtin config disk installer repo secret; and set -q words[3]; and not string match -q -- '-*' "$words[3]"
        set first 4
    else if test "$words[2]" = networks -a "$words[3]" = get
        set first 4
    else if test "$words[2]" = ports -a "$words[3]" = get
        set first 4
    else if test "$words[2]" = sync; and contains -- "$words[3]" diff pull
        set first 4
    end
    if test "$words[2]" = secret -a "$words[3]" = key; or test "$words[2]" = installer -a "$words[3]" = image
        if set -q words[4]; and not string match -q -- '-*' "$words[4]"
            set first 5
        end
    end
    for option in $__dotm_used_globals
        contains -- "$option" $argv; and return 0
    end
    set -l option
    set -l positional_mode
    set -l position 0
    for word in $words[$first..-1]
        if set -q option[1]
            contains -- "$option" $argv; and return 0
            set -e option
        else if not set -q positional_mode[1]; and test "$word" = --
            contains -- -- $argv; and return 0
            set positional_mode yes
        else if not set -q positional_mode[1]; and test "$word" != -; and string match -q -- '-*' "$word"
            if test "$words[2]" = sync; and test "$words[3]" = pull; and test "$word" = --secret
                contains -- "$word" $argv; and return 0
            else if contains -- "$word" -C --workspace -H --host --bundle --user --as --secret --exclude --from-file -i --identity -o --output --arch-root --arch-packages --color --icons --mirror --device --ssh --compression --shell --aur-user -m --message --kind --scope --filter --remount
                set option "$word"
            else
                contains -- "$word" $argv; and return 0
            end
        else
            set position (math "$position + 1")
            contains -- positional $argv; and return 0
            if test $position -ge 2
                contains -- second-positional $argv; and return 0
            end
        end
    end
    if set -q option[1]
        contains -- option-value $argv; or contains -- "value-of:$option" $argv
        return
    end
    return 1
end

function __dotm_options
    set -l current (commandline -cot)
    if not string match -q -- '-*' "$current"
        return 0
    end
    not __dotm_seen option-value
end

function __dotm_file_operand
    set -l current (commandline -cot)
    __dotm_seen --; or not string match -q -- '-*' "$current"
end

function __dotm_native_file_paths
    __dotm_seen --; and return 0
    # Keep native completion unless it would offer a bare path that dotm
    # interprets as an option.
    set -l token (commandline -ct)
    if string match -qr -- '^-[^=]+=' "$token"
        set token (string split -m 1 -f 2 -- '=' "$token")
    end
    not complete --escape -C "'' $token" | string match -qr -- "^['\"]?-"
end

function __dotm_adjusted_file_paths
    set -l token (commandline -ct)
    # Fish's custom completion protocol uses tabs and newlines as separators.
    for escaped in (complete --escape -C "'' $token" | string match -rv -- '\t')
        set -l path (string unescape -- "$escaped")
        if test (count $path) -eq 1; and not string match -qr -- '\t' "$path"
            if __dotm_seen --
                printf '%s\n' "$path"
            else
                string replace -r -- '^-' './-' "$path"
            end
        end
    end
end

function __dotm_file_glob
    string match -qr -- '[*?]' (commandline -ct)
end

function __dotm_path_operand --argument-names condition
    complete -c __dotm_completion_context -n "$condition; and __dotm_native_file_paths" -F
    complete -c __dotm_completion_context -n "$condition; and not __dotm_native_file_paths" -a '(__dotm_adjusted_file_paths)'
    # Fish rechecks forwarded candidates against the input glob. Keep native
    # completion available when a filename may contain a literal wildcard.
    complete -c dotm -n __dotm_file_glob -n "$condition; and __dotm_native_file_paths" -F
end

function __dotm_path_option --argument-names condition extra
    set -l flags $argv[3..-1]
    complete -c __dotm_completion_context -n "$condition; and __dotm_native_file_paths" $flags -rF -a "$extra"
    complete -c __dotm_completion_context -n "$condition; and not __dotm_native_file_paths" $flags -x -a "(__dotm_adjusted_file_paths) $extra"
    complete -c dotm -n __dotm_file_glob -n "$condition; and __dotm_native_file_paths" $flags -rF -a "$extra"
end

function __dotm_history_value
    set -l words (commandline -opc)
    test "$words[-1]" = --history; and not string match -q -- '-*' (commandline -ct)
end

function __dotm_workspace_names
    if set -q __dotm_workspace[1]
        command "$__dotm_executable" -C "$__dotm_workspace" __complete $argv 2>/dev/null
    else
        command "$__dotm_executable" __complete $argv 2>/dev/null
    end
end

function __dotm_multi_hosts --argument-names kind
    set -l current (commandline -ct)
    set -l prefix
    if string match -q -- '*,*' "$current"
        set prefix (string replace -r -- '[^,]*$' '' "$current")
    end
    set -l selected (string split , -- "$prefix")
    for name in (__dotm_workspace_names "$kind")
        if not contains -- "$name" $selected
            printf '%s%s\n' "$prefix" "$name"
        end
    end
end

function __dotm_secret_paths
    set -l paths (__dotm_workspace_names secrets)
    if not __dotm_seen --
        set paths (string replace -r -- '^-' './-' $paths)
    end
    for path in $paths
        printf '%s\n' "$path"
        set -l directory (path dirname -- "$path")
        while not contains -- "$directory" . ""
            printf '%s/\n' "$directory"
            set directory (path dirname -- "$directory")
        end
    end
end

function __dotm_local_ciphertext_paths
    __dotm_adjusted_file_paths | string match -r -- '^.*(/|\.age)$'
end

function __dotm_directories
    __dotm_adjusted_file_paths | string match -r -- '^.*/$'
end

function __dotm_import_targets
    __dotm_adjusted_file_paths | string match -r -- '^.*(/|\.rb)$'
end

function __dotm_repo_directories
    set -l current (commandline -cot)
    switch "$current"
        case ''
            printf '%s\n' / "$HOME/"
        case '/*' '~*'
            __fish_complete_directories
        case '$*'
            set -l token (commandline -ct)
            set -l variable (string match -r --groups-only '^"?\$([a-zA-Z_][a-zA-Z_0-9]*)"?/' -- "$token")
            if set -q variable[1]
                set -l value $$variable
                if test (count $value) -eq 1; and string match -q '/*' -- "$value"
                    __fish_complete_directories
                end
            end
    end
end

function __dotm_exec
    set -l words (commandline -opc)
    set -l current (commandline -ct)
    set -l first 4
    if test "$words[3]" = exec
        set first 5
    end
    set -l child (string join ' ' -- (string escape -- $words[$first..-1]) "$current")
    complete -C "$child"
end

complete -c __dotm_completion_context -f
complete -c __dotm_completion_context -n '__dotm_options; and not __dotm_seen -- -C --workspace' -s C -l workspace -x -a '(__dotm_directories)' -d 'Select the configuration workspace'
complete -c __dotm_completion_context -n '__dotm_options; and not __dotm_seen -- --color' -l color -x -a 'auto always never' -d 'Control terminal colors'
complete -c __dotm_completion_context -n '__dotm_options; and not __dotm_seen -- --icons' -l icons -x -a 'auto unicode emoji ascii never' -d 'Control report heading icons'
complete -c __dotm_completion_context -n __dotm_at -s h -l help -d 'Show help'
complete -c __dotm_completion_context -n __dotm_at -s V -l version -d 'Show version and Git commit ID'
complete -c __dotm_completion_context -n __dotm_at -a secret -d 'Manage sensitive configuration and keys'
complete -c __dotm_completion_context -n __dotm_at -a apply -d 'Apply configuration'
complete -c __dotm_completion_context -n __dotm_at -a build -d 'Build configuration bundles'
complete -c __dotm_completion_context -n __dotm_at -a builtin -d 'Browse built-in modules and features'
complete -c __dotm_completion_context -n __dotm_at -a check -d 'Check the configuration workspace offline'
complete -c __dotm_completion_context -n __dotm_at -a config -d 'Show or edit local settings'
complete -c __dotm_completion_context -n __dotm_at -a sync -d 'Compare or recover managed target files'
complete -c __dotm_completion_context -n __dotm_at -a disk -d 'Provision local disks or generate offline disk scripts'
complete -c __dotm_completion_context -n __dotm_at -a doctor -d 'Check the initiator and target environments'
complete -c __dotm_completion_context -n __dotm_at -a env -d 'Inspect or use the deployed environment'
complete -c __dotm_completion_context -n __dotm_at -a import -d 'Import a file, directory or symlink'
complete -c __dotm_completion_context -n __dotm_at -a init -d 'Create a workspace or clone a configuration repository'
complete -c __dotm_completion_context -n __dotm_at -a installer -d 'Build Arch installers and write disk images'
complete -c __dotm_completion_context -n __dotm_at -a networks -d 'Show resolved host network topology'
complete -c __dotm_completion_context -n __dotm_at -a plan -d 'Preview configuration changes'
complete -c __dotm_completion_context -n __dotm_at -a ports -d 'Show resolved host ports'
complete -c __dotm_completion_context -n __dotm_at -a repo -d 'Manage Git synchronization of the configuration repository'
complete -c __dotm_completion_context -n __dotm_at -a status -d 'Show target status and deployment history'
complete -c __dotm_completion_context -n __dotm_at -a update -d 'Download and install the latest dotm Arch package'

for command in apply build check config 'config get' 'config set' 'config unset' sync 'sync diff' 'sync pull' env 'env exec' 'env export' import init networks 'networks get' plan ports 'ports get' update
    complete -c __dotm_completion_context -n "__dotm_at $command" -s h -l help -d 'Show help'
end
for action in export import init public rotate
    complete -c __dotm_completion_context -n "__dotm_at secret key $action" -s h -l help -d 'Show help'
end
for action in decrypt edit encrypt
    complete -c __dotm_completion_context -n "__dotm_at secret $action" -s h -l help -d 'Show help'
end

complete -c __dotm_completion_context -n '__dotm_at disk; or __dotm_at disk script; or __dotm_at disk prepare-packages; or __dotm_at disk provision' -s h -l help -d 'Show help'
complete -c __dotm_completion_context -n '__dotm_at disk' -a script -d 'Generate a Bash script for a host'
complete -c __dotm_completion_context -n '__dotm_at disk' -a prepare-packages -d 'Prepare an offline Arch package set for Snapper'
complete -c __dotm_completion_context -n '__dotm_at disk' -a provision -d 'Preview or rebuild one local disk'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action disk script provision; and not __dotm_seen -H --host' -s H -l host -x -a '(__dotm_workspace_names hosts)' -d 'Select a logical host'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action disk provision; and not __dotm_seen --device' -l device -x -d 'Bind the selected logical disk as DISK=/absolute/path'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action disk provision; and not __dotm_seen --dry-run' -l dry-run -d 'Preview without writing to disk'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action disk script; and not __dotm_seen --arch-packages' -l arch-packages -x -a '(__dotm_directories)' -d 'Read an offline Arch package set'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action disk prepare-packages; and not __dotm_seen --arch-root' -l arch-root -x -a '(__dotm_directories)' -d 'Select the Arch installation baseline'
__dotm_path_option '__dotm_options; and __dotm_action disk script; and not __dotm_seen -o --output' '' -s o -l output -d 'Set a new script path (default: disk-<host>.sh)'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action disk prepare-packages; and not __dotm_seen -o --output' -s o -l output -x -a '(__dotm_directories)' -d 'Write offline packages to a new directory'

complete -c __dotm_completion_context -n '__dotm_at installer; or __dotm_at installer script; or __dotm_at installer image; or __dotm_at installer image build; or __dotm_at installer image write' -s h -l help -d 'Show help'
complete -c __dotm_completion_context -n '__dotm_at installer' -a script -d 'Build an Arch LiveCD installer for a host'
complete -c __dotm_completion_context -n '__dotm_at installer' -a image -d 'Build or write a raw Arch disk image'
complete -c __dotm_completion_context -n '__dotm_at installer image' -a build -d 'Build a dd-ready raw GPT disk image with systemd-repart'
complete -c __dotm_completion_context -n '__dotm_at installer image' -a write -d 'Write a raw GPT disk image over SSH'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action installer script; and not __dotm_seen -H --host' -s H -l host -x -a '(__dotm_workspace_names install-hosts)' -d 'Select a logical host'
__dotm_path_option '__dotm_options; and __dotm_action installer script; and not __dotm_seen -o --output' '' -s o -l output -d 'Set a new script path (default: install-<host>.sh)'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action installer script; and not __dotm_seen --offline' -l offline -d 'Prepare paired offline installation resources'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action installer script; and not __dotm_seen --mirror' -l mirror -x -d 'Set the Arch pacman mirror URL (default: TUNA)'
__dotm_path_option '__dotm_options; and __dotm_action installer script; and not __dotm_seen -- -i --identity --no-identities' '' -s i -l identity -d 'Read the private key to embed'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action installer script; and not __dotm_seen -- -i --identity --no-identities' -l no-identities -d 'Supply the private key at installation time'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_subaction installer image build; and not __dotm_seen -H --host' -s H -l host -x -a '(__dotm_workspace_names install-hosts)' -d 'Select a logical host'
__dotm_path_option '__dotm_options; and __dotm_subaction installer image build; and not __dotm_seen -o --output' '' -s o -l output -d 'Set a new raw image path (default: install-<host>.raw)'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_subaction installer image build; and not __dotm_seen --mirror' -l mirror -x -d 'Set the Arch pacman mirror URL (default: TUNA)'
__dotm_path_option '__dotm_options; and __dotm_subaction installer image build; and not __dotm_seen -- -i --identity --no-identities' '' -s i -l identity -d 'Read the private key to embed'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_subaction installer image build; and not __dotm_seen -- -i --identity --no-identities' -l no-identities -d 'Do not embed the workspace private key in the image'
__dotm_path_operand '__dotm_subaction installer image write; and not __dotm_seen positional option-value; and __dotm_file_operand'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_subaction installer image write; and not __dotm_seen --ssh' -l ssh -x -d 'Set the OpenSSH destination'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_subaction installer image write; and not __dotm_seen --device' -l device -x -d 'Set the remote whole-disk path'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_subaction installer image write; and not __dotm_seen --compression' -l compression -x -a 'zstd openssh none' -d 'Set transfer compression (default: zstd)'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_subaction installer image write; and not __dotm_seen -- --dry-run --yes' -l dry-run -d 'Check the remote disk without writing'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_subaction installer image write; and not __dotm_seen -- --dry-run --yes' -l yes -d 'Confirm writing the image to the specified disk'

function __dotm_builtin_names
    if string match -q 'builtin/*' -- (commandline -ct)
        __dotm_workspace_names builtins | string replace -r '^' 'builtin/'
    else
        __dotm_workspace_names builtins
    end
end

complete -c __dotm_completion_context -n '__dotm_at builtin; or __dotm_at builtin list; or __dotm_at builtin info' -s h -l help -d 'Show help'
complete -c __dotm_completion_context -n '__dotm_at builtin' -a list -d 'List built-in modules and features'
complete -c __dotm_completion_context -n '__dotm_at builtin' -a info -d 'Show built-in parameters and usage'
complete -c __dotm_completion_context -n '__dotm_action builtin info; and not __dotm_seen positional option-value; and __dotm_file_operand' -a '(__dotm_builtin_names)'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action_or_default builtin list; and not __dotm_seen --kind' -l kind -x -a 'all module feature' -d 'Filter by unit kind'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action_or_default builtin list; and not __dotm_seen --scope' -l scope -x -a 'system user' -d 'Filter by scope'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action_or_default builtin list; and not __dotm_seen --filter' -l filter -x -d 'Filter by name, summary or package'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action builtin info; and not __dotm_seen --kind' -l kind -x -a 'module feature' -d 'Select the unit kind'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action_or_default builtin list info; and not __dotm_seen --json' -l json -d 'Print JSON'

complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command check; and not __dotm_seen --build' -l build -d 'Validate complete bundles in memory'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command check; and not __dotm_seen --strict' -l strict -d 'Fail on warnings'
complete -c __dotm_completion_context -n '__dotm_at networks' -a get -d 'Get a host network property value'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command networks; and not __dotm_action networks get; and not __dotm_seen --explain' -l explain -d 'Show generated modules and derivations'
complete -c __dotm_completion_context -n '__dotm_at ports' -a get -d 'Get a host port value'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command build check networks ports; and not __dotm_action networks get; and not __dotm_action ports get; and not __dotm_seen --all' -s H -l host -x -a '(__dotm_multi_hosts hosts)' -d 'Select logical hosts'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action networks get; and not __dotm_seen -H --host' -s H -l host -x -a '(__dotm_workspace_names hosts)' -d 'Select one logical host'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action ports get; and not __dotm_seen -H --host' -s H -l host -x -a '(__dotm_workspace_names hosts)' -d 'Select one logical host'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command plan apply status doctor; and not __dotm_seen --all' -s H -l host -x -a '(__dotm_multi_hosts ssh-hosts)' -d 'Select remote hosts'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command plan apply status doctor check build networks ports; and not __dotm_action networks get; and not __dotm_action ports get; and not __dotm_seen --all -H --host' -l all -d 'Select all workspace hosts'
complete -c __dotm_completion_context -n '__dotm_command build check networks ports; and not __dotm_action networks get; and not __dotm_action ports get; and not __dotm_options; and __dotm_seen value-of:--host value-of:-H' -a '(__dotm_multi_hosts hosts)'
complete -c __dotm_completion_context -n '__dotm_action networks get; and not __dotm_options; and __dotm_seen value-of:--host value-of:-H' -a '(__dotm_workspace_names hosts)'
complete -c __dotm_completion_context -n '__dotm_action ports get; and not __dotm_options; and __dotm_seen value-of:--host value-of:-H' -a '(__dotm_workspace_names hosts)'
__dotm_path_option '__dotm_options; and __dotm_command plan apply; and not __dotm_seen --bundle' '' -l bundle -d 'Select a bundle by digest or path'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command plan apply build check networks ports sync; and not __dotm_seen --json --confirm' -l json -d 'Print JSON'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command apply; and not __dotm_seen --confirm --no-confirm --json' -l confirm -d 'Preview and ask before applying'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command apply; and not __dotm_seen --confirm --no-confirm' -l no-confirm -d 'Disable the configured confirmation prompt'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command apply; and not __dotm_seen --remount' -l remount -x -a 'always never' -d 'Preset whether to remount filesystems whose options changed'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command plan apply; and not __dotm_seen --verbose' -l verbose -d 'Show unchanged items and declaration sources'

complete -c __dotm_completion_context -n '__dotm_at sync' -a diff -d 'Compare target files'
complete -c __dotm_completion_context -n '__dotm_at sync' -a pull -d 'Bring target edits into the workspace'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action_or_default sync diff pull; and not __dotm_seen -H --host' -s H -l host -x -a '(__dotm_workspace_names ssh-hosts)' -d 'Select a remote host'
complete -c __dotm_completion_context -n '__dotm_action_or_default sync diff pull; and not __dotm_seen --host positional option-value; and string match -qr "^(/|~[/])" -- (commandline -ct)' -F
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action sync pull; and not __dotm_seen --dry-run' -l dry-run -d 'Preview without writing'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action sync pull; and not __dotm_seen --delete' -l delete -d 'Allow removing missing files from a recursive source'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action sync pull; and not __dotm_seen --allow-shared' -l allow-shared -d 'Allow updating shared sources'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action sync pull; and not __dotm_seen --secret' -l secret -d 'Allow encrypted whole-file updates'

for command in status doctor
    complete -c __dotm_completion_context -n "__dotm_at $command" -s h -l help -d 'Show help'
    complete -c __dotm_completion_context -n "__dotm_options; and __dotm_command $command; and not __dotm_seen --json" -l json -d 'Print JSON'
end
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command status; and not __dotm_seen --history' -l history -d 'Show recent runs (default: 5, max: 100)'
complete -c __dotm_completion_context -n '__dotm_command status; and __dotm_history_value' -a '5 10 20 50 100'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command status; and not __dotm_seen --no-workspace' -l no-workspace -d 'Skip workspace and bundle cache comparison'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command status; and not __dotm_seen --verbose' -l verbose -d 'Show failures and pending details'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command doctor; and not __dotm_seen --strict' -l strict -d 'Fail on warnings'

complete -c __dotm_completion_context -n '__dotm_at config' -a get -d 'Read a local setting'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action_or_default config get; and not __dotm_seen --json' -l json -d 'Print JSON'
complete -c __dotm_completion_context -n '__dotm_at config' -a set -d 'Set a local setting'
complete -c __dotm_completion_context -n '__dotm_at config' -a unset -d 'Remove a local setting'
complete -c __dotm_completion_context -n '__dotm_at config get; or __dotm_at config set; or __dotm_at config unset' -a 'host aur_user repo jobs color icons confirm'
complete -c __dotm_completion_context -n '__dotm_at config set host' -a '(__dotm_workspace_names hosts)'
complete -c __dotm_completion_context -n '__dotm_at config set aur_user' -a '(__fish_complete_users | string match -rv "^root(\\t|\$)")'
complete -c __dotm_completion_context -n '__dotm_at config set repo' -a '(__dotm_repo_directories)'
complete -c __dotm_completion_context -n '__dotm_at config set color' -a 'auto always never'
complete -c __dotm_completion_context -n '__dotm_at config set icons' -a 'auto unicode emoji ascii never'
complete -c __dotm_completion_context -n '__dotm_at config set confirm' -a 'true false'

complete -c __dotm_completion_context -n '__dotm_at env' -a exec -d 'Run a program'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action env export; and not __dotm_seen --shell' -l shell -x -a 'fish sh' -d 'Choose shell syntax'
complete -c __dotm_completion_context -n '__dotm_at env' -a export -d 'Print shell assignments'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action_or_default env default; and not __dotm_seen --json' -l json -d 'Print JSON'
complete -c __dotm_completion_context -n '__dotm_at env; or __dotm_at env exec' -a -- -d 'Start the program and its arguments'
complete -c __dotm_completion_context -n '__dotm_command env; and not __dotm_action env export; and __dotm_seen --' -a '(__dotm_exec)'

function __dotm_init_destination
    if __dotm_seen --new
        not __dotm_seen positional
    else
        __dotm_seen positional; and not __dotm_seen second-positional
    end
end
complete -c __dotm_completion_context -n '__dotm_command init; and not __dotm_seen option-value; and __dotm_file_operand; and __dotm_init_destination' -a '(__dotm_directories)'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command init; and not __dotm_seen --new -i --identity --aur-user second-positional' -l new -d 'Create a local workspace'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command init import; and not __dotm_seen --json' -l json -d 'Print JSON'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command import; and not __dotm_seen --dry-run' -l dry-run -d 'Preview the import without writing files'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command init; and not __dotm_seen --host' -l host -x -a '(__dotm_workspace_names hosts)' -d 'Preset the local logical host'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command init; and __dotm_seen positional; and not __dotm_seen --new --aur-user' -l aur-user -x -a '(__fish_complete_users | string match -rv "^root(\\t|\$)")' -d 'Preset the non-root AUR build account'
__dotm_path_option '__dotm_options; and __dotm_command init; and __dotm_seen positional; and not __dotm_seen -- --new -i --identity' '' -s i -l identity -d 'Import the workspace age private key'

complete -c __dotm_completion_context -n '__dotm_at repo; or __dotm_at repo push; or __dotm_at repo status; or __dotm_at repo pull' -s h -l help -d 'Show help'
complete -c __dotm_completion_context -n '__dotm_at repo' -a status -d 'Show configuration repository status'
complete -c __dotm_completion_context -n '__dotm_at repo' -a pull -d 'Update the workspace from its configured Git upstream'
complete -c __dotm_completion_context -n '__dotm_at repo' -a push -d 'Commit and push local repository changes'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action_or_default repo status; and not __dotm_seen --fetch' -l fetch -d 'Fetch the configured Git upstream'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action repo pull; and not __dotm_seen --rebase' -l rebase -d 'Rebase local commits if the branches diverged'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action repo pull; and not __dotm_seen --dry-run' -l dry-run -d 'Fetch and preview without changing the worktree, index or HEAD'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action_or_default repo status pull push; and not __dotm_seen --json' -l json -d 'Output machine-readable JSON'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action repo push; and not __dotm_seen -m --message' -s m -l message -x -d 'Use a custom commit message'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action repo push; and not __dotm_seen --no-push' -l no-push -d 'Commit locally without pushing'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_action repo push; and not __dotm_seen --dry-run' -l dry-run -d 'Preview without modifying Git state or remote'

__dotm_path_operand '__dotm_command import; and not __dotm_seen positional option-value; and __dotm_file_operand'
complete -c __dotm_completion_context -n '__dotm_command import; and __dotm_seen positional; and not __dotm_seen second-positional option-value; and __dotm_file_operand' -a '(__dotm_import_targets)'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command import; and not __dotm_seen -- --user' -l user -x -a '(__fish_complete_users)' -d 'Local source account'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command import; and not __dotm_seen -- --as --secret' -l as -x -d 'Use a relative name for the accompanying source'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command import; and not __dotm_seen -- --secret --as --exclude' -l secret -x -a '(__dotm_secret_paths)' -d 'Write to a workspace-relative .age path'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command import; and not __dotm_seen -- --secret' -l exclude -x -d 'Skip entries matching a glob when importing a directory'

complete -c __dotm_completion_context -n '__dotm_at secret; or __dotm_at secret key' -s h -l help -d 'Show help'
complete -c __dotm_completion_context -n '__dotm_at secret' -a key -d 'Manage the workspace key'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_subaction secret key public; and not __dotm_seen --json' -l json -d 'Print JSON'
complete -c __dotm_completion_context -n '__dotm_options; and __dotm_subaction secret key rotate; and not __dotm_seen --dry-run' -l dry-run -d 'Check rotation without writing'
complete -c __dotm_completion_context -n '__dotm_at secret key' -a init -d 'Initialize the workspace key pair'
complete -c __dotm_completion_context -n '__dotm_at secret key' -a public -d 'Print the workspace public key'
complete -c __dotm_completion_context -n '__dotm_at secret key' -a import -d 'Import a workspace private key'
complete -c __dotm_completion_context -n '__dotm_at secret key' -a export -d 'Export an encrypted private key'
complete -c __dotm_completion_context -n '__dotm_at secret key' -a rotate -d 'Rotate the key and re-encrypt all items'
__dotm_path_operand '__dotm_subaction secret key import export; and not __dotm_seen positional option-value; and __dotm_file_operand'
__dotm_path_option '__dotm_options; and __dotm_subaction secret key init import export rotate; and not __dotm_seen -- -i --identity' '' -s i -l identity -d 'Select the workspace private key file'

complete -c __dotm_completion_context -n '__dotm_at secret' -a encrypt -d 'Encrypt input to a local .age file'
complete -c __dotm_completion_context -n '__dotm_at secret' -a decrypt -d 'Decrypt an age file'
complete -c __dotm_completion_context -n '__dotm_at secret' -a edit -d 'Create or edit an encrypted item'
complete -c __dotm_completion_context -n '__dotm_action secret encrypt edit; and not __dotm_seen positional option-value; and __dotm_file_operand' -a '(__dotm_local_ciphertext_paths)'
__dotm_path_operand '__dotm_action secret decrypt; and not __dotm_seen positional option-value; and __dotm_file_operand'
__dotm_path_option '__dotm_options; and __dotm_action secret encrypt; and not __dotm_seen -- --from-file' '' -l from-file -d 'Read plaintext from a file'
__dotm_path_option '__dotm_options; and __dotm_action secret decrypt edit; and not __dotm_seen -- -i --identity' '' -o i -l identity -d 'Use a specific identity file'
__dotm_path_option '__dotm_options; and __dotm_action secret decrypt; and not __dotm_seen -- -o --output' '' -o o -l output -d 'Write plaintext to a file'

complete -c __dotm_completion_context -n '__dotm_options; and __dotm_command plan apply; and __dotm_seen --bundle; and not __dotm_seen --strict-bundle' -l strict-bundle -d 'Require the specified current bundle'

complete -c dotm -f -a '(__dotm_candidates)'
