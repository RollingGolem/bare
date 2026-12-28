# perf

Reads uncompressed x86-64 `PERFILE2` files owned by the caller, with output redirected. `evlist`, `report --header-only` and `script --header-only` skip the sample data. Add `-I` to a header query for topology.

`report --stdio` handles `--stats`, `--tasks` and quiet (`-q`) summaries by command, thread, CPU, DSO, address, unresolved symbol or trace. `script` handles field selection, timestamps, recorded call chains, task and mapping events, and simple embedded tracepoint formats including scheduler switches and wakeups. Both support time, CPU, command and thread filters.

Collection, `stat`, stdin, custom configuration, interactive reports, ordinary reports with live warnings and tips, symbol lookup, unwinding and unsupported formats go to the original before output. Large scripts validate the records before replaying them in bounded chunks. `BARE_ONLY=1` makes handoffs exit 125.
