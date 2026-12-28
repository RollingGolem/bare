use super::*;
use crate::query::{Escape, Field as K, Fields, Filter, Query, Syntax::*, Writer};
use core::fmt::Write;

fn string(out: &mut String, w: &Writer, text: &str) {
    match w.syntax {
        Default => out.push_str(text),
        Compact if matches!(w.escape, Escape::None) => out.push_str(text),
        Compact if matches!(w.escape, Escape::Csv) => {
            if !text.contains(['\n', '\r', '"', w.sep]) { out.push_str(text); return; }
            out.push('"');
            for c in text.chars() { if c == '"' { out.push(c); } out.push(c); }
            out.push('"');
        }
        _ => {
            if w.syntax != Compact { out.push('"'); }
            for c in text.chars() {
                match c {
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' if w.syntax == Json => out.push_str("\\t"),
                    '\x0c' if w.syntax != Flat => out.push_str("\\f"),
                    '\x08' if w.syntax != Flat => out.push_str("\\b"),
                    c if c == '\\' || w.syntax == Compact && c == w.sep || w.syntax != Compact && c == '"'
                        || w.syntax == Flat && matches!(c, '$' | '`') => { out.push('\\'); out.push(c); }
                    c if w.syntax == Json && c < ' ' => { let _ = write!(out, "\\u{:04x}", c as u32); }
                    _ => out.push(c),
                }
            }
            if w.syntax != Compact { out.push('"'); }
        }
    }
}

struct Row<'a> {
    out: &'a mut String,
    w: &'a Writer,
    fields: &'a Fields,
    optional: bool,
    hide: bool,
    stream: Option<usize>,
    group: &'static str,
    first: bool,
}

impl<'a> Row<'a> {
    fn new(out: &'a mut String, q: &'a Query, stream: Option<usize>) -> Self {
        let w = &q.writer;
        let fields = if stream.is_some() { &q.stream } else { &q.format };
        match w.syntax {
            Default if !w.no_sections => out.push_str(if stream.is_some() { "[STREAM]\n" } else { "[FORMAT]\n" }),
            Compact if !w.no_sections => { out.push_str(if stream.is_some() { "stream" } else { "format" }); out.push(w.sep); }
            Json => { out.push_str(if stream.is_some() { "        {" } else { "    \"format\": {" }); out.push(if w.compact { ' ' } else { '\n' }); }
            _ => (),
        }
        Self { out, w, fields, optional: q.optional.unwrap_or(w.syntax != Json), hide: q.optional == Some(false), stream, group: "", first: true }
    }
    fn end(self) {
        match self.w.syntax {
            Default if !self.w.no_sections => self.out.push_str(if self.stream.is_some() { "[/STREAM]\n" } else { "[/FORMAT]\n" }),
            Compact => self.out.push('\n'),
            Json => self.out.push_str(self.close()),
            _ => (),
        }
    }
    fn indent(&self) -> &'static str {
        match (self.stream.is_some(), self.group.is_empty()) {
            (false, true) => "        ",
            (true, false) => "                ",
            _ => "            ",
        }
    }
    fn close(&self) -> &'static str {
        if self.w.compact { " }" }
        else { match (self.stream.is_some(), self.group.is_empty()) {
            (false, true) => "\n    }",
            (true, false) => "\n            }",
            _ => "\n        }",
        } }
    }
    fn begin_group(&mut self, name: &'static str) {
        if self.w.syntax == Json {
            if !self.first { self.out.push_str(",\n"); }
            self.out.push_str(self.indent());
            let _ = write!(self.out, "\"{name}\": {{");
            self.out.push(if self.w.compact { ' ' } else { '\n' });
            self.first = true;
        }
        self.group = name;
    }
    fn end_group(&mut self) {
        if self.w.syntax == Json { self.out.push_str(self.close()); self.first = false; }
        self.group = "";
    }

    fn put(&mut self, key: &str, text: &str, numeric: bool) {
        if self.hide { return; } // ffprobe 9 leaves only section wrappers for "never".
        let w = self.w;
        match w.syntax {
            Default | Compact => {
                if !self.first && w.syntax == Compact { self.out.push(w.sep); }
                if !w.no_keys {
                    if !self.group.is_empty() {
                        self.out.push_str(match (self.group, &w.syntax) {
                            ("tags", Default) => "TAG:", ("tags", _) => "tag:",
                            (_, Default) => "DISPOSITION:", _ => "disposition:",
                        });
                    }
                    self.out.push_str(key);
                    self.out.push('=');
                }
            }
            Flat => {
                let s = w.sep;
                if let Some(n) = self.stream {
                    if !w.no_sections { self.out.push_str("streams"); self.out.push(s); }
                    let _ = write!(self.out, "stream{s}{n}{s}");
                } else { self.out.push_str("format"); self.out.push(s); }
                if !self.group.is_empty() { self.out.push_str(self.group); self.out.push(s); }
                self.out.push_str(key);
                self.out.push('=');
            }
            Json => {
                if !self.first { self.out.push_str(if w.compact { ", " } else { ",\n" }); }
                if !w.compact { self.out.push_str(self.indent()); }
                let _ = write!(self.out, "\"{key}\": ");
            }
        }
        if numeric { self.out.push_str(text); } else { string(self.out, w, text); }
        if matches!(w.syntax, Default | Flat) { self.out.push('\n'); }
        self.first = false;
    }
    fn tags(&mut self, filter: &Filter, tags: &Tags) {
        if !filter.any() || tags.0.is_empty() { return; }
        self.begin_group("tags");
        for (k, v) in &tags.0 { if filter.has(k) { self.put(k, v, false); } }
        self.end_group();
    }
    fn str(&mut self, k: K, text: &str) {
        if self.fields.has(k) { self.put(k.name(), text, false); }
    }
    fn maybe(&mut self, k: K, text: &str, missing: &str) {
        if !text.is_empty() { self.str(k, text); }
        else if self.optional { self.str(k, missing); }
    }
    fn integer(&mut self, k: K, value: Option<u64>, numeric: bool) {
        if !self.fields.has(k) { return; }
        if let Some(n) = value {
            let mut buf = [0; 20];
            let s = core::str::from_utf8(bare::num::digits(n, &mut buf)).unwrap();
            self.put(k.name(), s, numeric);
        } else if self.optional { self.put(k.name(), "N/A", false); }
    }
    fn num(&mut self, k: K, value: u32) { self.integer(k, Some(value as u64), true); }
    fn positive(&mut self, k: K, n: u64) { self.integer(k, (n > 0).then_some(n), false); }
    fn seconds(&mut self, k: K, micros: Option<u64>) {
        if !self.fields.has(k) { return; }
        if let Some(v) = micros { self.str(k, &format!("{}.{:06}", v / 1_000_000, v % 1_000_000)); }
        else if self.optional { self.str(k, "N/A"); }
    }
    fn fraction(&mut self, k: K, (n, d): (u32, u32), sep: char) {
        if !self.fields.has(k) { return; }
        if sep == ':' && (n == 0 || d == 0) { self.maybe(k, "", "N/A"); }
        else { self.str(k, &format!("{n}{sep}{d}")); }
    }
    fn stream(&mut self, q: &Query, index: usize, s: &Stream) -> Option<()> {
        if q.count_frames && s.decoded.is_none() || q.count_packets && s.packets.is_none() { return None; }
        self.num(K::index, index as u32);
        self.str(K::codec_name, s.codec);
        self.str(K::codec_long_name, s.long);
        self.maybe(K::profile, s.profile, "unknown");
        self.str(K::codec_type, if s.width > 0 { "video" } else { "audio" });
        if self.fields.has(K::codec_tag_string) { self.str(K::codec_tag_string, &fourcc(s.tag)); }
        if self.fields.has(K::codec_tag) { self.str(K::codec_tag, &format!("0x{:04x}", u32::from_le_bytes(s.tag))); }
        if !s.mime.is_empty() { self.str(K::mime_codec_string, &s.mime); }
        if s.width > 0 {
            self.num(K::width, s.width);
            self.num(K::height, s.height);
            let coded = |n: u32| if q.count_frames && s.codec == "h264" { n.next_multiple_of(16) } else { n };
            self.num(K::coded_width, coded(s.width));
            self.num(K::coded_height, coded(s.height));
            self.num(K::has_b_frames, s.b_frames);
            self.fraction(K::sample_aspect_ratio, s.aspect, ':');
            if self.fields.has(K::display_aspect_ratio) {
                let dar = ratio(s.aspect.0.checked_mul(s.width)?, s.aspect.1.checked_mul(s.height)?);
                self.fraction(K::display_aspect_ratio, dar, ':');
            }
            self.str(K::pix_fmt, s.pix);
            if self.fields.has(K::level) { self.put("level", &s.level.unwrap_or(-99).to_string(), true); }
            self.maybe(K::color_range, s.range, "unknown");
            self.maybe(K::color_space, s.space, "unknown");
            self.maybe(K::color_transfer, s.transfer, "unknown");
            self.maybe(K::color_primaries, s.primaries, "unknown");
            self.maybe(K::chroma_location, s.chroma, "unspecified");
            self.maybe(K::field_order, s.order, "unknown");
            if q.count_frames { self.num(K::refs, if s.codec == "h264" { s.refs } else { 1 }); }
            match s.codec {
                "h264" => { self.str(K::is_avc, "true"); self.str(K::nal_length_size, "4"); }
                "mpeg4" => { self.str(K::quarter_sample, "false"); self.str(K::divx_packed, "false"); }
                _ => (),
            }
        } else {
            self.str(K::sample_fmt, s.sample_fmt);
            self.positive(K::sample_rate, s.sample_rate as u64);
            self.num(K::channels, s.channels);
            self.maybe(K::channel_layout, s.layout, "unknown");
            self.num(K::bits_per_sample, s.bits);
            self.num(K::initial_padding, s.padding);
        }
        if s.id != 0 {
            if self.fields.has(K::id) { self.str(K::id, &format!("0x{:x}", s.id)); }
        } else { self.maybe(K::id, "", "N/A"); }
        self.fraction(K::r_frame_rate, s.real_rate.unwrap_or(s.rate), '/');
        self.fraction(K::avg_frame_rate, s.rate, '/');
        self.fraction(K::time_base, (1, s.scale), '/');
        self.integer(K::start_pts, s.start, true);
        self.seconds(K::start_time, s.start.map(|v| timestamp(v, s.scale)));
        self.integer(K::duration_ts, s.duration, true);
        self.seconds(K::duration, s.duration.map(|v| timestamp(v, s.scale)));
        self.positive(K::bit_rate, s.bitrate);
        self.maybe(K::max_bit_rate, "", "N/A");
        self.positive(K::bits_per_raw_sample, s.raw_bits as u64);
        self.positive(K::nb_frames, s.frames);
        self.integer(K::nb_read_frames, s.decoded.filter(|_| q.count_frames), false);
        self.integer(K::nb_read_packets, s.packets.filter(|_| q.count_packets), false);
        if s.extra != 0 { self.num(K::extradata_size, s.extra as u32); }
        if q.disposition.any() {
            self.begin_group("disposition");
            for key in ["default", "dub", "original", "comment", "lyrics", "karaoke", "forced", "hearing_impaired",
                "visual_impaired", "clean_effects", "attached_pic", "timed_thumbnails", "non_diegetic", "captions",
                "descriptions", "metadata", "dependent", "still_image", "multilayer"] {
                if q.disposition.has(key) { self.put(key, if key == "default" && s.default { "1" } else { "0" }, true); }
            }
            self.end_group();
        }
        self.tags(&q.stream_tags, &s.tags);
        Some(())
    }
}

pub fn fourcc(tag: [u8; 4]) -> String {
    let mut out = String::new();
    for c in tag {
        if c.is_ascii_alphanumeric() || c == b' ' { out.push(c as char); }
        else { let _ = write!(out, "[{c}]"); }
    }
    out
}

// Stream timestamps pass through double and printf's nearest-even rounding.
// Container times are instead rescaled to integer microseconds by the demuxer.
fn timestamp(ticks: u64, scale: u32) -> u64 {
    if ticks == 0 { return 0; }
    let value = (ticks as f64 * (1.0 / scale as f64)).to_bits();
    let n = ((value & ((1 << 52) - 1)) | (1 << 52)) as u128 * 1_000_000;
    let shift = 1075 - (value >> 52);
    ((n + (1 << (shift - 1)) - 1 + ((n >> shift) & 1)) >> shift) as u64
}

pub fn render(q: &Query, media: &Media, size: usize) -> Option<String> {
    let mut out = String::with_capacity(256);
    let json = q.writer.syntax == Json;
    if json {
        out.push_str("{\n");
        if q.programs { out.push_str("    \"programs\": [\n\n    ],\n    \"stream_groups\": [\n\n    ],\n"); }
    }
    if q.has_streams() {
        if json { out.push_str("    \"streams\": [\n"); }
        let selected = media.streams.iter().enumerate()
            .filter(|(_, s)| q.kind.is_none_or(|k| k == if s.width > 0 { b'v' } else { b'a' }))
            .skip(q.index.unwrap_or(0)).take(if q.index.is_some() { 1 } else { media.streams.len() });
        for (shown, (i, s)) in selected.enumerate() {
            if json && shown != 0 { out.push_str(",\n"); }
            let mut row = Row::new(&mut out, q, Some(shown));
            row.stream(q, i, s)?;
            row.end();
        }
        if json { out.push_str("\n    ]"); }
    }
    if q.has_format() {
        if json && q.has_streams() { out.push_str(",\n"); }
        let mut row = Row::new(&mut out, q, None);
        row.str(K::filename, q.path);
        row.num(K::nb_streams, media.streams.len() as u32);
        row.num(K::nb_programs, 0);
        row.num(K::nb_stream_groups, 0);
        row.str(K::format_name, media.name);
        row.str(K::format_long_name, media.long);
        row.seconds(K::start_time, media.start);
        row.seconds(K::duration, media.duration);
        row.positive(K::size, size as u64);
        row.positive(K::bit_rate, media.duration.and_then(|us| (size as u64 * 8_000_000).checked_div(us)).unwrap_or(0));
        row.num(K::probe_score, media.score);
        row.tags(&q.format_tags, &media.tags);
        row.end();
    }
    if json { out.push_str("\n}\n"); }
    Some(out)
}
