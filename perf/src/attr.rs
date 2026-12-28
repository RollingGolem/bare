use super::*;

const HW: &[(&str,&str)] = &[
    ("cycles","CPU_CYCLES"), ("instructions","INSTRUCTIONS"), ("cache-references","CACHE_REFERENCES"),
    ("cache-misses","CACHE_MISSES"), ("branches","BRANCH_INSTRUCTIONS"), ("branch-misses","BRANCH_MISSES"),
    ("bus-cycles","BUS_CYCLES"), ("stalled-cycles-frontend","STALLED_CYCLES_FRONTEND"),
    ("stalled-cycles-backend","STALLED_CYCLES_BACKEND"), ("ref-cycles","REF_CPU_CYCLES"),
];
const SW: &[(&str,&str)] = &[
    ("cpu-clock","CPU_CLOCK"), ("task-clock","TASK_CLOCK"), ("page-faults","PAGE_FAULTS"),
    ("context-switches","CONTEXT_SWITCHES"), ("cpu-migrations","CPU_MIGRATIONS"),
    ("minor-faults","PAGE_FAULTS_MIN"), ("major-faults","PAGE_FAULTS_MAJ"),
    ("alignment-faults","ALIGNMENT_FAULTS"), ("emulation-faults","EMULATION_FAULTS"), ("dummy","DUMMY"),
    ("unknown-software","BPF_OUTPUT"), ("unknown-software","CGROUP_SWITCHES"),
];
const FLAGS: &str = "disabled inherit pinned exclusive exclude_user exclude_kernel exclude_hv exclude_idle mmap comm freq inherit_stat enable_on_exec task watermark precise_ip - mmap_data sample_id_all exclude_host exclude_guest exclude_callchain_kernel exclude_callchain_user mmap2 comm_exec use_clockid context_switch write_backward namespaces ksymbol bpf_event aux_output cgroup text_poke build_id inherit_thread remove_on_exec sigtrap";
const SAMPLE: &str = "IP TID TIME ADDR READ CALLCHAIN ID CPU PERIOD STREAM_ID RAW BRANCH_STACK REGS_USER STACK_USER IDENTIFIER REGS_INTR DATA_SRC WEIGHT PHYS_ADDR AUX CGROUP DATA_PAGE_SIZE CODE_PAGE_SIZE WEIGHT_STRUCT";
const BRANCH: &str = "USER KERNEL HV ANY ANY_CALL ANY_RETURN IND_CALL ABORT_TX IN_TX NO_TX COND CALL_STACK IND_JUMP CALL NO_FLAGS NO_CYCLES TYPE_SAVE HW_INDEX PRIV_SAVE COUNTERS";

pub struct Event {
    pub kind: u32, pub config: u64, pub period: u64, pub sample: u64, pub read: u64, pub flags: u64,
    pub name: String, pub ids: Vec<u64>, pub group: Option<(String, usize)>, pub trace: Option<trace::Trace>,
    pub attr: [u8; 144],
}

fn bits(out: &mut String, mask: u64, names: &str) {
    let mut sep = "";
    for (i,name) in names.split(' ').enumerate() {
        if mask >> i & 1 == 0 { continue; }
        out.push_str(sep);
        out.push_str(name);
        sep = "|";
    }
}

impl Event {
    pub fn new(raw: &[u8], ids: Vec<u64>) -> Option<Self> {
        let mut b = Bytes(raw);
        let kind = b.word()?;
        let size = b.word()? as usize;
        if !matches!(size, 64|72|80|96|104|112|120|128|136|144) || size > raw.len() || raw.len() > 144
            || raw[size..].iter().any(|&v| v != 0) { return None; }
        let (config, period, sample, read, flags) = (b.long()?, b.long()?, b.long()?, b.long()?, b.long()?);
        if kind > 4 || sample >> 25 != 0 || read >> 5 != 0 || flags >> 38 != 0
            || sample & 16 != 0 && read & 4 == 0 { return None; }
        let mut attr = [0;144];
        attr[..size].copy_from_slice(&raw[..size]);
        if attr[110..112] != [0;2] || attr[116..120] != [0;4] { return None; }
        Some(Self { kind, config, period, sample, read, flags, name: String::new(), ids, group: None, trace: None, attr })
    }

    pub fn long(&self, offset: usize) -> u64 {
        u64::from_le_bytes(*self.attr[offset..].first_chunk().unwrap())
    }

    fn hardware(&self) -> Option<(&'static str, &'static str)> {
        (if self.kind == 0 { HW } else { SW }).get(self.config as usize).copied()
    }

    fn cache(&self, verbose: bool) -> Option<String> {
        let &(unit, code) = [("L1-dcache","L1D"),("L1-icache","L1I"),("LLC","LL"),("dTLB","DTLB"),
            ("iTLB","ITLB"),("branch","BPU"),("node","NODE")].get(self.config as u8 as usize)?;
        let &(op, action) = [("load","READ"),("store","WRITE"),("prefetch","PREFETCH")].get((self.config >> 8) as u8 as usize)?;
        let &(suffix,result) = [("s","ACCESS"),("-misses","MISS")].get((self.config >> 16) as usize)?;
        if !verbose && (matches!(code, "BPU"|"ITLB") && op != "load" || code == "L1I" && op == "store") { return None; }
        Some(if verbose { format!("PERF_COUNT_HW_CACHE_RESULT_{result} | PERF_COUNT_HW_CACHE_OP_{action} | PERF_COUNT_HW_CACHE_{code}") }
            else { format!("{unit}-{op}{suffix}") })
    }

    pub fn set_name(&mut self) -> Option<()> {
        if !self.name.is_empty() { return Some(()); }
        self.name = match self.kind {
            0 | 1 => self.hardware()?.0.to_owned(),
            2 => return None,
            3 => self.cache(false)?,
            4 => format!("raw 0x{:x}", self.config),
            _ => return None,
        };
        let mask = self.flags;
        let start = self.name.len();
        if mask & 112 != 0 {
            for (exclude, letter) in [(32,'k'),(16,'u'),(64,'h')] {
                if mask & exclude == 0 { self.name.push(letter); }
            }
        }
        for _ in 0..(mask >> 15 & 3) { self.name.push('p'); }
        match mask >> 19 & 3 { 1 => self.name.push('G'), 2 => self.name.push('H'), _ => () }
        if self.name.len() != start { self.name.insert(start, ':'); }
        Some(())
    }

    pub fn describe(&self, out: &mut String, sep: &str) -> Option<()> {
        let ty = ["HARDWARE","SOFTWARE","TRACEPOINT","HW_CACHE"].get(self.kind as usize)?;
        let size = self.attr[4];
        write!(out,"type{sep}{} (PERF_TYPE_{ty}), size{sep}{size}, config{sep}",self.kind).ok()?;
        if self.config == 0 { out.push('0'); } else { write!(out,"{:#x}",self.config).ok()?; }
        match self.kind {
            0 | 1 => write!(out," (PERF_COUNT_{}_{})",if self.kind == 0 { "HW" } else { "SW" },self.hardware()?.1).ok()?,
            3 => write!(out," ({})",self.cache(true)?).ok()?,
            _ => (),
        }
        if self.period != 0 { write!(out,", {{ sample_period, sample_freq }}{sep}{}",self.period).ok()?; }
        let s = self.sample;
        if s != 0 {
            if s == 1 << 17 { return None; }
            write!(out,", sample_type{sep}").ok()?;
            let order = (s & 0x3fff) | (s & 0x10000) >> 2 | (s & 0x40000) >> 3 | (s & 0x8000) << 1
                | (s & 0x4000) << 3 | (s & !0x7ffff) >> 1;
            bits(out, order, SAMPLE);
        }
        if self.read != 0 {
            write!(out,", read_format{sep}").ok()?;
            bits(out, self.read, "TOTAL_TIME_ENABLED TOTAL_TIME_RUNNING ID GROUP LOST");
        }
        for (i,name) in FLAGS.split(' ').enumerate() {
            let n = match i { 15 => self.flags >> i & 3, 16 => 0, _ => self.flags >> i & 1 };
            if n != 0 { write!(out,", {name}{sep}{n}").ok()?; }
        }
        let word = |p| self.long(p) as u32 as u64;
        let branch = self.long(72);
        if word(52) != 0 || branch >> 20 != 0 { return None; }
        for (name,value,hex) in [
            ("{ wakeup_events, wakeup_watermark }",word(48),false), ("{ bp_addr, config1 }",self.long(56),true),
            ("{ bp_len, config2 }",self.long(64),true), ("branch_sample_type",branch,false),
            ("sample_regs_user",self.long(80),true), ("sample_stack_user",word(88),false), ("clockid",word(92),false),
            ("sample_regs_intr",self.long(96),true), ("aux_watermark",word(104),false), ("sample_max_stack",word(108) & 65535,false),
            ("aux_sample_size",word(112),false), ("sig_data",self.long(120),false),
        ] {
            if value == 0 { continue; }
            write!(out,", {name}{sep}").ok()?;
            if name == "branch_sample_type" { bits(out, value, BRANCH); }
            else if hex { write!(out,"{value:#x}").ok()?; }
            else { write!(out,"{value}").ok()?; }
        }
        Some(())
    }
}

impl File {
    pub fn group(&self, out: &mut String, idx: usize) -> usize {
        let e = &self.events[idx];
        let Some((name,n)) = &e.group else { out.push_str(&e.name); return 1; };
        if name != "{anon_group}" { out.push_str(name); }
        out.push('{');
        for (j,ev) in self.events[idx..idx+n].iter().enumerate() {
            if j != 0 { out.push(','); }
            out.push_str(&ev.name);
        }
        out.push('}');
        *n
    }

    pub fn evlist(&self, o: &Options, out: &mut String) -> Option<()> {
        let mut i = 0;
        while i < self.events.len() {
            let e = &self.events[i];
            if o.group { i += self.group(out, i); }
            else {
                out.push_str(&e.name);
                if o.verbose || o.freq || o.trace_fields { out.push_str(": "); }
                if o.verbose { e.describe(out, ": ")?; }
                else if o.freq {
                    let kind = if e.flags & 1024 != 0 { "freq" } else { "period" };
                    write!(out,"sample_{kind}={}",e.period).ok()?;
                }
                if o.trace_fields {
                    if o.verbose || o.freq { out.push_str(", "); }
                    if let Some(t) = &e.trace { t.names(out); }
                    else { out.push_str("(not a tracepoint)"); }
                }
                i += 1;
            }
            out.push('\n');
        }
        if !o.group && self.events.iter().any(|e| e.group.is_some()) {
            out.push_str("# Tip: use 'perf evlist -g' to show group information\n");
        }
        if !o.trace_fields && self.events.iter().any(|e| e.trace.is_some()) {
            out.push_str("# Tip: use 'perf evlist --trace-fields' to show fields for tracepoint events\n");
        }
        Some(())
    }
}
