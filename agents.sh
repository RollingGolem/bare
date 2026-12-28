# Claude Code sources CLAUDE_ENV_FILE before each command. Leave its functions intact after undo.
[[ /usr/bin/grep -ef /usr/bin/bare ]] || return 0

# Claude Code turns these into functions that run copies of bfs, ugrep and ripgrep in its own program.
unalias grep find rg 2>/dev/null || :
unset -f find rg
# This keeps that function's habits: folders are searched without what .gitignore names, binary files and version control.
grep() { command grep --ignore-files -I --exclude-dir=.git --exclude-dir=.svn --exclude-dir=.hg --exclude-dir=.bzr --exclude-dir=.jj --exclude-dir=.sl "$@"; }
