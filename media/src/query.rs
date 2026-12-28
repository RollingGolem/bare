use bare::prelude::*;

macro_rules! fields {
    ($($name:ident),*) => {
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy)]
        pub enum Field { $($name),* }
        const NAMES: &[&str] = &[$(stringify!($name)),*];
        const _: () = assert!(NAMES.len() <= 64);
        impl Field { pub fn name(self) -> &'static str { NAMES[self as usize] } }
    }
}
fields! {
    index, codec_name, codec_long_name, profile, codec_type, codec_tag_string, codec_tag, mime_codec_string,
    width, height, coded_width, coded_height, has_b_frames, sample_aspect_ratio, display_aspect_ratio,
    pix_fmt, level, color_range, color_space, color_transfer, color_primaries, chroma_location, field_order, refs,
    is_avc, nal_length_size, quarter_sample, divx_packed,
    sample_fmt, sample_rate, channels, channel_layout, bits_per_sample, initial_padding,
    id, r_frame_rate, avg_frame_rate, time_base, start_pts, start_time, duration_ts, duration, bit_rate,
    max_bit_rate, bits_per_raw_sample, nb_frames, nb_read_frames, nb_read_packets, extradata_size,
    filename, nb_streams, nb_programs, nb_stream_groups, format_name, format_long_name, size, probe_score
}

#[derive(Default)]
pub struct Fields { all: bool, bits: u64 }
impl Fields {
    pub fn any(&self) -> bool { self.all || self.bits != 0 }
    pub fn has(&self, field: Field) -> bool { self.all || self.bits & (1 << field as u8) != 0 }
    fn add(&mut self, names: &'static str) -> Option<()> {
        self.all = false;
        if names.is_empty() { return Some(()); }
        for name in names.split(',') {
            let n = NAMES.iter().position(|k| name.eq_ignore_ascii_case(k))?;
            self.bits |= 1 << n;
        }
        Some(())
    }
}

#[derive(Default)]
pub struct Filter {
    all: bool,
    keys: Vec<&'static str>,
}
impl Filter {
    pub fn any(&self) -> bool { self.all || !self.keys.is_empty() }
    pub fn has(&self, key: &str) -> bool { self.all || self.keys.iter().any(|k| k.eq_ignore_ascii_case(key)) }
    fn add(&mut self, names: Option<&'static str>) -> Option<()> {
        let Some(names) = names else { self.all = true; return Some(()) };
        self.all = false;
        if names.is_empty() { return Some(()); }
        for name in names.split(',') {
            if self.keys.len() >= 64 || name.is_empty() || !name.bytes().all(|x| x.is_ascii_alphanumeric() || x == b'_') { return None; }
            self.keys.push(name);
        }
        Some(())
    }
}

#[derive(Default, PartialEq)]
pub enum Syntax { #[default] Default, Compact, Json, Flat }
#[derive(Default)]
pub enum Escape { #[default] C, Csv, None }

#[derive(Default)]
pub struct Writer {
    pub syntax: Syntax,
    pub no_keys: bool,
    pub no_sections: bool,
    pub compact: bool,
    pub sep: char,
    pub escape: Escape,
}

impl Writer {
    fn parse(spec: &str) -> Option<Self> {
        use Syntax::*;
        let (name, opts) = spec.split_once('=').unwrap_or((spec, ""));
        let mut w = Self::default();
        match name {
            "default" => (),
            "csv" => { w.syntax = Compact; w.no_keys = true; w.sep = ','; w.escape = Escape::Csv; }
            "compact" => { w.syntax = Compact; w.sep = '|'; }
            "json" => w.syntax = Json,
            "flat" => { w.syntax = Flat; w.sep = '.'; }
            _ => return None,
        }
        if !opts.is_empty() {
            for opt in opts.split(':') {
                let (k, v) = opt.split_once('=')?;
                let flag = || match v { "1" | "true" | "yes" | "on" => Some(true), "0" | "false" | "no" | "off" => Some(false), _ => None };
                match (&w.syntax, k) {
                    (Default | Compact, "nokey" | "nk") => w.no_keys = flag()?,
                    (Default, "noprint_wrappers" | "nw") => w.no_sections = flag()?,
                    (Compact, "print_section" | "p") | (Flat, "hierarchical" | "h") => w.no_sections = !flag()?,
                    (Compact, "escape" | "e") => w.escape = match v { "csv" => Escape::Csv, "none" => Escape::None, "c" => Escape::C, _ => return None },
                    (Compact | Flat, "s") | (Compact, "item_sep") | (Flat, "sep_char") => {
                        let [c] = *v.as_bytes() else { return None };
                        if !c.is_ascii_graphic() || matches!(c, b'\\' | b'\'' | b'"') { return None; }
                        w.sep = c as char;
                    }
                    (Json, "compact" | "c") => w.compact = flag()?,
                    _ => return None,
                }
            }
        }
        Some(w)
    }
}

#[derive(Default)]
pub struct Query {
    pub path: &'static str,
    pub writer: Writer,
    pub format: Fields,
    pub stream: Fields,
    pub format_tags: Filter,
    pub stream_tags: Filter,
    pub disposition: Filter,
    pub programs: bool,
    pub count_frames: bool,
    pub count_packets: bool,
    pub optional: Option<bool>,
    pub kind: Option<u8>,
    pub index: Option<usize>,
}

impl Query {
    fn section(&mut self, spec: &'static str) -> Option<()> {
        let (name, keys) = spec.split_once('=').map_or((spec, None), |(s, v)| (s, Some(v)));
        match (name, keys) {
            ("stream", Some(keys)) => self.stream.add(keys)?,
            ("format", Some(keys)) => self.format.add(keys)?,
            ("stream", None) => { self.stream.all = true; self.stream_tags.all = true; self.disposition.all = true; }
            ("format", None) => { self.format.all = true; self.format_tags.all = true; }
            ("stream_tags", _) => self.stream_tags.add(keys)?,
            ("format_tags", _) => self.format_tags.add(keys)?,
            ("stream_disposition", _) => self.disposition.add(keys)?,
            _ => return None,
        }
        Some(())
    }

    fn select(&mut self, s: &str) -> Option<()> {
        let number = |v: &str| {
            if v.starts_with('0') && v.len() > 1 || !v.bytes().all(|b| b.is_ascii_digit()) { return None; }
            v.parse::<u16>().ok().map(usize::from)
        };
        match s.as_bytes() {
            [k @ (b'a' | b'v' | b'V' | b's' | b't' | b'd'), rest @ ..] => {
                self.kind = Some(k.to_ascii_lowercase());
                self.index = if rest.is_empty() { None } else { Some(number(s.get(1..)?.strip_prefix(':')?)?) };
            }
            _ => { self.kind = None; self.index = Some(number(s)?); }
        }
        Some(())
    }

    pub fn parse(args: &[&'static [u8]]) -> Option<Self> {
        if args.len() > 128 { return None; }
        let mut args = args.iter().skip(1).map(|arg| core::str::from_utf8(arg).ok());
        let mut q = Self::default();
        let mut silent = false;
        while let Some(arg) = args.next() {
            match arg? {
                "-v" | "-loglevel" => {
                    if !matches!(args.next()??, "error" | "fatal" | "panic" | "quiet" | "16" | "8" | "0" | "-8") { return None; }
                    silent = true;
                }
                "-hide_banner" => (),
                "-show_format" => q.section("format")?,
                "-show_streams" => q.section("stream")?,
                "-show_entries" => for entry in args.next()??.split(':') {
                    q.section(entry)?;
                    if entry == "stream" || entry.starts_with("stream=") && entry != "stream=" { q.programs = true; }
                }
                "-select_streams" => q.select(args.next()??)?,
                "-count_frames" => q.count_frames = true,
                "-count_packets" => q.count_packets = true,
                "-show_optional_fields" => q.optional = match args.next()?? {
                    "1" | "always" => Some(true), "0" | "never" => Some(false), "-1" | "auto" => None, _ => return None,
                },
                "-of" | "-print_format" | "-output_format" => q.writer = Writer::parse(args.next()??)?,
                word => {
                    let path = if word == "-i" { args.next()?? } else { word };
                    if !q.path.is_empty() || path.is_empty() || path.starts_with('-') || path.contains([':', '%', '*', '?'])
                        || path.starts_with("/proc/") || path.starts_with("/dev/") || path.starts_with("/sys/") { return None; }
                    q.path = path;
                }
            }
        }
        (silent && !q.path.is_empty() && (q.has_streams() || q.has_format())).then_some(q)
    }
    pub fn has_streams(&self) -> bool { self.stream.any() || self.stream_tags.any() || self.disposition.any() }
    pub fn has_format(&self) -> bool { self.format.any() || self.format_tags.any() }
}
