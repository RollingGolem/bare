use super::*;
use Key::*;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Key {
    Pid, Tid, Ppid, Pgid, Sid, Tpgid, Threads, Tty, ShortTty, State, Stat, Flags, Id(usize, bool),
    Comm, Cmd, Fname, Exe, Environ, Cgroup, Cgname, Docker, Lxc, Systemd(Arg), Label, Groups(bool), Wchan,
    Cpu, Percent, Permille, Util(bool), Time, Times, BsdTime, Elapsed, Seconds, Start, ShortStart, BsdStart, LongStart,
    Rss, SgiRss, Pmem, Vsz, Vsize, Size, Sz, Text, Data, Bytes, Limit, Minor, Major, Nice, Pri(i32, bool), Processor, Numa, Running, Policy, Class(bool), Rt,
    Signal(usize), Mask, Caps, Pointer(u8), Ns(Arg), Io(Arg), Smap(Arg), File(Arg), Fds, Auto(bool), Sample(u8), Noop, Placeholder, Literal,
}
impl Key {
    pub(super) fn text(self) -> bool {
        matches!(self, Comm | Cmd | Exe | Environ | Cgroup | Cgname | Groups(_) | Sample(4..))
    }
    pub(super) fn left(self, numeric: bool) -> bool {
        self.text() || matches!(self, State | Stat | Fname | Tty | ShortTty | Class(true) | Label | SgiRss | Docker | Lxc | Systemd(_) | Literal | Noop)
            || matches!(self, Sample(0 | 1)) || !numeric && matches!(self, Id(_, true) | Wchan)
    }
    pub(super) fn scope(self) -> u8 {
        match self {
            Pid | Ppid | Pgid | Sid | Tpgid | Threads | Tty | ShortTty | Comm | Cmd | Fname | Exe | Cgroup | Cgname | Rss | Pmem | Vsz
                | Vsize | Size | Sz | Text | Data | Bytes | Fds | Groups(_) | Pointer(0) | Smap(_) | SgiRss | Environ => 1,
            Tid | State | Stat | Nice | Pri(..) | Processor | Running | Policy | Class(_) | Rt | Wchan | Signal(1..=3)
                | Mask | Caps | Pointer(_) | Io(_) | File(b"oom_score" | b"oom_score_adj") => 2,
            _ => 0,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Column { pub key: Key, pub title: Arg, pub width: usize }

pub(super) fn fields(name: &[u8]) -> Option<Arg> {
    Some(match name {
        b"DefBSD" => b"pid,tname,stat,bsdtime,args",
        b"DefSysV" => b"pid,tname,time,cmd",
        b"END_BSD" => b"state,tname,cputime,comm",
        b"END_SYS5" => b"state,tname,time,command",
        b"FLASK_context" => b"pid,context,command",
        b"OL_X" => b"pid,stackp,esp,eip,tmout,alarm,stat,tname,bsdtime,args",
        b"OL_j" => b"ppid,pid,pgid,sid,tname,tpgid,stat,uid,bsdtime,args",
        b"OL_l" => b"f,uid,pid,ppid,priority,ni,vsz,rss,wchan,stat,tname,bsdtime,args",
        b"OL_s" => b"uid,pid,pending,blocked,ignored,caught,stat,tname,bsdtime,args",
        b"OL_u" => b"user,pid,pcpu,pmem,vsz,rss,tname,stat,start_time,bsdtime,args",
        b"OL_v" => b"pid,tname,stat,bsdtime,maj_flt,m_trs,drs,rss,pmem,args",
        b"Std_f" => b"uid_hack,pid,ppid,c,stime,tname,time,cmd",
        b"Std_fl" => b"f,s,uid_hack,pid,ppid,c,opri,ni,addr,sz,wchan,stime,tname,time,cmd",
        b"Std_l" => b"f,s,uid,pid,ppid,c,opri,ni,addr,sz,wchan,tname,time,ucmd",
        b"DFMT" => b"pid,tname,state,cputime,cmd",
        b"F5FMT" => b"uname,pid,ppid,c,start,tname,time,cmd",
        b"L5FMT" => b"f,state,uid,pid,ppid,c,pri,nice,addr,sz,wchan,tt,time,ucmd",
        b"LFMT" => b"uid,pid,ppid,cp,pri,nice,vsz,rss,wchan,state,tname,cputime,command",
        b"UFMT" => b"uname,pid,pcpu,pmem,vsz,rss,tt,state,start,time,command",
        _ => return None,
    })
}

// The parser and the list printed by ps L share the same names and titles.
macro_rules! columns {
    ($s:ident, $pid:ident; $( $($name:literal)|+ => ($key:expr,$title:literal,$width:expr), )+) => {
        pub(super) fn column($s: Arg, $pid: usize) -> Option<Column> {
            let (key, title, width) = match $s {
                $( $($name)|+ => ($key,$title,$width), )+
                _ => return None,
            };
            Some(Column { key, title: title.as_bytes(), width })
        }

        pub(super) fn list() -> i32 {
            let names: &mut [Arg] = &mut [$( $($name,)+ )+];
            names.sort_unstable();
            let mut out = Vec::new();
            for &name in names.iter() {
                let c = column(name, 5).unwrap();
                if matches!(c.key, Noop | Placeholder) { continue; }
                for (text, n) in [(name, 12), (c.title, 8)] {
                    if n == 8 { out.push(b' '); }
                    out.extend(&text[..text.len().min(n)]);
                    spaces(&mut out, n.saturating_sub(text.len()));
                }
                out.push(b'\n');
            }
            cli::write(&out);
            0
        }
    }
}

columns!(s, pid;
    b"pid" => (Pid,"PID",pid), b"tgid" => (Pid,"TGID",pid), b"ppid" => (Ppid,"PPID",pid),
    b"pgid" => (Pgid,"PGID",pid), b"pgrp" => (Pgid,"PGRP",pid), b"tpgid" => (Tpgid,"TPGID",pid),
    b"sid" => (Sid,"SID",pid), b"sess" | b"session" => (Sid,"SESS",pid),
    b"tid" => (Tid,"TID",pid), b"lwp" => (Tid,"LWP",pid), b"spid" => (Tid,"SPID",pid),
    b"nlwp" => (Threads,"NLWP",4), b"thcount" => (Threads,"THCNT",5),
    b"tty" | b"tt" => (Tty,"TT",8), b"tty8" | b"tname" | b"longtname" => (Tty,"TTY",8), b"tty4" => (ShortTty,"TTY",4),
    b"state" | b"s" => (State,"S",1), b"stat" => (Stat,"STAT",4), b"f" | b"flag" | b"flags" => (Flags,"F",1),
    b"comm" | b"ucomm" => (Comm,"COMMAND",15), b"ucmd" => (Comm,"CMD",15), b"fname" => (Fname,"COMMAND",8),
    b"args" | b"command" => (Cmd,"COMMAND",27), b"cmd" => (Cmd,"CMD",27), b"exe" => (Exe,"EXE",27),
    b"cgroup" => (Cgroup,"CGROUP",27), b"cgname" => (Cgname,"CGNAME",27),
    b"docker" => (Docker,"DOCKER",12), b"lxc" => (Lxc,"LXC",8), b"environ" => (Environ,"ENVIRONMENT",31),
    b"unit" => (Systemd(s),"UNIT",31), b"uunit" => (Systemd(s),"UUNIT",31), b"slice" => (Systemd(s),"SLICE",31),
    b"machine" => (Systemd(s),"MACHINE",31), b"ouid" => (Systemd(s),"OWNER",5),
    b"lsession" => (Systemd(s),"SESSION",11), b"seat" => (Systemd(s),"SEAT",11),
    b"label" => (Label,"LABEL",31), b"context" => (Label,"CONTEXT",31), b"zone" => (Label,"ZONE",31),
    b"wchan" | b"wname" => (Wchan,"WCHAN",6),
    b"uid" => (Id(1,false),"UID",5), b"euid" => (Id(1,false),"EUID",5), b"ruid" => (Id(0,false),"RUID",5),
    b"suid" => (Id(2,false),"SUID",5), b"svuid" => (Id(2,false),"SVUID",5), b"fuid" => (Id(3,false),"FUID",5), b"fsuid" => (Id(3,false),"FSUID",5),
    b"gid" => (Id(5,false),"GID",5), b"egid" => (Id(5,false),"EGID",5), b"rgid" => (Id(4,false),"RGID",5),
    b"sgid" => (Id(6,false),"SGID",5), b"svgid" => (Id(6,false),"SVGID",5), b"fgid" => (Id(7,false),"FGID",5), b"fsgid" => (Id(7,false),"FSGID",5),
    b"user" | b"uname" => (Id(1,true),"USER",8), b"uid_hack" => (Id(1,true),"UID",8), b"euser" => (Id(1,true),"EUSER",8),
    b"ruser" => (Id(0,true),"RUSER",8), b"suser" => (Id(2,true),"SUSER",8), b"svuser" => (Id(2,true),"SVUSER",8),
    b"fuser" => (Id(3,true),"FUSER",8), b"fsuser" => (Id(3,true),"FSUSER",8),
    b"group" => (Id(5,true),"GROUP",8), b"egroup" => (Id(5,true),"EGROUP",8), b"rgroup" => (Id(4,true),"RGROUP",8),
    b"sgroup" => (Id(6,true),"SGROUP",8), b"svgroup" => (Id(6,true),"SVGROUP",8),
    b"fgroup" => (Id(7,true),"FGROUP",8), b"fsgroup" => (Id(7,true),"FSGROUP",8),
    b"supgid" => (Groups(false),"SUPGID",20), b"supgrp" => (Groups(true),"SUPGRP",40),
    b"%cpu" | b"pcpu" => (Percent,"%CPU",4), b"cp" => (Permille,"CP",3), b"c" | b"util" => (Cpu,"C",2),
    b"cuu" => (Util(false),"%CUU",6), b"cuc" => (Util(true),"%CUC",7),
    b"atime" | b"time" | b"cputime" => (Time,"TIME",8), b"times" | b"cputimes" => (Times,"TIME",8), b"bsdtime" => (BsdTime,"TIME",6),
    b"etime" => (Elapsed,"ELAPSED",11), b"etimes" => (Seconds,"ELAPSED",7),
    b"stime" => (ShortStart,"STIME",5), b"start_time" => (ShortStart,"START",5), b"lstart" => (LongStart,"STARTED",24),
    b"start" => (Start,"STARTED",8), b"bsdstart" => (BsdStart,"START",6),
    b"%mem" | b"pmem" => (Pmem,"%MEM",4), b"rss" | b"rssize" => (Rss,"RSS",5), b"rsz" => (Rss,"RSZ",5),
    b"sgi_rss" => (SgiRss,"RSS",4), b"numa" => (Numa,"NUMA",4), b"pcaps" => (Caps,"PCAPS",16),
    b"vsz" => (Vsz,"VSZ",6), b"vsize" => (Vsize,"VSZ",6), b"sz" => (Sz,"SZ",5), b"size" => (Size,"SIZE",5), b"m_size" => (Bytes,"SIZE",5),
    b"trs" => (Text,"TRS",4), b"m_trs" => (Text,"TRS",5), b"trss" => (Text,"TRSS",4), b"tsiz" => (Text,"TSIZ",4),
    b"drs" | b"m_drs" => (Data,"DRS",5), b"dsiz" => (Data,"DSIZ",4), b"lim" => (Limit,"LIM",5),
    b"minflt" => (Minor,"MINFLT",6), b"min_flt" => (Minor,"MINFL",6),
    b"majflt" => (Major,"MAJFLT",6), b"maj_flt" => (Major,"MAJFL",6), b"pagein" => (Major,"PAGEIN",6),
    b"nice" | b"ni" => (Nice,"NI",3), b"priority" => (Pri(0,false),"PRI",3), b"pri" => (Pri(39,true),"PRI",3),
    b"opri" | b"intpri" => (Pri(60,false),"PRI",3), b"pri_api" => (Pri(-1,true),"API",3), b"pri_foo" => (Pri(-20,false),"FOO",3),
    b"pri_bar" => (Pri(1,false),"BAR",3), b"pri_baz" => (Pri(100,false),"BAZ",3),
    b"class" => (Class(true),"CLS",3), b"cls" => (Class(false),"CLS",3), b"policy" => (Class(true),"POL",3),
    b"sched" => (Policy,"SCH",3), b"rtprio" => (Rt,"RTPRIO",6), b"sgi_p" => (Running,"P",1),
    b"psr" => (Processor,"PSR",3), b"cpu" => (Processor,"CPU",3), b"cpuid" => (Processor,"CPUID",5), b"lastcpu" => (Processor,"C",3),
    b"pending" | b"sig" => (Signal(0),"PENDING",9), b"sig_pend" => (Signal(0),"SIGNAL",9), b"tsig" => (Signal(4),"PENDING",9),
    b"blocked" | b"sig_block" | b"sigmask" => (Signal(1),"BLOCKED",9),
    b"ignored" | b"sig_ignore" | b"sigignore" => (Signal(2),"IGNORED",9),
    b"caught" | b"sigcatch" => (Signal(3),"CAUGHT",9), b"sig_catch" => (Signal(3),"CATCHED",9), b"pcap" => (Mask,"PCAP",16),
    b"stackp" | b"start_stack" => (Pointer(0),"STACKP",16), b"eip" => (Pointer(1),"EIP",16), b"esp" => (Pointer(2),"ESP",16),
    b"cgroupns" => (Ns(b"ns/cgroup"),"CGROUPNS",10), b"ipcns" => (Ns(b"ns/ipc"),"IPCNS",10),
    b"mntns" => (Ns(b"ns/mnt"),"MNTNS",10), b"netns" => (Ns(b"ns/net"),"NETNS",10), b"pidns" => (Ns(b"ns/pid"),"PIDNS",10),
    b"timens" => (Ns(b"ns/time"),"TIMENS",10), b"userns" => (Ns(b"ns/user"),"USERNS",10), b"utsns" => (Ns(b"ns/uts"),"UTSNS",10),
    b"rbytes" => (Io(b"read_bytes:"),"RBYTES",5), b"wbytes" => (Io(b"write_bytes:"),"WBYTES",5),
    b"rchars" => (Io(b"rchar:"),"RCHARS",5), b"wchars" => (Io(b"wchar:"),"WCHARS",5),
    b"rops" => (Io(b"syscr:"),"ROPS",5), b"wops" => (Io(b"syscw:"),"WOPS",5), b"wcbytes" => (Io(b"cancelled_write_bytes:"),"WCBYTES",5),
    b"pss" => (Smap(b"Pss:"),"PSS",5), b"uss" => (Smap(b"Private_Clean:"),"USS",5),
    b"htprv" => (Smap(b"Private_Hugetlb:"),"HTPRV",5), b"htshr" => (Smap(b"Shared_Hugetlb:"),"HTSHR",5),
    b"oom" => (File(b"oom_score"),"OOM",4), b"oomadj" => (File(b"oom_score_adj"),"OOMADJ",5),
    b"luid" => (File(b"loginuid"),"LUID",5), b"fds" => (Fds,"FDS",3),
    b"ag_id" => (Auto(false),"AGID",5), b"ag_nice" => (Auto(true),"AGNI",4),
    b"addr_1" => (Noop,"ADDR",1), b"addr" => (Placeholder,"ADDR",4), b"tmout" | b"timeout" => (Placeholder,"TMOUT",5), b"alarm" => (Placeholder,"ALARM",5),
    b"_left" => (Sample(0),"LLLLLLLL",8), b"_left2" => (Sample(1),"L2L2L2L2",8),
    b"_right" => (Sample(2),"RRRRRRRRRRR",11), b"_right2" => (Sample(3),"R2R2R2R2R2R",11),
    b"_unlimited" => (Sample(4),"U",16), b"_unlimited2" => (Sample(5),"U2",16),
);
