# Gives agents our tools under the names they already use. Claude Code runs this before each command: set
# CLAUDE_ENV_FILE to this file's path under "env" in ~/.claude/settings.json.

# Claude Code turns these into functions that run copies of bfs, ugrep and ripgrep in its own program.
unalias grep find rg 2>/dev/null
unset -f find rg
# This keeps that function's habits: folders are searched without what .gitignore names, binary files and version control.
grep() { command grep --ignore-files -I --exclude-dir=.git --exclude-dir=.svn --exclude-dir=.hg --exclude-dir=.bzr --exclude-dir=.jj --exclude-dir=.sl "$@"; }
