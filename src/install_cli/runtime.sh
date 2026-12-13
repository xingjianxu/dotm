# shellcheck shell=bash
# G1 supports the preview and preflight. I1 supplies the installation routine.

install_main() {
    local plan=0 mode=auto archive='' identity='' unlock=0 preserve=0
    local -a devices=() format_disks=()
    if [[ ${1:-} == plan ]]; then
        plan=1
        shift
    fi
    if [[ ${1:-} == --help || ${1:-} == -h ]]; then
        printf '%s\n' 'Usage: bash SCRIPT [plan] [--online | --offline] [--resources PATH]' \
            '       [--identity PATH] [--device DISK=PATH ...] [--preserve-data | --format-data DISK ...]' \
            '       plan accepts --unlock to validate the included identity interactively.'
        return 0
    fi
    while (($#)); do
        case $1 in
            --online|--offline)
                [[ $mode == auto ]] || { install_error 'select only one installation mode'; return 1; }
                mode=${1#--}
                shift
                ;;
            --resources|--identity|--device|--format-data)
                [[ ${2:-} && $2 != --* ]] || { install_error "$1 requires a value"; return 1; }
                case $1 in
                    --resources)
                        [[ -z $archive ]] || { install_error '--resources was provided twice'; return 1; }
                        archive=$2 ;;
                    --identity)
                        [[ -z $identity ]] || { install_error '--identity was provided twice'; return 1; }
                        identity=$2 ;;
                    --device) devices+=(--device "$2") ;;
                    --format-data) format_disks+=(--format-data "$2") ;;
                esac
                shift 2
                ;;
            --preserve-data)
                ((preserve == 0)) || { install_error '--preserve-data was provided twice'; return 1; }
                preserve=1
                shift
                ;;
            --unlock)
                ((plan && !unlock)) || { install_error '--unlock is accepted once with plan'; return 1; }
                unlock=1
                shift
                ;;
            *) install_error "unknown argument $1"; return 1 ;;
        esac
    done
    local -a policies=()
    if ((preserve)); then
        (("${#format_disks[@]}" == 0)) ||
            { install_error '--preserve-data and --format-data are mutually exclusive'; return 1; }
        policies+=(--preserve-data)
    fi
    install_select_resources "$mode" "$archive" || return
    if (( !plan || unlock )) || [[ -n $identity ]]; then
        install_unlock "$identity" || return
    fi
    install_plan "${devices[@]}" "${policies[@]}" "${format_disks[@]}" || return
    if (( !plan )); then
        install_error 'installation execution is unavailable in this build; use plan'
    fi
}
