# Claude Code sources CLAUDE_ENV_FILE before each command. Leave its functions intact after undo.
[[ /usr/bin/grep -ef /usr/bin/bare ]] || return 0

# Keep Claude's safety checks when routing its bundled commands through PATH.
unalias grep find rg 2>/dev/null || :
unset -f rg
find() {
    local +i arg prune= delete=
    for arg do
        case $arg in -prune) prune=1 ;; -delete) delete=1 ;; esac
    done
    if [[ $prune && $delete ]]; then
        echo 'find: -delete implies -depth and defeats -prune. Nothing was deleted.' >&2
        return 2
    fi
    command find "$@"
}
grep() {
    local +i arg value=
    for arg do
        case $arg in
            --) [[ $value ]] || break; value= ;;
            -?*)
                if [[ -e "./${arg%%/*}" || -L "./${arg%%/*}" ]]; then
                    printf 'grep: %s matches a local filename. Use ./ before filenames or spell the option another way.\n' "$arg" >&2
                    return 2
                fi
                case $arg in -*[!EFGHLPRchilnoqrsvwx]*) value=1 ;; *) value= ;; esac ;;
            *) value= ;;
        esac
    done
    command grep --ignore-files -I --exclude-dir=.git --exclude-dir=.svn --exclude-dir=.hg --exclude-dir=.bzr --exclude-dir=.jj --exclude-dir=.sl "$@"
}
