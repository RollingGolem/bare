// Every tool in one program, so that they share their code on disk and in memory. It acts by the name it's called with.
#![no_std]
#![no_main]
extern crate alloc;
use bare::cli;
bare::program!(main, true);

type Main = fn(&[&'static [u8]]) -> i32;
static TOOLS: &[(&str, Main)] = &[
    ("basename", files::names::main),
    ("cat", files::cat::main),
    ("dir", files::ls::main),
    ("dircolors", files::dircolors::main),
    ("dirname", files::names::main),
    ("du", files::du::main),
    ("egrep", grep::main),
    ("fgrep", grep::main),
    ("find", find::main),
    ("git", git::main),
    ("grep", grep::main),
    ("head", files::head::main),
    ("ls", files::ls::main),
    ("pathchk", files::names::main),
    ("pwd", files::names::main),
    ("python", py::main),
    ("python3", py::main),
    ("readlink", files::names::main),
    ("realpath", files::names::main),
    ("rg", grep::rg::main),
    ("sed", sed::main),
    ("tail", files::tail::main),
    ("vdir", files::ls::main),
    ("wc", files::wc::main),
    ("xargs", find::xargs::main),
];
/// Git's own parts are links to git, too: git-upload-pack and so on.
fn tool(n: &[u8]) -> Option<Main> { let n = if cli::base(n).starts_with(b"git-") { b"git" } else { n }; TOOLS.iter().find(|t| t.0.as_bytes() == cli::base(n)).map(|t| t.1) }
unsafe fn main(argc: i32, argv: *const *const u8, envp: *const *const u8) -> i32 {
    let mut args = cli::args(argc, argv);
    let mut run = args.first().and_then(|n| tool(n));
    // Called by another name, as with `exec -a`: the file's name tells.
    if run.is_none() { run = cli::file(envp).and_then(tool); }
    // `bare TOOL ...`
    if run.is_none() && args.len() > 1 { run = tool(args[1]); if run.is_some() { args.remove(0); } }
    let Some(run) = run else {
        let bad = args.len() > 1;
        let list: alloc::vec::Vec<u8> = TOOLS.iter().flat_map(|t| [t.0.as_bytes(), b"\n"].concat()).collect();
        let _ = bare::sys::write_all(1 + bad as i32, &[b"bare is these tools, by the names of links to it or as `bare NAME ...`:\n", &list[..]].concat());
        return if bad { 127 } else { 0 };
    };
    cli::set_name(args[0]);
    cli::locale();
    run(&args)
}
