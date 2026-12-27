# bare

Why is software so much slower than it has to be? Why does it take more space, and more memory?

These are everyday tools written again, as small and fast as the hardware allows. **Nothing in them comes from outside**: no packages, no C library. They only use [our own library](lib), which grows as the tools need it. Each is one static file for x86-64 Linux.

| Tool | Size | |
|---|---|---|
| [grep](grep) | 279 KB | GNU grep's options and output, on every processor |
| [agentsh](sh/NOTES.md) | 733 KB | A bash-compatible shell that reports failures hidden by an exit status |

`./build.sh` puts them in `bin/`. It needs Rust, and nothing else.

They go by the names of the tools they replace, because those are the names that people, scripts and AI agents use. On Fedora, `./package.sh grep install` swaps the system's grep for ours, and `sudo dnf swap --allowerasing bare-grep grep` swaps it back. [agents.sh](agents.sh) does the same inside Claude Code, which brings its own grep.

## grep

Median milliseconds on a busy Ryzen 7 7800X3D. The folder has 8,372 files, 819 MB.

| | bare | GNU 3.12 | ripgrep 15.2 | bgrep 0.1.9 |
|---|---|---|---|---|
| 1 line piped | **0.22** | 0.53 | 1.43 | 0.87 |
| 2 MB, regex | **0.85** | 2.17 | 2.28 | 3.20 |
| 160 MB, rare word | **5.0** | 44.6 | 16.9 | 8.3 |
| 160 MB, `-ci` | **7.5** | 156 | 101 | 14.6 |
| 160 MB, regex | **5.9** | 97.3 | 60.6 | 35.3 |
| Folder, literal | **9.7** | 154 | 14.4 | 10.6 |
| Folder, regex | **11.2** | 183 | 15.3 | 12.4 |
| Folder, `-li` | 12.0 | 253 | 14.9 | **10.7** |
| Folder, 168,000 matches | 23.3 | 227 | 32.7 | **16.5** |
| Peak memory, 1 line | **0.13 MB** | 2.6 MB | 6.1 MB | 6.1 MB |

ripgrep and bgrep print a folder's results in a different order each time. Ours, like GNU's, never changes.

On 23,574 different searches that coding agents really ran, output, messages and exit status were the same as GNU grep's every time.
