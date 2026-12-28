# py

A prototype: Python for the scripts that agents write, on `lib` alone. It runs the tree of the script directly and starts in 0.1 ms.

Output and files wait until the script ends. When something comes up that it doesn't know, or that fails, it drops them and the original (`/usr/libexec/bare/python3` or `/usr/bin/python3`) runs the script from the start. So exceptions are never its own business, and `try` just runs its body. With `BARE_PY_ONLY=1` it says why and exits with 125 instead.

`compare.py FILE` runs a JSON list of scripts with both, in a sandbox.

Before it could replace anything: loops are 1.5 to 2.5 times slower than the original's, output of a long script shows only at the end, and classes, `yield`, numpy and most of the standard library go to the original.
